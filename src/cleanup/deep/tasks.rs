//! Use the local scheduler only. The inventory never starts a task or writes
//! a definition. Isolation changes one checked task's enabled flag only.
mod state;
use super::{Candidate, Kind, Probe, Target, matches::binary, rules, verified::Program};
pub(in crate::cleanup) use state::{change, valid_path};
use std::path::Path;
use windows::{
    Win32::System::{
        Com::{
            CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx,
            CoUninitialize,
        },
        TaskScheduler::{
            IExecAction, IRegisteredTask, ITaskFolder, ITaskService, TASK_ENUM_HIDDEN,
            TaskScheduler,
        },
        Variant::VARIANT,
    },
    core::{BSTR, Interface, Result},
};

struct Apartment;
impl Drop for Apartment {
    fn drop(&mut self) {
        unsafe { CoUninitialize() }
    }
}

fn scheduler<T>(f: impl FnOnce(&ITaskService) -> Result<T>) -> Result<T> {
    unsafe {
        CoInitializeEx(None, COINIT_MULTITHREADED).ok()?;
        let _apartment = Apartment;
        let service: ITaskService = CoCreateInstance(&TaskScheduler, None, CLSCTX_INPROC_SERVER)?;
        let empty = VARIANT::default();
        service.Connect(&empty, &empty, &empty, &empty)?;
        f(&service)
    }
}

pub(in crate::cleanup) fn matches_inventory(
    path: &str,
    expected: &str,
    stamp: &crate::cleanup::Stamp,
) -> bool {
    let Some((folder, name)) = path.rsplit_once('\\') else {
        return false;
    };
    if !valid_path(path) {
        return false;
    }
    scheduler(|service| unsafe {
        let dir = service.GetFolder(&BSTR::from(if folder.is_empty() { "\\" } else { folder }))?;
        let task = dir.GetTask(&BSTR::from(name))?;
        let xml = task.Xml()?;
        Ok(xml.len() <= 131072
            && String::from_utf16(&xml)
                .ok()
                .and_then(|s| crate::local::sha256(s.as_bytes()).ok())
                .as_deref()
                == Some(expected)
            && state::snapshot(service, &task, path)
                .is_some_and(|s| s.enabled && s.stamp == *stamp))
    })
    .unwrap_or(false)
}

// Only an identity and digest leave this scope. Never retain the XML, which
// can contain user arguments. Enumerate the scheduler, not its backing files.
pub(in crate::cleanup) fn inventory(mut emit: impl FnMut(String, String)) -> bool {
    fn visit(
        folder: &ITaskFolder,
        depth: usize,
        left: &mut usize,
        emit: &mut impl FnMut(String, String),
    ) -> Result<bool> {
        if depth >= 12 || *left == 0 {
            return Ok(false);
        }
        *left -= 1;
        unsafe {
            let tasks = folder.GetTasks(TASK_ENUM_HIDDEN.0)?;
            for i in 1..=tasks.Count()? {
                if *left == 0 {
                    return Ok(false);
                }
                *left -= 1;
                let task = tasks.get_Item(&VARIANT::from(i))?;
                let path = task.Path()?.to_string();
                let xml = task.Xml()?;
                if !rules::clean_text(&path) || xml.is_empty() || xml.len() > 131072 {
                    return Ok(false);
                }
                let Some(hash) = String::from_utf16(&xml)
                    .ok()
                    .and_then(|s| crate::local::sha256(s.as_bytes()).ok())
                else {
                    return Ok(false);
                };
                emit(path, hash);
            }
            let children = folder.GetFolders(0)?;
            for i in 1..=children.Count()? {
                if !visit(
                    &children.get_Item(&VARIANT::from(i))?,
                    depth + 1,
                    left,
                    emit,
                )? {
                    return Ok(false);
                }
            }
        }
        Ok(true)
    }
    scheduler(|s| {
        let root = unsafe { s.GetFolder(&BSTR::from("\\"))? };
        visit(&root, 0, &mut 4096, &mut emit)
    })
    .unwrap_or(false)
}

struct Review<'a> {
    service: &'a ITaskService,
    items: &'a mut Vec<Candidate>,
    allow: bool,
}

impl Probe<'_, '_> {
    pub(super) fn tasks(&mut self, items: &mut Vec<Candidate>, allow: bool) {
        let result = scheduler(|service| {
            let root = unsafe { service.GetFolder(&BSTR::from("\\"))? };
            self.visit_folder(
                &root,
                0,
                &mut Review {
                    service,
                    items,
                    allow,
                },
            )
        });
        if result.is_err() {
            self.report.unreadable += 1;
        }
    }

    fn visit_folder(
        &mut self,
        folder: &ITaskFolder,
        depth: usize,
        review: &mut Review,
    ) -> Result<()> {
        if depth >= 12 || !self.budget() {
            self.report.truncated = true;
            return Ok(());
        }
        unsafe {
            let tasks = folder.GetTasks(TASK_ENUM_HIDDEN.0)?;
            for i in 1..=tasks.Count()? {
                if !self.budget() {
                    return Ok(());
                }
                if tasks
                    .get_Item(&VARIANT::from(i))
                    .and_then(|t| self.visit_task(&t, review))
                    .is_err()
                {
                    self.report.unreadable += 1;
                }
            }
            let children = folder.GetFolders(0)?;
            for i in 1..=children.Count()? {
                if !self.budget() {
                    return Ok(());
                }
                if children
                    .get_Item(&VARIANT::from(i))
                    .and_then(|f| self.visit_folder(&f, depth + 1, review))
                    .is_err()
                {
                    self.report.unreadable += 1;
                }
            }
        }
        Ok(())
    }

    fn task_owner(&self, name: &str, file: &Path) -> Option<usize> {
        if !valid_path(name) || !self.launch_allowed(file) {
            return None;
        }
        let (i, _) = self.index.find(&rules::reference_path(file), Kind::Task)?;
        let app = self.apps[i];
        let program = Program::identify(app, self.guard)?;
        let (folder, leaf) = name[1..].rsplit_once('\\').unwrap_or(("", &name[1..]));
        if !folder.is_empty()
            && !program.named(folder)
            && !folder.eq_ignore_ascii_case(&app.publisher)
        {
            return None;
        }
        (!self.guard.shared_name(app, leaf) && program.owns_launch(leaf, file)).then_some(i)
    }

    fn visit_task(&mut self, task: &IRegisteredTask, review: &mut Review) -> Result<()> {
        unsafe {
            let name = task.Path()?.to_string();
            if !rules::clean_text(&name) {
                return Ok(());
            }
            let actions = task.Definition()?.Actions()?;
            let mut n = 0;
            actions.Count(&mut n)?;
            self.report.tasks += 1;
            for i in 1..=n {
                if !self.budget() {
                    break;
                }
                let Ok(exec) = actions.get_Item(i)?.cast::<IExecAction>() else {
                    continue;
                };
                let mut path = BSTR::new();
                exec.Path(&mut path)?;
                if let Some(target) = binary(&path.to_string(), Kind::Task) {
                    let owner = self.task_owner(&name, &target);
                    if n == 1
                        && review.allow
                        && let Some(index) = owner
                        && let Some(snapshot) = state::snapshot(review.service, task, &name)
                        && snapshot.enabled
                        && rules::reference_path(&target) == rules::reference_path(&snapshot.file)
                    {
                        self.offer(
                            self.apps[index],
                            Target::Task(name.clone()),
                            snapshot.stamp,
                            review.items,
                        );
                        continue;
                    }
                    let why = if !review.allow {
                        "软件登记读取不完整，无法核实任务归属。"
                    } else if n != 1 {
                        "任务含有多条操作，停用整个任务可能影响其他程序。"
                    } else if owner.is_none() {
                        "任务名称、所在目录或直接启动的程序未通过独占核验。"
                    } else {
                        "任务的运行账户、权限、参数或启用状态未全部通过核对。"
                    };
                    self.reference_reason(
                        Kind::Task,
                        format!(r"{name}　·　操作 {i}"),
                        &target,
                        Some(why),
                    );
                }
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{catalog::fixture, cleanup::rules::Guard};

    #[test]
    fn only_unique_matching_task_name_folder_and_direct_program_pass() {
        let mut app = fixture("Harbor Mail", "Harbor LLC", "", None, true);
        app.location = Some(r"C:\Apps\Harbor Mail".into());
        app.icon = r"C:\Apps\Harbor Mail\HarborMail.exe".into();
        let apps = [&app];
        let guard = Guard::new(apps.into_iter());
        let mut probe = Probe::new(&apps, &guard, true);
        let file = Path::new(&app.icon);
        for path in [
            r"\Harbor Mail",
            r"\Harbor LLC\HarborMail Update",
            r"\Harbor Mail\HarborMail Startup",
        ] {
            assert_eq!(probe.task_owner(path, file), Some(0));
        }
        for path in [
            r"\Other\HarborMail",
            r"\Harbor Mail Plus",
            r"\Windows\HarborMail",
            r"\Harbor LLC\Helper",
        ] {
            assert_eq!(probe.task_owner(path, file), None);
        }
        assert_eq!(
            probe.task_owner(r"\Harbor Mail", Path::new(r"C:\Apps\Harbor Mail\Other.exe")),
            None
        );
        probe.reference(Kind::Service, "service".into(), file);
        assert_eq!(probe.task_owner(r"\Harbor Mail", file), None);
        let mut other = fixture("Calendar", "", "", None, false);
        other.location = app.location.clone();
        let guard = Guard::new([&app, &other].into_iter());
        assert_eq!(
            Probe::new(&apps, &guard, true).task_owner(r"\Harbor Mail", file),
            None
        );
    }
}
