//! Rebuild a small, positive allowlist from the uninstall record on every pass.
//! No display text, fuzzy match, or arbitrary path from a finding becomes an action.
mod app_paths;
pub(super) use app_paths::{installer_link, path_reason};
pub(in crate::cleanup) use app_paths::{pin_alias, restore_alias, unshadowed};

use super::{
    Candidate, Entry, Guard, Kind, Probe, Reader, Roots, Target, inventory, locations, rules,
};
use crate::{
    cleanup::{Contents, KeyPath, Stamp, files, keys, lookup, shared},
    command,
};
use std::path::{Path, PathBuf};
use windows_sys::Win32::System::Registry::{KEY_WOW64_32KEY as X86, KEY_WOW64_64KEY as X64};

pub(super) struct Program {
    file: PathBuf,
    install: PathBuf,
    aliases: Vec<String>,
}

// The class inventory can take several seconds. Check the external evidence
// again right at the write boundary, before saving a new recovery record.
pub(in crate::cleanup) fn folder_current(candidate: &Candidate, roots: &Roots) -> bool {
    let current = crate::registry::enumerate();
    if current.skipped != 0 {
        return false;
    }
    let apps = [&candidate.entry];
    let guard = Guard::new(current.items.iter().map(|row| &row.data).chain(apps));
    let mut probe = Probe::new(&apps, &guard, false);
    let mut items = Vec::new();
    if matches!(
        candidate.target,
        Target::VerifiedFolder(_, Contents::Cache | Contents::Child)
    ) {
        probe.private_folders(roots, &mut items);
    } else {
        probe.exclusive_folders(roots, &mut items);
    }
    !probe.report.truncated && items.contains(candidate)
}

// The registry or file behind the proof can change after the review, or
// between two selected actions. Re-evaluate new layouts before journaling.
pub(in crate::cleanup) fn registry_current(c: &Candidate) -> bool {
    let alias = match &c.target {
        Target::Install(_) => false,
        Target::Key(k) if !k.registration => false,
        Target::VerifiedKey(k) if rules::app_path(k) => true,
        Target::VerifiedKey(k) => {
            return keys::inspect_leaf(k).is_ok_and(|(stamp, _)| stamp == c.stamp);
        }
        _ => return false,
    };
    let current = crate::registry::enumerate();
    if current.skipped != 0 {
        return false;
    }
    let app = &c.entry;
    let apps = [app];
    let guard = Guard::new(current.items.iter().map(|row| &row.data).chain(apps));
    let mut probe = Probe::new(&apps, &guard, false);
    if let Target::Key(k) = &c.target {
        return super::settings::requires_check(app, k).is_ok_and(|x| !x)
            && probe.key_risk(app, k).is_ok_and(|r| r.is_none());
    }
    if !probe.system_references() || probe.report.truncated || probe.service_inventory_incomplete {
        return false;
    }
    if alias {
        return command::icon_location(&app.icon).is_some_and(|(f, _)| probe.launch_allowed(&f))
            && app_paths::candidate(app, &guard).as_ref() == Some(c);
    }
    let mut items = Vec::new();
    probe.installer_settings(app, &mut items);
    !probe.report.truncated && items.contains(c)
}

// A catalog display row may merge identical uninstall records. For a new
// write require the other hive and other machine view to be explicitly absent.
pub(super) fn source_clear(user: bool, view: u32, name: &str) -> bool {
    let path = format!(r"{}\{name}", crate::registry::ROOT);
    inventory::COMMON.into_iter().all(|(other, bits)| {
        (user == other && (user || bits == view))
            || Reader::open(other, bits, &path)
                .is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound)
    })
}

pub(in crate::cleanup) fn single_source(app: &Entry) -> bool {
    source_clear(app.source.user, app.source.view, &app.source.key)
}

fn same_path(text: &str, expected: &Path) -> bool {
    lookup::path_from(text)
        .is_some_and(|p| rules::reference_path(&p) == rules::reference_path(expected))
}

// Only standalone switches with no user data, redirections or second program.
pub(super) fn simple_arguments(raw: &str) -> bool {
    matches!(
        raw.to_ascii_lowercase().as_str(),
        "" | "--autostart"
            | "--auto-start"
            | "--startup"
            | "-startup"
            | "/startup"
            | "--background"
            | "--minimized"
            | "/minimized"
    )
}

pub(in crate::cleanup) fn run_program(raw: &str) -> Option<PathBuf> {
    if raw != raw.trim() || raw.chars().any(char::is_control) {
        return None;
    }
    let (file, args) = command::split_command(raw)?;
    if !simple_arguments(args) || (!raw.starts_with('"') && file.contains(char::is_whitespace)) {
        return None;
    }
    launch_path(file)
}

pub(super) fn launch_path(raw: &str) -> Option<PathBuf> {
    let file = lookup::path_from(raw)?;
    if !command::local_drive(&file)
        || raw.contains(['%', '$', '/'])
        || !file.extension()?.eq_ignore_ascii_case("exe")
        || !shared::specific_folder(&rules::reference_path(file.parent()?), |_| true)
        || matches!(
            file.file_stem()?.to_str()?.to_ascii_lowercase().as_str(),
            "cmd"
                | "powershell"
                | "pwsh"
                | "mshta"
                | "wscript"
                | "cscript"
                | "svchost"
                | "rundll32"
                | "regsvr32"
                | "msiexec"
                | "explorer"
                | "java"
                | "javaw"
                | "python"
                | "pythonw"
                | "node"
                | "dotnet"
                | "conhost"
        )
    {
        return None;
    }
    Some(file)
}

// A dedicated .ico file is not itself the executable. For this one link
// schema derive the EXE name independently from the registered directory.
pub(in crate::cleanup) fn shortcut_program(app: &Entry) -> Option<PathBuf> {
    let (icon, _) = command::icon_location(&app.icon)?;
    if icon.extension()?.eq_ignore_ascii_case("ico") {
        let dir = app.location.as_deref()?;
        return Some(dir.join(format!("{}.exe", dir.file_name()?.to_str()?)));
    }
    Some(icon)
}

pub(super) fn standard_remover(name: &str) -> bool {
    matches!(name, "uninstall" | "uninst")
        || name
            .strip_prefix("unins")
            .is_some_and(|s| s.len() == 3 && s.bytes().all(|b| b.is_ascii_digit()))
}

impl Program {
    // Two additional layouts for single, direct application links only.
    // Do not carry this evidence over to Run, folders or registry actions.
    pub(super) fn link_layout(app: &Entry, guard: &Guard) -> Option<Self> {
        let (icon, _) = command::icon_location(&app.icon)?;
        let icon = lookup::path_from(icon.to_str()?)?;
        let main = shortcut_program(app)?;
        let file = launch_path(main.to_str()?)?;
        let dir = file.parent()?;
        let stem = file.file_stem()?.to_str()?;
        let base = rules::reference_path(dir);
        let source = app.source.key.to_ascii_lowercase();
        let key = source.strip_suffix("_is1").unwrap_or(&source);
        let mut aliases = rules::aliases(app);
        let named = |s: &str| {
            aliases
                .iter()
                .any(|a| rules::compact(a) == rules::compact(s))
        };
        let plan = command::plan(app).ok()?;
        let remove = launch_path(plan.file.to_str()?)?;
        let remover = remove.file_stem()?.to_str()?.to_ascii_lowercase();
        let parent = remove.parent()?;
        let binary = rules::compact(stem);
        if app.component
            || app.installer
            || aliases.is_empty()
            || !shared::specific_folder(&base, locations::usable)
            || !locations::usable(stem)
            || binary.chars().count() < 4
            || binary.starts_with("unins")
            || matches!(
                binary.as_str(),
                "start" | "run" | "host" | "bootstrap" | "manager"
            )
            || !dir.file_name()?.eq_ignore_ascii_case(stem)
            || rules::reference_path(app.location.as_deref()?) != base
            || rules::reference_path(icon.parent()?) != base
            || !rules::segment(key)
            || guard.conflict(app, &base)
            || guard.shared_name(app, stem)
            || aliases.iter().any(|n| guard.shared_name(app, n))
            || (binary == rules::compact(&app.publisher) && !named(stem))
            || rules::reference_path(&remove) == rules::reference_path(&file)
        {
            return None;
        }
        let independent = standard_remover(&remover);
        let proved = if icon.extension()?.eq_ignore_ascii_case("ico") {
            // Same-stem product icon, or a fully named app whose registered
            // updater has the sole uninstall switch. Never select the updater.
            rules::reference_path(parent) == base
                && named(key)
                && (independent
                    && plan.args.is_empty()
                    && icon.file_stem()?.eq_ignore_ascii_case(stem)
                    || remover == "update"
                        && plan.args.eq_ignore_ascii_case("--uninstall")
                        && named(stem)
                        && key.eq_ignore_ascii_case(stem))
        } else {
            independent
                && plan.args.is_empty()
                && key.eq_ignore_ascii_case(stem)
                && rules::reference_path(parent.parent()?) == base
                && matches!(
                    parent.file_name()?.to_str()?.to_ascii_lowercase().as_str(),
                    "uninstall" | "uninst" | "uninstaller"
                )
        };
        if !proved
            || !files::plain_or_missing(&file)
            || !files::plain_or_missing(&remove)
            || (icon != file && !files::plain_or_missing(&icon))
        {
            return None;
        }
        if !named(stem) {
            aliases.push(stem.to_owned());
        }
        Some(Self {
            install: dir.to_owned(),
            file,
            aliases,
        })
    }

    pub(super) fn identify(app: &Entry, guard: &Guard) -> Option<Self> {
        let (file, _) = command::icon_location(&app.icon)?;
        let file = lookup::path_from(file.to_str()?)?;
        let dir = file.parent()?;
        let install = app.location.as_deref().unwrap_or(dir);
        let base = rules::reference_path(install);
        let leaf = install.file_name()?.to_str()?;
        let stem = file.file_stem()?.to_str()?;
        let aliases = rules::aliases(app);
        let named = |s: &str| {
            aliases
                .iter()
                .any(|a| rules::compact(a) == rules::compact(s))
        };
        // A program registering a common launcher or a shared vendor directory
        // cannot claim any of its shortcuts or settings.
        if app.component
            || !command::local_drive(&file)
            || !file.extension()?.eq_ignore_ascii_case("exe")
            || !shared::specific_folder(&base, locations::usable)
            || !locations::usable(stem)
            || stem.to_ascii_lowercase().starts_with("unins")
            || !named(leaf) && !named(stem)
            || rules::compact(leaf) == rules::compact(&app.publisher) && !named(leaf)
            || guard.conflict(app, &base)
            || guard.shared_name(app, stem)
            || guard.shared_name(app, leaf)
            || aliases.iter().any(|name| guard.shared_name(app, name))
        {
            return None;
        }
        match &app.location {
            Some(_) if rules::reference_path(dir) == base => {}
            Some(_)
                if named(leaf)
                    && named(stem)
                    && dir
                        .parent()
                        .is_some_and(|p| rules::reference_path(p) == base)
                    && matches!(
                        dir.file_name()?.to_str()?.to_ascii_lowercase().as_str(),
                        "bin" | "x64" | "x86" | "arm64"
                    ) => {}
            // InstallLocation is optional. In its absence only accept two
            // different registered programs in the same product-named directory.
            None if named(leaf)
                && named(stem)
                && command::plan(app).is_ok_and(|p| {
                    p.file
                        .parent()
                        .is_some_and(|parent| rules::reference_path(parent) == base)
                        && rules::reference_path(&p.file) != rules::reference_path(&file)
                }) => {}
            _ => return None,
        }
        Some(Self {
            install: install.to_path_buf(),
            file,
            aliases,
        })
    }

    pub(super) fn named(&self, name: &str) -> bool {
        self.aliases
            .iter()
            .any(|alias| rules::compact(alias) == rules::compact(name))
    }

    // A localized display name need not equal the executable. The extra
    // aliases are not proof of directory ownership. A separate manifest
    // and independent path evidence are mandatory for folder operations.
    pub(super) fn corroborated(app: &Entry, guard: &Guard) -> Option<Self> {
        let (icon, _) = command::icon_location(&app.icon)?;
        let file = launch_path(icon.to_str()?)?;
        let dir = file.parent()?;
        let base = rules::reference_path(dir);
        let stem = file.file_stem()?.to_str()?;
        let leaf = dir.file_name()?.to_str()?;
        let mut aliases = rules::aliases(app);
        let named = |s: &str| {
            aliases
                .iter()
                .any(|a| rules::compact(a) == rules::compact(s))
        };
        let plan = command::plan(app).ok()?;
        let uninstaller = launch_path(plan.file.to_str()?)?;
        let binary = rules::compact(stem);
        let folder = rules::compact(leaf);
        if app.component
            || app.installer
            || aliases.is_empty()
            || !shared::specific_folder(&base, locations::usable)
            || !locations::usable(stem)
            || binary.starts_with("unins")
            || matches!(
                binary.as_str(),
                "update" | "start" | "run" | "app" | "host" | "install" | "bootstrap" | "manager"
            )
            || folder == rules::compact(&app.publisher) && !named(leaf)
            || guard.conflict(app, &base)
            || guard.shared_name(app, leaf)
            || guard.shared_name(app, stem)
            || aliases.iter().any(|s| guard.shared_name(app, s))
            || rules::reference_path(uninstaller.parent()?) != base
            || rules::reference_path(&file) == rules::reference_path(&uninstaller)
            || app
                .location
                .as_deref()
                .is_some_and(|p| rules::reference_path(p) != base)
        {
            return None;
        }
        let removal = uninstaller.file_stem()?.to_str()?.to_ascii_lowercase();
        let explicit_remover =
            standard_remover(&removal) || removal.strip_prefix("uninstall ").is_some_and(named);
        // Without InstallLocation also require agreement with a product or
        // registration name. Never infer ownership from a vendor root alone.
        let source = app.source.key.to_ascii_lowercase();
        let source = source.strip_suffix("_is1").unwrap_or(&source);
        let registered =
            rules::segment(source) && (source.eq_ignore_ascii_case(stem) || named(source));
        let spelling = |name: &str| name.replace([' ', '-'], "").to_lowercase();
        let exact = spelling(leaf) == spelling(stem)
            && (binary.chars().count() >= 4 || registered && binary.chars().count() >= 3);
        let identified = if app.location.is_some() {
            named(leaf) || named(stem) || exact
        } else {
            named(leaf) && named(stem) || registered && (exact || named(stem))
        };
        if !identified
            || !explicit_remover
            || !files::plain_or_missing(&file)
            || !files::plain_or_missing(&uninstaller)
        {
            return None;
        }
        if !named(stem) && (exact || named(leaf) && app.location.is_some()) {
            aliases.push(stem.to_owned());
        }
        Some(Self {
            install: dir.to_owned(),
            file,
            aliases,
        })
    }

    pub(super) fn owns_removal_link(&self, app: &Entry, path: &Path, target: &Path) -> bool {
        let Some(label) = path
            .file_stem()
            .and_then(|s| s.to_str())
            .map(rules::compact)
        else {
            return false;
        };
        let Ok(plan) = command::plan(app) else {
            return false;
        };
        !app.installer
            && plan.args.is_empty()
            && rules::reference_path(&plan.file) == rules::reference_path(target)
            && rules::reference_path(target) != rules::reference_path(&self.file)
            && target
                .parent()
                .is_some_and(|p| rules::reference_path(p) == rules::reference_path(&self.install))
            && rules::aliases(app).iter().any(|name| {
                let name = rules::compact(name);
                ["卸载", "uninstall"].iter().any(|prefix| {
                    label == format!("{prefix}{name}") || label == format!("{name}{prefix}")
                })
            })
    }

    pub(super) fn owns_link(&self, path: &Path, target: &Path) -> bool {
        path.file_stem()
            .and_then(|s| s.to_str())
            .is_some_and(|name| self.named(name))
            && rules::reference_path(target) == rules::reference_path(&self.file)
    }

    pub(super) fn owns_launch(&self, name: &str, file: &Path) -> bool {
        let name = rules::compact(name);
        rules::reference_path(file) == rules::reference_path(&self.file)
            && self.aliases.iter().any(|s| {
                name.strip_prefix(&rules::compact(s)).is_some_and(|suffix| {
                    matches!(
                        suffix,
                        "" | "startup"
                            | "autostart"
                            | "logon"
                            | "startuptask"
                            | "update"
                            | "updater"
                            | "updatetask"
                            | "background"
                    )
                })
            })
    }

    fn owns(&self, app: &Entry, key: &KeyPath, values: &keys::Values) -> bool {
        if rules::app_path(key) {
            return key.path.rsplit_once('\\').is_some_and(|(_, leaf)| {
                self.file
                    .file_name()
                    .is_some_and(|name| name.eq_ignore_ascii_case(leaf))
            }) && key.user == app.source.user
                && key.view == X64
                && app_paths::fields(&self.file, values);
        }
        // Some installers keep exactly these four values in an EXE-named
        // leaf. A default string or language setting alone proves nothing.
        if values.contains_key("") {
            return values.len() == 4
                && (key.user || key.view == app.source.view)
                && app.location.as_deref().is_some_and(|dir| {
                    rules::reference_path(dir) == rules::reference_path(&self.install)
                })
                && self.file.file_stem().is_some_and(|stem| {
                    key.path
                        .rsplit_once('\\')
                        .is_some_and(|(_, name)| stem.eq_ignore_ascii_case(name))
                })
                && same_path(&values[""], &self.file)
                && values
                    .get("installdir")
                    .is_some_and(|v| same_path(v, &self.install))
                && !app.version.is_empty()
                && values.get("version") == Some(&app.version)
                && values.get("language").is_some_and(|v| {
                    !v.is_empty()
                        && v.len() <= 32
                        && v.trim() == v
                        && v.chars()
                            .all(|c| c.is_alphanumeric() || matches!(c, '-' | '_' | ' '))
                });
        }
        // Do not guess the ownership of opaque data, unrelated settings,
        // nested products or conflicting paths. One real path is mandatory.
        let mut anchored = false;
        for (field, value) in values {
            let valid = match field.as_str() {
                "installlocation" | "installdir" | "installpath" | "exepath" | "path" => {
                    anchored = true;
                    same_path(value, &self.file)
                        || (field != "exepath" && same_path(value, &self.install))
                }
                "productname" | "displayname" => self.named(value),
                "publisher" | "companyname" => {
                    !app.publisher.is_empty() && app.publisher.eq_ignore_ascii_case(value)
                }
                "version" | "displayversion" => !app.version.is_empty() && app.version == *value,
                _ => false,
            };
            if !valid {
                return false;
            }
        }
        anchored
    }

    // The registry value is evidence only. Construct the path independently
    // from the current user's known data roots and exact product spellings.
    fn storage(
        &self,
        app: &Entry,
        key: &KeyPath,
        values: &keys::Values,
        roots: &Roots,
        guard: &Guard,
    ) -> Option<Vec<PathBuf>> {
        if !key.user
            || !rules::valid_key(key)
            || key.registration
            || !values.contains_key("exepath")
        {
            return None;
        }
        let mut metadata = values.clone();
        let mut dirs = Vec::new();
        for field in ["cachedir", "cachepath", "logdir", "logpath"] {
            let Some(raw) = metadata.remove(field) else {
                continue;
            };
            let path = roots.user_data.iter().find_map(|root| {
                locations::hints(app).into_iter().find_map(|(name, _)| {
                    let leaf = name.rsplit('\\').next()?;
                    let product = root.join(&name);
                    if !self.named(leaf)
                        || guard.shared_name(app, leaf)
                        || !roots.valid_private_folder(&product)
                        || guard.claimed(&rules::reference_path(&product))
                    {
                        return None;
                    }
                    if product.as_os_str().eq_ignore_ascii_case(&raw) {
                        return Some(product);
                    }
                    let child = product.join(if field.starts_with("log") {
                        "Logs"
                    } else {
                        "Cache"
                    });
                    (child.as_os_str().eq_ignore_ascii_case(&raw) && roots.valid_data_child(&child))
                        .then_some(child)
                })
            })?;
            if !dirs.contains(&path) {
                dirs.push(path);
            }
        }
        (!dirs.is_empty() && self.owns(app, key, &metadata)).then_some(dirs)
    }
}

impl Probe<'_, '_> {
    // Only pay this cost for a real, independently identified cache. A different
    // program can use the same path without registering its executable there.
    pub(super) fn storage_unshared(&mut self, owner: &Entry, id: &str) -> bool {
        let mut seen = std::collections::HashSet::new();
        for &other in &self.guard.entries {
            if other.source == owner.source {
                continue;
            }
            for (name, _) in locations::hints(other) {
                let key = format!(r"Software\{name}");
                if !seen.insert(key.to_lowercase()) {
                    continue;
                }
                for (user, view) in inventory::COMMON {
                    if !self.budget() {
                        return false;
                    }
                    let reader = match Reader::open(user, view, &key) {
                        Ok(reader) => reader,
                        Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
                        Err(_) => return false,
                    };
                    for field in [
                        "CacheDir",
                        "CachePath",
                        "LogDir",
                        "LogPath",
                        "DataDir",
                        "DataPath",
                        "UserDataDir",
                        "ProfileDir",
                    ] {
                        let raw = match reader.text(field) {
                            Ok(None) => continue,
                            Ok(Some(text)) => text,
                            Err(_) => return false,
                        };
                        let Some(path) = lookup::path_from(&raw) else {
                            return false;
                        };
                        let other = rules::reference_path(&path);
                        if rules::below(id, &other) || rules::below(&other, id) {
                            return false;
                        }
                    }
                }
            }
        }
        true
    }

    // Register these before the system and COM inventories, so a dependency
    // vetoes the directory even if its file is missing. Never fall back to an
    // ordinary directory move when the stricter content check fails.
    pub(super) fn private_folders(&mut self, roots: &Roots, items: &mut Vec<Candidate>) {
        if roots.user_data.is_empty() {
            return;
        }
        let mut checked = std::collections::HashSet::new();
        for &app in self.apps {
            let primary = Program::identify(app, self.guard);
            let standard = primary.is_some();
            let Some(program) = primary.or_else(|| Program::corroborated(app, self.guard)) else {
                continue;
            };
            for (name, _) in locations::hints(app) {
                let leaf = name.rsplit('\\').next().unwrap_or_default();
                if !program.named(leaf) || self.guard.shared_name(app, leaf) {
                    continue;
                }
                if !self.budget() {
                    return;
                }
                let key = KeyPath {
                    user: true,
                    view: X64,
                    path: format!(r"Software\{name}"),
                    registration: false,
                };
                let Ok((_, values)) = keys::inspect_leaf(&key) else {
                    continue;
                };
                let Some(dirs) = program.storage(app, &key, &values, roots, self.guard) else {
                    continue;
                };
                for path in dirs {
                    let child = roots.valid_data_child(&path);
                    if !standard && !child {
                        continue;
                    }
                    let id = rules::reference_path(&path);
                    if !checked.insert(id.clone()) {
                        continue;
                    }
                    items.retain(|c| !matches!(&c.target, Target::Folder(dir) if rules::reference_path(dir) == id));
                    let mut overlap = false;
                    items.retain(|c| {
                        if let Target::Folder(dir) | Target::VerifiedFolder(dir, _) = &c.target {
                            let other = rules::reference_path(dir);
                            if rules::below(&id, &other) || rules::below(&other, &id) {
                                let own_parent = child
                                    && c.entry.source == app.source
                                    && matches!(c.target, Target::Folder(_))
                                    && path
                                        .parent()
                                        .is_some_and(|p| rules::reference_path(p) == other);
                                overlap |= !own_parent;
                                self.push(
                                    &c.entry,
                                    Kind::Folder,
                                    c.detail(),
                                    if own_parent {
                                        "已单独核对缓存或日志子目录，保留整个产品数据目录。".into()
                                    } else {
                                        "与其他候选目录重叠，已阻止整体隔离。".into()
                                    },
                                    true,
                                );
                                return false;
                            }
                        }
                        true
                    });
                    if child
                        && (app.installer
                            || program.file.to_str().and_then(launch_path).is_none()
                            || !files::plain_or_missing(&program.file))
                    {
                        self.push(
                            app,
                            Kind::Folder,
                            path.display().to_string(),
                            "无法核实缓存或日志对应的独立主程序，已保护。".into(),
                            true,
                        );
                        continue;
                    }
                    let (kind, result) = if child {
                        (
                            Contents::Child,
                            files::private::inspect_as(&path, Contents::Child, |_, _| true),
                        )
                    } else {
                        (Contents::Cache, files::private::inspect(&path))
                    };
                    match result {
                        Ok(stamp) if !overlap && self.storage_unshared(app, &id) => items.push(Candidate {
                            entry: app.clone(),
                            target: Target::VerifiedFolder(path,kind),
                            stamp,
                        }),
                        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                        _ => self.push(
                            app,
                            Kind::Folder,
                            path.display().to_string(),
                            "设置指向此目录，但存在路径重叠、混合内容或无法排除其他软件共用，已保护。"
                                .into(),
                            true,
                        ),
                    }
                }
            }
        }
    }

    pub(super) fn offer(
        &mut self,
        app: &Entry,
        target: Target,
        stamp: Stamp,
        items: &mut Vec<Candidate>,
    ) {
        if self.seen.insert(target.address().to_lowercase()) {
            items.push(Candidate {
                entry: app.clone(),
                target,
                stamp,
            });
        }
    }

    fn verified_startup_links(
        &mut self,
        roots: &Roots,
        app: &Entry,
        program: &Program,
        names: &[String],
        items: &mut Vec<Candidate>,
    ) {
        if let Some(dir) = &roots.user_startup
            && self.launch_allowed(&program.file)
        {
            for name in names {
                if !self.budget() {
                    return;
                }
                let path = dir.join(format!("{name}.lnk"));
                if roots.valid_startup_link(&path)
                    && !self.guard.conflict(app, &rules::lower(&path))
                    && let Ok((stamp, target)) = files::shortcut(&path)
                    && target.to_str().and_then(launch_path).is_some()
                    && program.owns_link(&path, &target)
                {
                    self.offer(app, Target::StartupLink(path), stamp, items);
                }
            }
        }
    }

    pub(super) fn verified(&mut self, roots: &Roots, items: &mut Vec<Candidate>) {
        for &app in self.apps {
            if !self.budget() {
                return;
            }
            self.installer_settings(app, items);
            if !self.report.truncated
                && !self.system_unknown
                && !self.service_inventory_incomplete
                && let Some(c) = app_paths::candidate(app, self.guard)
                && command::icon_location(&app.icon)
                    .is_some_and(|(file, _)| self.launch_allowed(&file))
            {
                self.offer(app, c.target, c.stamp, items);
            }
            let primary = Program::identify(app, self.guard);
            let standard = primary.is_some();
            let Some(program) = primary.or_else(|| Program::corroborated(app, self.guard)) else {
                continue;
            };
            let approved: Vec<_> = items
                .iter()
                .filter_map(|c| match &c.target {
                    Target::VerifiedFolder(path, Contents::Cache | Contents::Child)
                        if c.entry.source == app.source =>
                    {
                        Some(path.clone())
                    }
                    _ => None,
                })
                .collect();
            let guard = self.guard;
            let owns = |key: &KeyPath, values: &keys::Values| {
                if !standard {
                    // The supplemental proof is per binary. A directory
                    // string alone cannot authorize a newly matched key.
                    return (key.user || key.view == app.source.view)
                        && (values.contains_key("") || values.contains_key("exepath"))
                        && program.owns(app, key, values);
                }
                // The four-field installer schema is new too. Require the
                // independent remover even for a matching display name.
                if values.contains_key("") {
                    return Program::corroborated(app, guard).is_some()
                        && program.owns(app, key, values);
                }
                program.owns(app, key, values)
                    || !approved.is_empty()
                        && program
                            .storage(app, key, values, roots, guard)
                            .is_some_and(|dirs| dirs.iter().all(|dir| approved.contains(dir)))
            };
            // Upgrade an ordinary match when it has the same independent proof.
            // Losing the proof on the next scan then invalidates the selection.
            for item in items.iter_mut().filter(|c| c.entry.source == app.source) {
                if let Target::Key(key) = &item.target
                    && !key.registration
                    && let Ok((stamp, values)) = keys::inspect_leaf(key)
                    && stamp.revision == item.stamp.revision
                    && owns(key, &values)
                {
                    item.target = Target::VerifiedKey(key.clone());
                    item.stamp = stamp;
                }
            }
            let mut keys = Vec::new();
            let mut link_names = Vec::new();
            for (name, _) in locations::hints(app) {
                let leaf = name.rsplit('\\').next().unwrap_or_default();
                if !program.named(leaf) || self.guard.shared_name(app, leaf) {
                    continue;
                }
                keys.push(format!(r"Software\{name}"));
                if !name.contains('\\') {
                    link_names.push(name);
                }
            }
            if standard {
                self.verified_startup_links(roots, app, &program, &link_names, items);
            }
            for path in keys {
                for (user, view) in [(true, X64), (false, X64), (false, X86)] {
                    if !user && app.source.user {
                        continue;
                    }
                    let key = KeyPath {
                        user,
                        view,
                        path: path.clone(),
                        registration: false,
                    };
                    let target = Target::VerifiedKey(key.clone());
                    if self.seen.contains(&target.address().to_lowercase()) {
                        continue;
                    }
                    if !self.budget() {
                        return;
                    }
                    if let Ok((stamp, values)) = keys::inspect_leaf(&key)
                        && owns(&key, &values)
                    {
                        self.offer(app, target, stamp, items);
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        catalog::fixture,
        cleanup::{TestKey, test_settings_key},
    };

    fn product() -> Entry {
        let mut app = fixture("Harbor Mail", "Harbor LLC", "", None, true);
        app.location = Some(r"C:\Apps\Harbor Mail".into());
        app.icon = r"C:\Apps\Harbor Mail\HarborMail.exe".into();
        app
    }

    #[test]
    fn app_paths_allows_only_one_matching_executable_and_its_private_search_path() {
        let app = product();
        let guard = Guard::new(std::iter::once(&app));
        let program = Program::identify(&app, &guard).unwrap();
        let key = KeyPath {
            user: true,
            view: X64,
            registration: false,
            path: format!(r"{}\HarborMail.exe", rules::APP_PATHS),
        };
        assert!(rules::app_path(&key) && !rules::valid_key(&key));
        for path in [
            rules::APP_PATHS.to_owned(),
            format!(r"{}\Sub\HarborMail.exe", rules::APP_PATHS),
            format!(r"{}\HarborMail.dll", rules::APP_PATHS),
            format!(r"{}\..\HarborMail.exe", rules::APP_PATHS),
            r"Software\Microsoft\Windows\CurrentVersion\Run\HarborMail.exe".into(),
        ] {
            assert!(!rules::valid_leaf(&KeyPath {
                path,
                ..key.clone()
            }));
        }
        // Use real registry data, but exercise the App Paths schema only on a
        // private volatile fixture. Do not create a launchable shell registration.
        let (base, _root) = test_settings_key();
        let path = format!(r"{base}\HarborMail.exe");
        let _leaf = TestKey::create(
            path.clone(),
            &[
                ("", format!("\"{}\"", app.icon)),
                ("Path", r"C:\Apps\Harbor Mail".into()),
            ],
        );
        let (_, values) = keys::inspect_leaf(&KeyPath {
            path,
            ..key.clone()
        })
        .unwrap();
        assert!(program.owns(&app, &key, &values));
        let other = KeyPath {
            path: format!(r"{}\Other.exe", rules::APP_PATHS),
            ..key.clone()
        };
        assert!(!program.owns(&app, &other, &values));
        for (field, value) in [
            ("", r"C:\Apps\Harbor Mail\HarborMail.exe --another"),
            ("", r"C:\Apps\Harbor Mail Plus\HarborMail.exe"),
            ("", r"C:\Apps\Harbor Mail\Other.exe"),
            ("path", r"C:\Apps\Harbor Mail;C:\Apps\Calendar"),
            ("path", r"C:\Apps"),
            ("delegateexecute", "{other}"),
        ] {
            let mut changed = values.clone();
            changed.insert(field.into(), value.into());
            assert!(!program.owns(&app, &key, &changed), "{field}: {value}");
        }
        assert!(!program.owns(&app, &key, &keys::Values::new()));
    }

    #[test]
    fn no_deep_actions_for_generic_or_unanchored_programs_or_a_second_owner() {
        let mut app = product();
        let unique = Guard::default();
        app.icon = r"C:\Apps\Harbor Mail\bin\HarborMail.exe".into();
        assert!(Program::identify(&app, &unique).is_some());
        app.icon = r"C:\Apps\Harbor Mail\Other\HarborMail.exe".into();
        assert!(Program::identify(&app, &unique).is_none());
        app = product();
        app.location = None;
        assert!(Program::identify(&app, &unique).is_none());
        app.command = r#""C:\Apps\Harbor Mail\uninstall.exe" /remove"#.into();
        assert!(Program::identify(&app, &unique).is_some());
        app.location = Some(r"C:\Apps\Harbor".into());
        assert!(Program::identify(&app, &unique).is_none());
        for path in [
            r"C:\Apps\Harbor Mail\launcher.exe",
            r"C:\Apps\Harbor Mail\unins000.exe",
            r"C:\Windows\Harbor Mail\HarborMail.exe",
        ] {
            app.location = Path::new(path).parent().map(Path::to_path_buf);
            app.icon = path.into();
            assert!(Program::identify(&app, &unique).is_none());
        }
        let app = product();
        let mut other = fixture("Neighbor", "", "", None, false);
        other.icon = r"C:\Vendor\Another\HarborMail.exe".into();
        assert!(Program::identify(&app, &Guard::new([&app, &other].into_iter())).is_none());
    }
}
