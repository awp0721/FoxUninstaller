//! Compare complete local paths, including when an uninstaller has already
//! removed the executable. Never resolve a command or search its arguments.
use super::{Entry, HashMap, Kind, rules};
use crate::{
    cleanup::{lookup, shared},
    command,
};
use std::path::{Path, PathBuf};

type Owners = HashMap<String, Option<usize>>;

fn index(map: &mut Owners, id: String, n: usize) {
    map.entry(id)
        .and_modify(|v| {
            if *v != Some(n) {
                *v = None;
            }
        })
        .or_insert(Some(n));
}

#[derive(Default)]
pub(super) struct Index {
    files: Owners,
    folders: Owners,
    names: Owners,
}

impl Index {
    pub fn new(apps: &[&Entry]) -> Self {
        let mut out = Self::default();
        for (i, e) in apps.iter().enumerate() {
            let aliases = rules::aliases(e);
            for name in &aliases {
                index(&mut out.names, rules::compact(name), i);
            }
            let mut binaries: Vec<_> = rules::binaries(e).collect();
            if let Some((icon, _)) = command::icon_location(&e.icon) {
                binaries.push(icon);
            }
            let registered = e.location.as_deref().map(rules::reference_path);
            let valid = |id: &str| {
                shared::specific_folder(id, rules::segment)
                    && !id.split('\\').any(|p| p.starts_with(".foxundo-"))
            };
            let named = |id: &str| {
                id.rsplit_once('\\').is_some_and(|(_, leaf)| {
                    aliases
                        .iter()
                        .any(|a| rules::compact(a) == rules::compact(leaf))
                })
            };
            if let Some(id) = &registered
                && valid(id)
                && (named(id)
                    || binaries
                        .iter()
                        .any(|b| rules::below(id, &rules::reference_path(b))))
            {
                index(&mut out.folders, id.clone(), i);
            }
            for file in binaries {
                let Some(dir) = file.parent() else { continue };
                let parent = rules::reference_path(dir);
                if !shared::specific_folder(&parent, |_| true)
                    || parent.split('\\').any(|p| p.starts_with(".foxundo-"))
                {
                    continue;
                }
                index(&mut out.files, rules::reference_path(&file), i);
                if named(&parent) && valid(&parent) {
                    index(&mut out.folders, parent, i);
                }
            }
        }
        out
    }

    pub fn find(&self, id: &str, kind: Kind) -> Option<(usize, &'static str)> {
        if let Some(owner) = self.files.get(id) {
            return Some(((*owner)?, "目标文件与卸载登记中的图标或程序文件路径一致。"));
        }
        for (n, _) in id.rmatch_indices('\\') {
            if let Some(owner) = self.folders.get(&id[..n]) {
                return Some(((*owner)?, "目标文件位于软件登记指向的程序目录内。"));
            }
        }
        if kind == Kind::Driver && id.ends_with(".sys") {
            let stem = Path::new(id).file_stem()?.to_str()?;
            let owner = self.names.get(&rules::compact(stem))?;
            return Some(((*owner)?, "仅驱动文件名与软件名相符，归属未确认。"));
        }
        None
    }
}

// Accept only a path in the command's program position. In particular,
// "cmd /c …", quoted arguments to another app, and URLs never match.
pub(super) fn binary(raw: &str, kind: Kind) -> Option<PathBuf> {
    let text = raw.trim();
    let raw = if matches!(kind, Kind::Startup | Kind::Association | Kind::AppPath) {
        command::split_command(text)?.0
    } else if let Some((exe, _)) = command::split_command(text) {
        exe
    } else {
        text
    };
    let raw = raw
        .strip_prefix(r"\??\")
        .or_else(|| raw.strip_prefix(r"\\?\"))
        .unwrap_or(raw);
    let expanded;
    // Task paths and REG_SZ commands can still use known Windows folder
    // variables. Never substitute arbitrary variables from command arguments.
    let raw = if let Some(rest) = raw.strip_prefix('%') {
        let (var, suffix) = rest.split_once('%')?;
        if !matches!(
            var.to_ascii_lowercase().as_str(),
            "appdata"
                | "localappdata"
                | "programdata"
                | "programfiles"
                | "programfiles(x86)"
                | "programw6432"
                | "systemroot"
                | "windir"
                | "userprofile"
        ) || !suffix.starts_with('\\')
        {
            return None;
        }
        expanded = format!("{}{suffix}", std::env::var(var).ok()?);
        &expanded
    } else if matches!(kind, Kind::Driver | Kind::Service)
        && (raw
            .get(..12)
            .is_some_and(|s| s.eq_ignore_ascii_case(r"\SystemRoot\"))
            || raw
                .get(..9)
                .is_some_and(|s| s.eq_ignore_ascii_case(r"system32\")))
    {
        let mut dir = [0u16; 512];
        let n = unsafe {
            windows_sys::Win32::System::SystemInformation::GetWindowsDirectoryW(
                dir.as_mut_ptr(),
                dir.len() as u32,
            )
        } as usize;
        if n < 3 || n >= dir.len() {
            return None;
        }
        let rest = if raw.starts_with('\\') {
            &raw[12..]
        } else {
            raw
        };
        expanded = format!(r"{}\{}", String::from_utf16(&dir[..n]).ok()?, rest);
        &expanded
    } else {
        raw
    };
    let path = lookup::path_from(raw)?;
    let ext = path.extension()?.to_str()?.to_ascii_lowercase();
    if !matches!(
        ext.as_str(),
        "exe" | "dll" | "sys" | "ocx" | "cpl" | "com" | "ax" | "drv"
    ) || path.components().count() > 128
        || path.iter().any(|s| {
            s.to_string_lossy()
                .to_ascii_lowercase()
                .starts_with(".foxundo-")
        })
    {
        return None;
    }
    Some(path)
}
