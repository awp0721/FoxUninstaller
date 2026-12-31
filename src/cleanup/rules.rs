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

pub(super) const APP_PATHS: &str = r"Software\Microsoft\Windows\CurrentVersion\App Paths";

// The ordinary preference allowlist deliberately does not include any Microsoft branch.
// Only a single executable registration can pass the separate, content-checked policy.
pub(super) fn app_path(k: &KeyPath) -> bool {
    !k.registration
        && matches!(k.view, KEY_WOW64_32KEY | KEY_WOW64_64KEY)
        && k.path.rsplit_once('\\').is_some_and(|(parent, file)| {
            parent == APP_PATHS
                && segment(file)
                && file.rsplit_once('.').is_some_and(|(stem, ext)| {
                    // "Code" is reserved as a directory name. Only the user
                    // registration with a separate installer + file proof
                    // can qualify as an executable of this name.
                    ext.eq_ignore_ascii_case("exe")
                        && (segment(stem) || k.user && stem.eq_ignore_ascii_case("code"))
                })
        })
}

impl KeyPath {
    // App Paths is shared on supported Windows versions. Historical recovery
    // records may name the 32-bit view. The rest of HKLM\Software is redirected.
    pub(super) fn physical_view(&self) -> u32 {
        if app_path(self) {
            KEY_WOW64_64KEY
        } else {
            self.view
        }
    }
}

pub(super) fn valid_leaf(k: &KeyPath) -> bool {
    !k.registration && (valid_key(k) || app_path(k))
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
pub(super) const MENU_DEPTH: usize = 3;

pub(super) const HEADSET_KEY: &str = "{7062ACF4-84FF-46BF-84D4-E56BEE9B7332}_is1";

// Each machine menu has one specific uninstall key. An identical label in
// an arbitrary folder, on a desktop or in a redirected menu does not qualify.
pub(super) fn public_menu_key(dir: &Path) -> Option<&'static str> {
    match dir.file_name()?.to_str()? {
        "7-Zip-Zstandard" => Some("7-Zip-Zstandard"),
        "WinRAR" => Some("WinRAR archiver"),
        "FileZilla FTP Client" => Some("FileZilla Client"),
        "USB Gaming Headset" => Some(HEADSET_KEY),
        _ => None,
    }
}

// Check each actual segment. A prefix match must not widen the permitted roots.
fn under_root(mut dir: &Path, root: &Path, depth: usize) -> bool {
    let base = lower(root);
    for _ in 0..depth {
        if lower(dir) == base {
            return true;
        }
        if !dir
            .file_name()
            .and_then(|s| s.to_str())
            .is_some_and(segment)
        {
            return false;
        }
        let Some(parent) = dir.parent() else {
            return false;
        };
        dir = parent;
    }
    lower(dir) == base
}

pub(super) struct ShortcutRoot {
    pub dir: PathBuf,
    pub user: bool,
    pub menu: bool,
}
#[derive(Default)]
pub struct Roots {
    // Bool is true for current-user-only locations.
    pub folders: Vec<(PathBuf, bool)>,
    pub user_data: Vec<PathBuf>,
    pub program_data: Option<PathBuf>,
    pub program_files: Vec<PathBuf>,
    pub shortcuts: Vec<ShortcutRoot>,
    pub startup: Vec<String>,
    pub user_startup: Option<PathBuf>,
}
impl Roots {
    pub fn system() -> Self {
        let mut roots = Self {
            program_data: known(&FOLDERID_ProgramData),
            program_files: [FOLDERID_ProgramFiles, FOLDERID_ProgramFilesX86]
                .iter()
                .filter_map(known)
                .collect(),
            ..Self::default()
        };
        for id in [
            FOLDERID_LocalAppData,
            FOLDERID_RoamingAppData,
            FOLDERID_LocalAppDataLow,
        ] {
            if let Some(path) = known(&id)
                && path.components().count() >= 3
            {
                roots.user_data.push(path.clone());
                roots.folders.push((path, true));
            }
        }
        for (id, user) in [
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
        if let (Some(startup), Some(common)) =
            (known(&FOLDERID_Startup), known(&FOLDERID_CommonStartup))
        {
            roots.startup = vec![reference_path(&startup), reference_path(&common)];
            if startup.components().count() >= 4
                && !below(&reference_path(&common), &reference_path(&startup))
                && !below(&reference_path(&startup), &reference_path(&common))
                && let Some(programs) = known(&FOLDERID_Programs)
                && startup
                    .parent()
                    .is_some_and(|p| reference_path(p) == reference_path(&programs))
            {
                roots.user_startup = Some(startup.clone());
            }
            for (id, user, menu) in [
                (FOLDERID_Desktop, true, false),
                (FOLDERID_PublicDesktop, false, false),
                (FOLDERID_Programs, true, true),
                (FOLDERID_CommonPrograms, false, true),
            ] {
                if let Some(dir) = known(&id)
                    && dir.components().count() >= 3
                    && ![&startup, &common]
                        .iter()
                        .any(|p| below(&reference_path(p), &reference_path(&dir)))
                {
                    roots.shortcuts.push(ShortcutRoot { dir, user, menu });
                }
            }
        }
        roots
    }
    pub fn valid_startup_link(&self, path: &Path) -> bool {
        self.user_startup.as_ref().is_some_and(|dir| {
            path.parent()
                .is_some_and(|parent| lower(dir) == lower(parent))
                && self
                    .startup
                    .first()
                    .is_some_and(|p| *p == reference_path(dir))
                && !self
                    .startup
                    .iter()
                    .skip(1)
                    .any(|p| below(p, &reference_path(path)))
        }) && path.to_str().is_some_and(|s| {
            command::local_path(s).is_some()
                && !s.contains('/')
                && s.split('\\')
                    .skip(1)
                    .all(|p| clean_text(p) && !p.ends_with('.') && !super::is_isolated(p))
        }) && path
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("lnk"))
            && path
                .file_stem()
                .and_then(|s| s.to_str())
                .is_some_and(segment)
            && command::local_drive(path)
    }
    // Known folders can be redirected. A current-user root is not evidence
    // of private scope if the same location is also a public shortcut root.
    fn overlaps_public_shortcuts(&self, id: &str) -> bool {
        self.shortcuts.iter().filter(|r| !r.user).any(|root| {
            let public = reference_path(&root.dir);
            below(&public, id) || below(id, &public)
        })
    }

    pub fn valid_shortcut(&self, path: &Path, current_user_only: bool) -> bool {
        self.shortcut_location(path, current_user_only)
            && path
                .file_stem()
                .and_then(|s| s.to_str())
                .is_some_and(segment)
    }

    // A reserved filename must still meet every location and scope check.
    // Only retired::product can attest a specific uninstaller in its own menu.
    pub(super) fn shortcut_location(&self, path: &Path, current_user_only: bool) -> bool {
        let Some(raw) = path.to_str() else {
            return false;
        };
        command::local_path(raw).is_some()
            && command::local_drive(path)
            && !(current_user_only && self.overlaps_public_shortcuts(&reference_path(path)))
            && !self.startup.iter().any(|p| below(p, &reference_path(path)))
            && !raw.contains('/')
            && raw
                .split('\\')
                .skip(1)
                .all(|p| clean_text(p) && !p.ends_with('.') && !super::is_isolated(p))
            && path
                .extension()
                .is_some_and(|e| e.eq_ignore_ascii_case("lnk"))
            && path.parent().is_some_and(|parent| {
                self.shortcuts.iter().any(|root| {
                    (root.user || !current_user_only)
                        && under_root(parent, &root.dir, if root.menu { MENU_DEPTH } else { 0 })
                })
            })
    }
    pub fn valid_private_folder(&self, path: &Path) -> bool {
        let id = reference_path(path);
        let overlaps = |p: &str| below(p, &id) || below(&id, p);
        self.valid_folder(path)
            && !self.startup.iter().any(|p| overlaps(p))
            && !self
                .shortcuts
                .iter()
                .any(|r| overlaps(&reference_path(&r.dir)))
            && self
                .user_data
                .iter()
                .any(|root| lower(root) != id && under_root(path, root, 2))
            && path.to_str().is_some_and(|p| {
                p.split('\\')
                    .skip(1)
                    .all(|s| clean_text(s) && !s.ends_with('.') && !super::is_isolated(s))
            })
    }
    pub fn valid_data_child(&self, path: &Path) -> bool {
        let (Some(name), Some(parent)) = (path.file_name(), path.parent()) else {
            return false;
        };
        (name.eq_ignore_ascii_case("Cache") || name.eq_ignore_ascii_case("Logs"))
            && self.valid_private_folder(parent)
            && path.as_os_str() == parent.join(name).as_os_str()
    }

    pub fn valid_menu_folder(&self, path: &Path) -> bool {
        let id = reference_path(path);
        self.valid_folder(path)
            && !self.overlaps_public_shortcuts(&id)
            && !self.startup.iter().any(|p| below(p, &id) || below(&id, p))
            && self.shortcuts.iter().any(|r| {
                r.menu && r.user && reference_path(&r.dir) != id && under_root(path, &r.dir, 2)
            })
    }

    // Only an empty, previously inventoried, first-level product folder in
    // the normal machine Programs tree. Never relax valid_menu_folder.
    pub(super) fn valid_public_menu(&self, path: &Path) -> bool {
        let Some(data) = &self.program_data else {
            return false;
        };
        let root = data.join(r"Microsoft\Windows\Start Menu\Programs");
        let id = reference_path(path);
        let overlaps = |p: &str| below(p, &id) || below(&id, p);
        public_menu_key(path).is_some()
            && data.components().count() >= 3
            && self.valid_folder(path)
            && path.parent() == Some(root.as_path())
            && self.folders.iter().any(|(p, user)| !user && p == &root)
            && self.startup.len() == 2
            && !self.startup.iter().any(|p| overlaps(p))
            && self
                .shortcuts
                .iter()
                .any(|r| r.menu && !r.user && r.dir == root)
            && self.shortcuts.iter().any(|r| r.menu && r.user)
            && !self
                .shortcuts
                .iter()
                .any(|r| (r.user || !r.menu || r.dir != root) && overlaps(&reference_path(&r.dir)))
            && !self
                .user_data
                .iter()
                .chain(&self.program_files)
                .any(|r| overlaps(&reference_path(r)))
    }

    pub fn valid_empty_folder(&self, path: &Path) -> bool {
        let id = reference_path(path);
        let overlaps = |p: &str| below(p, &id) || below(&id, p);
        self.program_data.as_ref().is_some_and(|root| {
            root.components().count() >= 3
                && path.parent().and_then(Path::parent) == Some(root)
                && under_root(path, root, 2)
        }) && self.valid_folder(path)
            && !self.startup.iter().any(|p| overlaps(p))
            && !self
                .shortcuts
                .iter()
                .any(|r| overlaps(&reference_path(&r.dir)))
            && !self
                .program_files
                .iter()
                .chain(&self.user_data)
                .any(|r| overlaps(&reference_path(r)))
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
                && !self.startup.iter().any(|p| below(p, &id) || below(&id, p))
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
    pub(super) entries: Vec<&'a Entry>,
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
            guard.entries.push(other);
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
                if let Some(leaf) = dir
                    .file_name()
                    .and_then(|s| s.to_str())
                    .filter(|s| segment(s))
                {
                    guard
                        .names
                        .entry(compact(leaf))
                        .or_default()
                        .push(&other.source);
                }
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
                if path
                    .extension()
                    .is_some_and(|s| s.eq_ignore_ascii_case("exe"))
                    && let Some(stem) = path
                        .file_stem()
                        .and_then(|s| s.to_str())
                        .filter(|s| segment(s))
                {
                    guard
                        .names
                        .entry(compact(stem))
                        .or_default()
                        .push(&other.source);
                }
                guard
                    .paths
                    .push((reference_path(&path), Some(other), Reference::Icon))
            }
        }
        guard
    }
    pub(super) fn shared_name(&self, entry: &Entry, name: &str) -> bool {
        self.names
            .get(&compact(name))
            .is_some_and(|owners| owners.iter().any(|&s| s != &entry.source))
    }
    pub(super) fn conflict(&self, entry: &Entry, path: &str) -> bool {
        self.overlaps(entry, path).next().is_some()
    }

    pub(super) fn claimed(&self, path: &str) -> bool {
        self.paths
            .iter()
            .any(|(p, _, kind)| below(path, p) || (*kind == Reference::Install && below(p, path)))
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
