//! Bind recovery to a specific task definition, never to the display name alone.
use super::{BSTR, IExecAction, IRegisteredTask, ITaskService, Interface, rules, scheduler};
use crate::cleanup::account::{current_sid, sid_text};
use crate::cleanup::{Stamp, deep::verified};
use std::{io, path::PathBuf};
use windows::Win32::{
    Foundation::{VARIANT_BOOL, VARIANT_FALSE, VARIANT_TRUE},
    System::TaskScheduler::{
        ITaskDefinition, TASK_LOGON_INTERACTIVE_TOKEN, TASK_LOGON_TYPE, TASK_RUNLEVEL_LUA,
        TASK_RUNLEVEL_TYPE, TASK_STATE_DISABLED, TASK_STATE_READY,
    },
};
use windows_sys::Win32::Security::{LookupAccountNameW, SidTypeUser};

pub(in crate::cleanup) fn valid_path(path: &str) -> bool {
    let Some(rel) = path.strip_prefix('\\') else {
        return false;
    };
    rules::clean_text(path)
        && rel.split('\\').count() <= 2
        && rel.split('\\').all(|s| {
            rules::segment(s)
                && !s.to_ascii_lowercase().starts_with("microsoft")
                && !s.to_ascii_lowercase().starts_with("windows")
        })
}

fn same_user(service: &ITaskService, user: &str) -> bool {
    if user.starts_with("S-1-") {
        return current_sid().is_some_and(|s| s == user);
    }
    let (Ok(domain), Ok(name)) = (unsafe { service.ConnectedDomain() }, unsafe {
        service.ConnectedUser()
    }) else {
        return false;
    };
    // Windows may expose a bare account name after loading the XML. Never
    // trust a name alone: resolve only our own connected account, then compare SIDs.
    if name.is_empty()
        || domain.is_empty()
        || !(name.to_string().eq_ignore_ascii_case(user)
            || format!(r"{domain}\{name}").eq_ignore_ascii_case(user))
    {
        return false;
    }
    unsafe {
        let mut sid = [0usize; 32];
        let mut len = size_of_val(&sid) as u32;
        let mut domain = [0u16; 256];
        let mut n = domain.len() as u32;
        let mut kind = 0;
        LookupAccountNameW(
            std::ptr::null(),
            crate::wide(user).as_ptr(),
            sid.as_mut_ptr().cast(),
            &mut len,
            domain.as_mut_ptr(),
            &mut n,
            &mut kind,
        ) != 0
            && kind == SidTypeUser
            && current_sid().is_some_and(|current| {
                sid_text(sid.as_mut_ptr().cast()).as_deref() == Some(&current)
            })
    }
}

pub(super) struct Snapshot {
    pub file: PathBuf,
    pub stamp: Stamp,
    pub enabled: bool,
}

// This object is created with NewTask and is never registered. Normalizing only
// Enabled here gives both sides of a reversible operation the same fingerprint.
fn inspect_copy(service: &ITaskService, path: &str, def: &ITaskDefinition) -> Option<Snapshot> {
    unsafe {
        let settings = def.Settings().ok()?;
        let mut hidden = VARIANT_BOOL::default();
        let mut enabled = VARIANT_BOOL::default();
        settings.Hidden(&mut hidden).ok()?;
        settings.Enabled(&mut enabled).ok()?;
        let principal = def.Principal().ok()?;
        let mut logon = TASK_LOGON_TYPE::default();
        let mut level = TASK_RUNLEVEL_TYPE::default();
        let mut user = BSTR::new();
        principal.LogonType(&mut logon).ok()?;
        principal.RunLevel(&mut level).ok()?;
        principal.UserId(&mut user).ok()?;
        if hidden != VARIANT_FALSE
            || logon != TASK_LOGON_INTERACTIVE_TOKEN
            || level != TASK_RUNLEVEL_LUA
            || !same_user(service, &user.to_string())
        {
            return None;
        }
        let actions = def.Actions().ok()?;
        let mut n = 0;
        actions.Count(&mut n).ok()?;
        if n != 1 {
            return None;
        }
        let exec = actions.get_Item(1).ok()?.cast::<IExecAction>().ok()?;
        let (mut file, mut args, mut dir) = (BSTR::new(), BSTR::new(), BSTR::new());
        exec.Path(&mut file).ok()?;
        exec.Arguments(&mut args).ok()?;
        exec.WorkingDirectory(&mut dir).ok()?;
        let file = verified::launch_path(&String::from_utf16(&file).ok()?)?;
        if !verified::simple_arguments(&args.to_string())
            || !dir.is_empty()
                && rules::reference_path(&crate::cleanup::lookup::path_from(&dir.to_string())?)
                    != rules::reference_path(file.parent()?)
        {
            return None;
        }
        settings.SetEnabled(VARIANT_TRUE).ok()?;
        let mut xml = BSTR::new();
        def.XmlText(&mut xml).ok()?;
        if xml.is_empty() || xml.len() > 131072 {
            return None;
        }
        let bound = format!("{path}\n{}", String::from_utf16(&xml).ok()?);
        Some(Snapshot {
            file,
            stamp: Stamp {
                identity: crate::local::sha256(bound.as_bytes()).ok()?,
                revision: 0,
            },
            enabled: enabled == VARIANT_TRUE,
        })
    }
}

pub(super) fn snapshot(
    service: &ITaskService,
    task: &IRegisteredTask,
    path: &str,
) -> Option<Snapshot> {
    if !valid_path(path) {
        return None;
    }
    unsafe {
        if String::from_utf16(&task.Path().ok()?).ok()? != path {
            return None;
        }
        let xml = task.Xml().ok()?;
        if xml.is_empty() || xml.len() > 131072 {
            return None;
        }
        let copy = service.NewTask(0).ok()?;
        copy.SetXmlText(&xml).ok()?;
        let snap = inspect_copy(service, path, &copy)?;
        if task.GetInstances(0).ok()?.Count().ok()? != 0
            || task.Enabled().ok()?.as_bool() != snap.enabled
            || task.State().ok()?
                != if snap.enabled {
                    TASK_STATE_READY
                } else {
                    TASK_STATE_DISABLED
                }
        {
            return None;
        }
        Some(snap)
    }
}

fn invalid() -> io::Error {
    io::Error::other("计划任务的内容、账户或运行状态已变化，无法安全处理。")
}

fn switch(
    expected: &Stamp,
    restore: bool,
    uncertain: &mut bool,
    mut read: impl FnMut() -> Option<Snapshot>,
    set: impl FnOnce(bool) -> io::Result<()>,
) -> io::Result<()> {
    let matches = |snap: Option<&Snapshot>, enabled| {
        snap.is_some_and(|s| s.stamp == *expected && s.enabled == enabled)
    };
    if !matches(read().as_ref(), !restore) {
        return Err(invalid());
    }
    *uncertain = true;
    let result = set(restore);
    let after = read();
    if matches(after.as_ref(), restore) {
        return result;
    }
    if matches(after.as_ref(), !restore) {
        *uncertain = false;
    }
    result.and(Err(invalid()))
}

pub(in crate::cleanup) fn change(
    path: &str,
    stamp: &Stamp,
    restore: bool,
    uncertain: &mut bool,
) -> io::Result<()> {
    if !valid_path(path) || !stamp.is_digest() {
        return Err(invalid());
    }
    let (base, name) = path.rsplit_once('\\').ok_or_else(invalid)?;
    scheduler(|service| unsafe {
        let folder = service.GetFolder(&BSTR::from(if base.is_empty() { "\\" } else { base }))?;
        let name = BSTR::from(name);
        let task = folder.GetTask(&name)?;
        let mut original = Some(&task);
        Ok(switch(
            stamp,
            restore,
            uncertain,
            || match original.take() {
                Some(checked) => snapshot(service, checked, path),
                None => snapshot(service, &folder.GetTask(&name).ok()?, path),
            },
            |enabled| {
                task.SetEnabled(if enabled { VARIANT_TRUE } else { VARIANT_FALSE })
                    .map_err(|e| io::Error::from_raw_os_error(e.code().0 & 0xffff))
            },
        ))
    })
    .map_err(|_| invalid())?
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::System::TaskScheduler::{TASK_ACTION_EXEC, TASK_RUNLEVEL_HIGHEST};

    #[test]
    fn task_paths_are_strict_and_never_address_system_branches() {
        assert!(valid_path(r"\Harbor Mail"));
        assert!(valid_path(r"\Harbor LLC\Harbor Mail Update"));
        for path in [
            r"Harbor Mail",
            r"\Microsoft\Harbor Mail",
            r"\Windows\Harbor Mail",
            r"\\Server\Run",
            r"\Software\..\Other",
            r"\Vendor\Folder\Harbor",
            r"\Harbor/Other",
        ] {
            assert!(!valid_path(path), "{path}");
        }
    }

    // Use actual Task Scheduler COM definitions entirely in memory. No task is
    // registered, executed, disabled or removed from the live scheduler.
    #[test]
    fn detached_task_definition_is_reversible_and_refuses_stale_or_unsafe_actions() {
        scheduler(|service| unsafe {
            let def = service.NewTask(0)?;
            let principal = def.Principal()?;
            let sid = current_sid().unwrap();
            principal.SetUserId(&BSTR::from(sid.as_str()))?;
            principal.SetLogonType(TASK_LOGON_INTERACTIVE_TOKEN)?;
            principal.SetRunLevel(TASK_RUNLEVEL_LUA)?;
            let settings = def.Settings()?;
            settings.SetEnabled(VARIANT_TRUE)?;
            let exec = def
                .Actions()?
                .Create(TASK_ACTION_EXEC)?
                .cast::<IExecAction>()?;
            exec.SetPath(&BSTR::from(r"C:\Apps\Harbor Mail\HarborMail.exe"))?;
            let path = r"\Harbor Mail Startup";
            let read = || {
                let mut xml = BSTR::new();
                def.XmlText(&mut xml).expect("get XML");
                let copy = service.NewTask(0).unwrap();
                copy.SetXmlText(&xml).expect("load copy");
                inspect_copy(service, path, &copy)
            };
            let reviewed = read().expect("single interactive direct action");
            assert!(reviewed.enabled);
            let apply = |restore| {
                switch(&reviewed.stamp, restore, &mut false, read, |enable| {
                    settings
                        .SetEnabled(if enable { VARIANT_TRUE } else { VARIANT_FALSE })
                        .map_err(|_| invalid())
                })
            };
            apply(false).unwrap();
            assert!(!read().unwrap().enabled);
            assert!(apply(false).is_err());
            exec.SetPath(&BSTR::from(r"C:\Apps\Other\Other.exe"))?;
            assert!(apply(true).is_err());
            assert!(!read().unwrap().enabled);
            exec.SetPath(&BSTR::from(r"C:\Apps\Harbor Mail\HarborMail.exe"))?;
            apply(true).unwrap();
            assert!(read().unwrap().enabled);
            settings.SetHidden(VARIANT_TRUE)?;
            assert!(read().is_none());
            settings.SetHidden(VARIANT_FALSE)?;
            principal.SetRunLevel(TASK_RUNLEVEL_HIGHEST)?;
            assert!(read().is_none());
            principal.SetRunLevel(TASK_RUNLEVEL_LUA)?;
            exec.SetArguments(&BSTR::from("--profile someone-else"))?;
            assert!(read().is_none());
            exec.SetArguments(&BSTR::new())?;
            exec.SetWorkingDirectory(&BSTR::from(r"C:\Apps\Other"))?;
            assert!(read().is_none());
            exec.SetWorkingDirectory(&BSTR::new())?;
            assert!(read().is_some());
            let other = def
                .Actions()?
                .Create(TASK_ACTION_EXEC)?
                .cast::<IExecAction>()?;
            other.SetPath(&BSTR::from(r"C:\Apps\Other\Other.exe"))?;
            assert!(read().is_none());
            Ok(())
        })
        .unwrap();
    }
}
