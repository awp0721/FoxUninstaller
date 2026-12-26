//! Candidate discovery is a finite set of exact names, never a recursive search or fuzzy match.
use super::{KeyPath, Target};
use crate::{
    catalog::{Entry, Source},
    command, registry,
};
use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
    ptr::null_mut,
};
use windows_sys::{
    Win32::{
        System::{
            Com::CoTaskMemFree,
            Registry::{KEY_WOW64_32KEY, KEY_WOW64_64KEY},
        },
        UI::Shell::*,
    },
    core::GUID,
};

pub fn known(id: &GUID) -> Option<PathBuf> {
    let mut raw = null_mut();
    let hr = unsafe { SHGetKnownFolderPath(id, KF_FLAG_DONT_VERIFY as u32, null_mut(), &mut raw) };
    if raw.is_null() {
        return None;
    }
    let path = if hr >= 0 {
        // SHGetKnownFolderPath owns a null-terminated UTF-16 buffer on success.
        let mut n = 0;
        unsafe {
            while *raw.add(n) != 0 {
                n += 1
            }
            String::from_utf16(std::slice::from_raw_parts(raw, n))
                .ok()
                .and_then(|s| command::local_path(&s))
        }
    } else {
        None
    };
    unsafe { CoTaskMemFree(raw.cast()) }
    path.filter(|p| command::local_drive(p))
}

pub fn local() -> Option<PathBuf> {
    known(&FOLDERID_LocalAppData)
}

pub fn clean_text(s: &str) -> bool {
    !s.is_empty()
        && s.encode_utf16().count() <= 512
        && s == s.trim()
        && !s
            .chars()
            .any(|c| c.is_control() || matches!(c,'\u{202a}'..='\u{202e}'|'\u{2066}'..='\u{2069}'))
}

pub(super) fn segment(s: &str) -> bool {
    if !clean_text(s)
        || s.len() > 240
        || s.starts_with('.')
        || s.ends_with('.')
        || s.contains(['\\', '/', ':', '*', '?', '"', '<', '>', '|', '~'])
    {
        return false;
    }
    let stem = s.split('.').next().unwrap_or_default().to_ascii_lowercase();
    if matches!(
        stem.as_str(),
        "con" | "aux" | "nul" | "prn" | "conin$" | "conout$"
    ) || ((stem.starts_with("com") || stem.starts_with("lpt"))
        && stem.as_bytes().get(3).is_some_and(u8::is_ascii_digit))
    {
        return false;
    }
    let key = compact(s);
    if key.chars().count() < if key.is_ascii() { 3 } else { 2 } && key != "qq" {
        return false;
    }
    !matches!(
        key.as_str(),
        "windows"
            | "windowsapps"
            | "windowsnt"
            | "windowsdefender"
            | "microsoft"
            | "microsoftwindows"
            | "microsoftshared"
            | "system"
            | "system32"
            | "syswow64"
            | "wow6432node"
            | "installer"
            | "programdata"
            | "programfiles"
            | "programfilesx86"
            | "commonfiles"
            | "common"
            | "shared"
            | "public"
            | "users"
            | "classes"
            | "classesroot"
            | "clients"
            | "policies"
            | "registeredapplications"
            | "applicationdata"
            | "appdata"
            | "programs"
            | "applications"
            | "apps"
            | "program"
            | "software"
            | "tools"
            | "data"
            | "cache"
            | "startmenu"
            | "startup"
            | "temp"
            | "tmp"
            | "packages"
            | "packagecache"
            | "drivers"
            | "desktop"
            | "downloads"
            | "documents"
            | "music"
            | "photos"
            | "pictures"
            | "videos"
            | "games"
            | "local"
            | "roaming"
            | "localow"
            | "locallow"
            | "default"
            | "internetexplorer"
            | "onenote"
            | "onedrive"
            | "fonts"
            | "update"
            | "updates"
            | "uninstall"
            | "environment"
            | "services"
            | "resources"
            | "config"
            | "security"
            | "foxuninstaller"
            | "recovery"
            | "work"
            | "workspace"
            | "source"
            | "projects"
            | "code"
            | "backup"
            | "backups"
            | "systemvolumeinformation"
            | "recyclebin"
            | "boot"
            | "efi"
            | "perflogs"
            | "programfilesarm"
            | "documentsandsettings"
            | "windowskits"
            | "systemapps"
            | "assembly"
            | "winsxs"
            | "onedrivetemp"
            | "library"
            | "libraries"
            | "steamlibrary"
            | "steamapps"
            | "game"
            | "soft"
            | "app"
            | "installation"
            | "install"
            | "bin"
            | "resourcesdir"
            | "download"
            | "user"
            | "home"
            | "profile"
            | "store"
            | "publicdocuments"
            | "recoveryimage"
            | "configmsi"
            | "dell"
            | "工作"
            | "程序文件"
            | "项目"
            | "备份"
            | "图片"
            | "视频"
            | "游戏"
            | "系统"
            | "程序"
            | "文件"
            | "软件"
            | "文档"
            | "下载"
            | "桌面"
            | "应用程序"
    )
}

pub(super) fn compact(s: &str) -> String {
    s.chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect()
}

pub(super) fn aliases(e: &Entry) -> Vec<String> {
    let mut values = Vec::new();
    let mut name = e.name.trim();
    if !clean_text(name) {
        return values;
    }
    // Strip only explicit versions and common architecture suffixes, never arbitrary words.
    for _ in 0..4 {
        if segment(name) && !values.iter().any(|a: &String| a.eq_ignore_ascii_case(name)) {
            values.push(name.to_owned());
        }
        let Some((base, tail)) = name.rsplit_once(' ') else {
            break;
        };
        let token = tail.trim_matches(['(', ')', '[', ']']).to_ascii_lowercase();
        let version = token.trim_start_matches('v');
        if !(matches!(
            token.as_str(),
            "x86" | "x64" | "amd64" | "arm64" | "64-bit" | "32-bit" | "64位" | "32位"
        ) || (!version.is_empty() && version == e.version.to_ascii_lowercase())
            || (version.contains('.')
                && version
                    .split('.')
                    .all(|s| !s.is_empty() && s.bytes().all(|c| c.is_ascii_digit()))))
        {
            break;
        }
        name = base.trim_end();
    }
    values
}

pub fn supports_force(e: &Entry) -> bool {
    !e.component
        && !e.installer
        && !e.command.to_lowercase().contains("msiexec")
        && clean_text(&e.source.key)
        && !e.source.key.contains(['\\', '/'])
        && !super::is_isolated(&e.source.key)
}

pub fn valid_key(k: &KeyPath) -> bool {
    if !matches!(k.view, KEY_WOW64_32KEY | KEY_WOW64_64KEY) {
        return false;
    }
    if k.registration {
        return k
            .path
            .strip_prefix(registry::ROOT)
            .and_then(|s| s.strip_prefix('\\'))
            .is_some_and(|s| clean_text(s) && !s.contains(['\\', '/']) && !super::is_isolated(s));
    }
    let Some(relative) = k.path.strip_prefix("Software\\") else {
        return false;
    };
    let parts: Vec<_> = relative.split('\\').collect();
    (1..=2).contains(&parts.len()) && parts.iter().all(|s| segment(s))
}

pub(super) fn lower(path: &Path) -> String {
    path.to_string_lossy()
        .replace('/', "\\")
        .trim_end_matches('\\')
        .to_lowercase()
}
// Normalize separators and interior "." for exclusions only. Keep original
// spelling for validation so this never expands what can be moved.
pub(super) fn reference_path(path: &Path) -> String {
    lower(&path.components().collect::<PathBuf>())
}
pub(super) fn below(base: &str, path: &str) -> bool {
    path == base || path.strip_prefix(base).is_some_and(|s| s.starts_with('\\'))
}

pub(super) fn binaries(e: &Entry) -> impl Iterator<Item = PathBuf> {
    let uninstaller = command::plan(e)
        .ok()
        .map(|plan| plan.file)
        .filter(|bin| !bin.ends_with("msiexec.exe"));
    let icon = command::icon_location(&e.icon)
        .map(|(bin, _)| bin)
        .filter(|bin| {
            bin.extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("exe"))
        });
    uninstaller.into_iter().chain(icon)
}

fn binary_dirs(e: &Entry) -> Vec<PathBuf> {
    binaries(e)
        .filter_map(|bin| bin.parent().map(Path::to_owned))
        .collect()
}

fn system_volume(path: &Path) -> bool {
    let mut name = [0u16; 512];
    let n = unsafe {
        windows_sys::Win32::System::SystemInformation::GetWindowsDirectoryW(
            name.as_mut_ptr(),
            name.len() as u32,
        )
    } as usize;
    if n < 3 || n >= name.len() {
        return true;
    }
    let value = String::from_utf16_lossy(&name[..2]);
    path.to_str()
        .and_then(|s| s.get(..2))
        .is_none_or(|s| s.eq_ignore_ascii_case(&value))
}
#[derive(Default)]
pub struct Roots {
    // Bool is true for current-user-only locations.
    pub folders: Vec<(PathBuf, bool)>,
}
impl Roots {
    pub fn system() -> Self {
        let mut roots = Self::default();
        for (id, user) in [
            (FOLDERID_LocalAppData, true),
            (FOLDERID_RoamingAppData, true),
            (FOLDERID_LocalAppDataLow, true),
            (FOLDERID_Programs, true),
            (FOLDERID_ProgramData, false),
            (FOLDERID_ProgramFiles, false),
            (FOLDERID_ProgramFilesX86, false),
            (FOLDERID_CommonPrograms, false),
        ] {
            if let Some(path) = known(&id)
                && path.components().count() >= 3
            {
                roots.folders.push((path, user));
            }
        }
        if let Some(path) = local() {
            roots.folders.push((path.join("Programs"), true))
        }
        roots
    }
    fn valid_at(&self, path: &Path, e: Option<&Entry>) -> bool {
        let Some(s) = path.to_str() else { return false };
        if command::local_path(s).is_none()
            || !command::local_drive(path)
            || s.contains('/')
            || s.split('\\')
                .skip(1)
                .any(|s| s == "." || s == ".." || s.is_empty())
        {
            return false;
        }
        let Some(leaf) = path.file_name().and_then(|s| s.to_str()) else {
            return false;
        };
        if !segment(leaf) {
            return false;
        }
        let Some(parent) = path.parent() else {
            return false;
        };
        if parent.components().count() == 2 {
            // A dedicated folder like D:\Product is only offered for a registered, exactly
            // named product with an independent binary reference. Never inspect a whole drive.
            return !system_volume(path)
                && e.is_none_or(|app| {
                    app.location
                        .as_ref()
                        .is_some_and(|p| lower(p) == lower(path))
                        && aliases(app).iter().any(|s| compact(s) == compact(leaf))
                        && binary_dirs(app).iter().any(|p| lower(p) == lower(path))
                });
        }
        let root_allowed = |base: &Path| {
            self.folders.iter().any(|(r, user)| {
                lower(r) == lower(base) && (*user || e.is_none_or(|app| !app.source.user))
            }) || (base.components().count() == 3
                && base.file_name().and_then(|s| s.to_str()).is_some_and(|s| {
                    matches!(
                        s.to_ascii_lowercase().as_str(),
                        "program files"
                            | "program files (x86)"
                            | "apps"
                            | "tools"
                            | "software"
                            | "programs"
                            | "games"
                            | "软件"
                            | "应用"
                            | "游戏"
                    )
                })
                && e.is_none_or(|app| {
                    !app.source.user
                        || !matches!(
                            base.file_name()
                                .unwrap()
                                .to_string_lossy()
                                .to_ascii_lowercase()
                                .as_str(),
                            "program files" | "program files (x86)"
                        )
                }))
        };
        if root_allowed(parent) {
            return true;
        }
        let Some(publisher) = parent.file_name().and_then(|s| s.to_str()) else {
            return false;
        };
        segment(publisher)
            && parent.parent().is_some_and(root_allowed)
            && e.is_none_or(|app| {
                compact(&app.publisher) == compact(publisher)
                    || app
                        .location
                        .as_ref()
                        .is_some_and(|dir| lower(dir) == lower(path))
                        && binary_dirs(app).iter().any(|dir| lower(dir) == lower(path))
            })
    }
    pub fn valid_folder(&self, path: &Path) -> bool {
        self.valid_at(path, None)
    }

    pub fn targets(&self, e: &Entry, force: bool, others: &Guard) -> Vec<Target> {
        if e.component || !clean_text(&e.name) || (force && !supports_force(e)) {
            return Vec::new();
        }
        let mut out = Vec::new();
        let mut seen = HashSet::new();
        let names = aliases(e);
        let usable: Vec<_> = names.iter().filter(|n| !others.shared_name(e, n)).collect();
        let mut candidate = |path: PathBuf, constructed: bool| {
            let id = lower(&path);
            if seen.insert(id.clone())
                && (constructed || self.valid_at(&path, Some(e)))
                && !others.conflict(e, &id)
            {
                out.push(Target::Folder(path));
            }
        };
        // A vendor may use different display and directory names. Only accept a different
        // directory name when the registered install location is also a binary's direct parent.
        let binary_dirs = binary_dirs(e);
        if let Some(path) = &e.location {
            let dir = PathBuf::from(
                path.to_string_lossy()
                    .replace('/', "\\")
                    .trim_end_matches('\\'),
            );
            if let Some(leaf) = dir.file_name().and_then(|s| s.to_str()) {
                let named = usable.iter().any(|n| compact(leaf) == compact(n));
                let anchored = binary_dirs.iter().any(|p| lower(p) == lower(&dir));
                if !others.shared_name(e, leaf)
                    && (named || anchored && compact(&e.publisher) != compact(leaf))
                {
                    candidate(dir, false);
                }
            }
        }
        // When InstallLocation is absent, a binary parent is considered only if the product
        // name also matches exactly. Never infer an installation from a common updater path.
        for dir in binary_dirs {
            if dir
                .file_name()
                .and_then(|s| s.to_str())
                .is_some_and(|leaf| usable.iter().any(|n| compact(leaf) == compact(n)))
            {
                candidate(dir, false);
            }
        }
        let mut rels = Vec::new();
        for n in usable {
            rels.push(n.clone());
            if segment(&e.publisher) && compact(&e.publisher) != compact(n) {
                rels.push(format!(r"{}\{n}", e.publisher));
            }
        }
        for (root, user) in &self.folders {
            if !user && e.source.user {
                continue;
            }
            for rel in &rels {
                candidate(root.join(rel), true)
            }
        }
        for (user, view) in [
            (true, KEY_WOW64_64KEY),
            (false, KEY_WOW64_64KEY),
            (false, KEY_WOW64_32KEY),
        ] {
            if !user && e.source.user {
                continue;
            }
            for rel in &rels {
                let k = KeyPath {
                    user,
                    view,
                    path: format!(r"Software\{rel}"),
                    registration: false,
                };
                if valid_key(&k) {
                    out.push(Target::Key(k))
                }
            }
        }
        if force {
            let k = KeyPath {
                user: e.source.user,
                view: e.source.view,
                path: format!(r"{}\{}", registry::ROOT, e.source.key),
                registration: true,
            };
            if valid_key(&k) {
                out.push(Target::Key(k));
            }
        }
        out
    }
}

#[derive(Clone, Copy, Eq, PartialEq)]
pub(super) enum Reference {
    Install,
    Uninstaller,
    Icon,
    Fox,
}

/// Index shared names and paths once per scan, excluding only the exact entry being reviewed.
#[derive(Default)]
pub struct Guard<'a> {
    names: HashMap<String, Vec<&'a Source>>,
    paths: Vec<(String, Option<&'a Entry>, Reference)>,
}
impl<'a> Guard<'a> {
    pub fn new(all: impl Iterator<Item = &'a Entry>) -> Self {
        let mut guard = Self::default();
        if let Ok(exe) = std::env::current_exe() {
            guard
                .paths
                .push((reference_path(&exe), None, Reference::Fox))
        }
        for other in all {
            for name in aliases(other)
                .iter()
                .chain(std::iter::once(&other.publisher))
            {
                if !name.is_empty() {
                    guard
                        .names
                        .entry(compact(name))
                        .or_default()
                        .push(&other.source);
                }
            }
            if let Some(dir) = &other.location {
                guard
                    .paths
                    .push((reference_path(dir), Some(other), Reference::Install));
            }
            if let Ok(p) = command::plan(other) {
                guard
                    .paths
                    .push((reference_path(&p.file), Some(other), Reference::Uninstaller))
            }
            if let Some((path, _)) = command::icon_location(&other.icon) {
                guard
                    .paths
                    .push((reference_path(&path), Some(other), Reference::Icon))
            }
        }
        guard
    }
    fn shared_name(&self, entry: &Entry, name: &str) -> bool {
        self.names
            .get(&compact(name))
            .is_some_and(|owners| owners.iter().any(|&s| s != &entry.source))
    }
    fn conflict(&self, entry: &Entry, path: &str) -> bool {
        self.overlaps(entry, path).next().is_some()
    }

    // The same path-boundary checks drive both the exclusion and its explanation.
    pub(super) fn overlaps<'b>(
        &'b self,
        entry: &'b Entry,
        path: &'b str,
    ) -> impl Iterator<Item = &'b (String, Option<&'a Entry>, Reference)> {
        self.paths.iter().filter(move |(p, owner, kind)| {
            owner.map(|e| &e.source) != Some(&entry.source)
                && (below(path, p) || (*kind == Reference::Install && below(p, path)))
        })
    }
}
