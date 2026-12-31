//! Extra installer schemas. Reconstruct the address from the registration,
//! never from an inventory row. A shared executable basename is insufficient
//! for a shell alias, but independent products can have private path records.
mod owner;
mod readonly;
use super::{Candidate, Entry, Guard, Probe, Reader, Target, locations, rules, verified};
use crate::{
    cleanup::{KeyPath, files, keys, shared},
    command,
};
pub(in crate::cleanup) use owner::Install;
use std::{io, path::Path};
use windows_sys::Win32::System::Registry::{KEY_WOW64_32KEY as X86, KEY_WOW64_64KEY as X64};

fn absent(k: &KeyPath) -> bool {
    Reader::open(k.user, k.view, &k.path).is_err_and(|e| e.kind() == io::ErrorKind::NotFound)
}

fn literal(raw: &str, dir: &Path) -> bool {
    !raw.contains(['%', '$', ';', '"', '/'])
        && dir
            .as_os_str()
            .eq_ignore_ascii_case(raw.strip_suffix('\\').unwrap_or(raw))
}

fn paired(values: &keys::Values, dir: &Path) -> bool {
    values.len() == 2
        && values
            .get("path")
            .is_some_and(|v| values.get("path64") == Some(v) && literal(v, dir))
}

fn unique(app: &Entry, guard: &Guard, name: &str, dir: &Path) -> bool {
    let id = rules::reference_path(dir);
    rules::supports_force(app)
        && !app.source.user
        && rules::clean_text(&app.version)
        && rules::clean_text(&app.publisher)
        && locations::usable(name)
        && app.source.key.eq_ignore_ascii_case(name)
        && rules::compact(&app.publisher) != rules::compact(name)
        && shared::specific_folder(&id, locations::usable)
        && !guard.conflict(app, &id)
        && !guard.shared_name(app, name)
        && !guard.shared_name(app, &app.name)
        && !guard
            .entries
            .iter()
            .any(|e| e.source != app.source && e.source.key.eq_ignore_ascii_case(name))
}

fn paired_product(
    app: &Entry,
    dir: &Path,
    file: &Path,
    remove: &Path,
    info: &files::product::Product,
) -> bool {
    app.source.view == X64
        && dir
            .file_name()
            .is_some_and(|n| n.eq_ignore_ascii_case(&app.source.key))
        && app
            .location
            .as_deref()
            .is_some_and(|d| rules::reference_path(d) == rules::reference_path(dir))
        && remove
            .file_name()
            .is_some_and(|n| n.eq_ignore_ascii_case("uninstall.exe"))
        && !info.company.is_empty()
        && info.company.eq_ignore_ascii_case(&app.publisher)
        && !info.version.is_empty()
        && info.version == app.version
        && file
            .file_name()
            .is_some_and(|n| n.eq_ignore_ascii_case(&info.original))
}

fn missing_root(dir: &Path) -> bool {
    let Some(root) = dir.parent().filter(|p| p.parent().is_none()) else {
        return false;
    };
    if !files::fixed(root) {
        return false;
    }
    let Ok(_pin) = files::dir(root, false, true) else {
        return false;
    };
    dir.symlink_metadata()
        .is_err_and(|e| e.kind() == io::ErrorKind::NotFound)
}

fn compatible_user_key(key: &KeyPath, dir: &Path) -> bool {
    let Ok(reader) = Reader::open(key.user, key.view, &key.path) else {
        return false;
    };
    match (reader.raw("Path"), reader.raw("Path64")) {
        (Ok(None), Ok(None)) => reader.name(0, true).is_ok_and(|n| n.is_none()),
        (Ok(Some(_)), Ok(Some(_))) => reader
            .strict_string("Path")
            .is_ok_and(|v| literal(&v, dir) && reader.strict_string("Path64").ok() == Some(v)),
        _ => false,
    }
}

// A missing top-level directory normally has no pinnable parent. For this
// registry-only case pin the volume root itself and require positive NOT_FOUND.
// This proof is never used to move a file or authorize a service or launch.
fn missing_version(app: &Entry, dir: &Path, file: &Path, remove: &Path) -> bool {
    let parts: Vec<_> = app.version.split('.').collect();
    if app.location.is_some()
        || app.source.view != X86
        || parts.len() < 3
        || parts.len() > 4
        || !parts
            .iter()
            .all(|v| !v.is_empty() && v.bytes().all(|c| c.is_ascii_digit()))
        || !app
            .name
            .eq_ignore_ascii_case(&format!("{} {}", app.source.key, app.version))
        || !dir.file_name().is_some_and(|n| {
            n.eq_ignore_ascii_case(format!("{} {}.{}", app.source.key, parts[0], parts[1]))
        })
        || !remove
            .file_name()
            .is_some_and(|n| n.eq_ignore_ascii_case("uninst.exe"))
    {
        return false;
    }
    missing_root(dir)
        && [dir, file, remove].into_iter().all(|p| {
            p.symlink_metadata()
                .is_err_and(|e| e.kind() == io::ErrorKind::NotFound)
        })
}

impl Probe<'_, '_> {
    pub(super) fn installer_settings(&mut self, app: &Entry, items: &mut Vec<Candidate>) {
        if app.source.user
            || !rules::supports_force(app)
            || !locations::usable(&app.source.key)
            || self.report.truncated
            || self.system_unknown
            || self.service_inventory_incomplete
            || !self.budget()
        {
            return;
        }
        let relative = match app.source.view {
            X64 => app.source.key.clone(),
            X86 => {
                // Only the publisher spelling already derived from a known
                // company suffix, never an arbitrary vendor or its parent.
                let Some((vendor, _)) = app.publisher.rsplit_once(' ') else {
                    return;
                };
                let vendor = vendor.trim_end_matches([',', '.', ' ']);
                let expected = format!(r"{vendor}\{}", app.source.key);
                if self.guard.shared_name(app, vendor)
                    || !locations::hints(app)
                        .iter()
                        .any(|(n, _)| n.eq_ignore_ascii_case(&expected))
                {
                    return;
                }
                expected
            }
            _ => return,
        };
        let machine = KeyPath {
            user: false,
            view: app.source.view,
            registration: false,
            path: format!(r"Software\{relative}"),
        };
        // Avoid reading unrelated values under arbitrary uninstall IDs.
        // Only a literal installer field can lead to a full leaf check.
        let field = if machine.view == X64 {
            "Path64"
        } else {
            "Install_Dir"
        };
        if !rules::valid_key(&machine)
            || Reader::open(false, machine.view, &machine.path)
                .and_then(|k| k.strict_string(field))
                .is_err()
            || !verified::single_source(app)
        {
            return;
        }
        let Ok((stamp, values)) = keys::inspect_leaf(&machine) else {
            return;
        };
        let Some((icon, _)) = command::icon_location(&app.icon) else {
            return;
        };
        let Some(file) = icon.to_str().and_then(verified::launch_path) else {
            return;
        };
        let Some(dir) = file.parent() else {
            return;
        };
        let Ok(plan) = command::plan(app) else {
            return;
        };
        let Some(remover) = plan.file.to_str().and_then(verified::launch_path) else {
            return;
        };
        let other = KeyPath {
            view: if machine.view == X64 { X86 } else { X64 },
            ..machine.clone()
        };
        if !plan.args.is_empty()
            || !unique(app, self.guard, &app.source.key, dir)
            || !file
                .file_stem()
                .and_then(|s| s.to_str())
                .is_some_and(locations::usable)
            || !remover
                .parent()
                .is_some_and(|p| rules::reference_path(p) == rules::reference_path(dir))
            || rules::reference_path(&file) == rules::reference_path(&remover)
            || !self.launch_allowed(&file)
            || !self.launch_allowed(&remover)
            || !absent(&other)
        {
            return;
        }
        let user = KeyPath {
            user: true,
            view: X64,
            ..machine.clone()
        };
        let image = if paired(&values, dir) {
            let Some((info, image)) = files::product::identified(&file) else {
                return;
            };
            if !files::plain_or_missing(&remover)
                || !paired_product(app, dir, &file, &remover, &info)
                || !absent(&user) && !compatible_user_key(&user, dir)
            {
                return;
            }
            // HKCU may contain preferences and history. Do not promote the
            // parent key. Both path literals must agree with the HKLM leaf.
            if let Ok((stamp, personal)) = keys::pair::inspect(&user)
                && rules::reference_path(&personal) == rules::reference_path(dir)
                && self.key_risk(app, &user).is_ok_and(|s| s.is_none())
                && !self
                    .seen
                    .contains(&Target::Key(user.clone()).address().to_lowercase())
                && let Some(target) = Install::new(user, &file, app, Some(&image))
            {
                self.offer(app, Target::Install(Box::new(target)), stamp, items);
            }
            Some(image)
        } else if values.len() != 1
            || !values.get("install_dir").is_some_and(|v| literal(v, dir))
            || !absent(&user)
            || !missing_version(app, dir, &file, &remover)
            || dir
                .file_name()
                .and_then(|s| s.to_str())
                .is_none_or(|n| self.guard.shared_name(app, n))
            || file
                .file_stem()
                .and_then(|s| s.to_str())
                .is_none_or(|n| self.guard.shared_name(app, n))
        {
            return;
        } else {
            None
        };
        if let Some(target) = Install::new(machine, &file, app, image.as_ref()) {
            self.offer(app, Target::Install(Box::new(target)), stamp, items);
        }
    }
}

// The ordinary, name-only path must not be able to move a mixed key,
// a failed installer match or an ancestor of either one.
pub(super) fn special(reader: &Reader) -> io::Result<bool> {
    for field in ["Path64", "Install_Dir", "instDir", "LastInstallLocation"] {
        if reader.raw(field)?.is_some() {
            return Ok(true);
        }
    }
    Ok(false)
}

pub(super) fn requires_check(app: &Entry, k: &KeyPath) -> io::Result<bool> {
    let reader = Reader::open(k.user, k.view, &k.path)?;
    if special(&reader)? {
        return Ok(true);
    }
    // Removing both path values must never turn the leftover preferences
    // into a name-only parent action on a following scan.
    Ok(k.user
        && !app.source.user
        && app.source.view == X64
        && k.path
            .strip_prefix("Software\\")
            .is_some_and(|s| s.eq_ignore_ascii_case(&app.source.key))
        && app
            .location
            .as_deref()
            .and_then(Path::file_name)
            .is_some_and(|s| s.eq_ignore_ascii_case(&app.source.key))
        && reader.name(0, false)?.is_some())
}

pub(super) fn detail(
    app: &Entry,
    key: &KeyPath,
    reader: &Reader,
    items: &[Candidate],
) -> Option<&'static str> {
    if items.iter().any(|c|matches!(&c.target,Target::Install(x)
        if x.key.user==key.user && x.key.view==key.view && x.key.path.eq_ignore_ascii_case(&key.path))) {
        return Some("已单列可选的 Path 和 Path64。此键还有其他设置，不能整体隔离。");
    }
    if reader.raw("instDir").is_ok_and(|v| v.is_some())
        && !app.version.is_empty()
        && reader
            .strict_string("Version")
            .is_ok_and(|v| v != app.version)
    {
        return Some("安装路径对应的版本与卸载登记不一致，无法排除其他版本共用。");
    }
    if reader.raw("LastInstallLocation").is_ok_and(|v| v.is_some())
        && let Ok(state) = reader.child("InstallState")
    {
        if readonly::installer_state(app, key, reader, &state) {
            return Some(
                "安装目录、安装标识及两项卸载器摘要与原登记一致。此键还包含更新状态及用户相关数据，不能拆分隔离，保留整键。",
            );
        }
        return Some("安装路径与安装或更新状态保存在同一组键中，无法安全拆分。");
    }
    if reader.raw("Path64").is_ok_and(|v| v.is_some()) {
        return Some("两项路径、程序版本、发布者或独立全机设置未能相互印证，保留原值。");
    }
    if reader.raw("Install_Dir").is_ok_and(|v| v.is_some()) {
        return Some("未能核实版本目录、主程序、卸载器和安装路径属于同一项已失效的安装。");
    }
    if readonly::rad_layout(app, key, reader) {
        return Some(
            "全机键仅含 X、Y、W、H 四个窗口位置和尺寸字段，未记录安装路径或程序位置，保留布局设置。",
        );
    }
    None
}

pub(super) fn child_reason(key: &Reader) -> io::Result<&'static str> {
    // Inspect names only. History, tokens and per-user data stay opaque.
    for i in 0..32 {
        let Some(n) = key.name(i, false)? else {
            break;
        };
        match n.to_ascii_lowercase().as_str() {
            "nativemessaginghosts"
            | "extensions"
            | "plugins"
            | "capabilities"
            | "fileassociations"
            | "registeredapplications" => {
                return Ok("包含扩展、外部程序或文件关联的登记，不能随产品设置一并移走。");
            }
            "profiles" | "history" | "accounts" | "recent" | "recentfiles" | "mru" => {
                return Ok("含用户配置或使用记录，未发现可单独核实的安装路径。");
            }
            "apps" | "games" | "products" => {
                return Ok("含多个应用或产品的下级设置，无法确认由此软件独占。");
            }
            _ => {}
        }
    }
    Ok("含下级键，未找到能安全拆分的安装记录，保留其余配置。")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        catalog::fixture,
        cleanup::{Roots, Stamp, TestKey, files::product::Product, new_id, test_settings_key},
    };

    #[test]
    fn pair_requires_two_matching_literals_and_registered_file_metadata() {
        let mut app = fixture("Harbor Suite", "Harbor LLC", "2.7.1", None, false);
        app.source.view = X64;
        let dir = Path::new(r"E:\Apps\Harbor Suite");
        let file = dir.join("MailClient.exe");
        let remove = dir.join("uninstall.exe");
        app.location = Some(dir.into());
        let mut info = Product {
            company: app.publisher.clone(),
            version: app.version.clone(),
            original: "MailClient.exe".into(),
            ..Product::default()
        };
        assert!(paired_product(&app, dir, &file, &remove, &info));
        assert!(!paired_product(
            &app,
            dir,
            &file,
            &dir.join("setup.exe"),
            &info
        ));
        info.original = "NotMailClient.exe".into();
        assert!(!paired_product(&app, dir, &file, &remove, &info));
        info.original = "MailClient.exe".into();
        info.company = "Another company".into();
        assert!(!paired_product(&app, dir, &file, &remove, &info));
        let value = dir.display().to_string();
        let mut values = keys::Values::from([
            ("path".into(), value.clone()),
            ("path64".into(), value.clone()),
        ]);
        assert!(paired(&values, dir));
        values.insert("extra".into(), "profile".into());
        assert!(!paired(&values, dir));
        values.remove("extra");
        for raw in [
            r"E:\Apps\Other",
            r"%ProgramFiles%\Harbor Suite",
            r"E:\Apps\Harbor Suite;E:\Other",
            r"E:\Apps\.\Harbor Suite",
        ] {
            values.insert("path64".into(), raw.into());
            assert!(!paired(&values, dir));
        }
        values.remove("path64");
        assert!(!paired(&values, dir));
        let mut other = app.clone();
        other.source.view = X86;
        other.location = None;
        assert!(!unique(
            &app,
            &Guard::new([&app, &other].into_iter()),
            &app.name,
            dir
        ));
    }

    #[test]
    fn missing_version_requires_an_accessible_fixed_root_and_exact_version() {
        let name = format!(
            "FoxFixture{}",
            new_id().unwrap().trim_start_matches(crate::cleanup::PREFIX)
        );
        let cwd = std::env::current_dir().unwrap();
        let dir = cwd.ancestors().last().unwrap().join(format!("{name} 2.7"));
        let mut app = fixture(
            &format!("{name} 2.7.1"),
            "Company LLC",
            "2.7.1",
            None,
            false,
        );
        app.source.key = name.clone();
        app.source.view = X86;
        let file = dir.join("MainProduct.exe");
        let remove = dir.join("uninst.exe");
        assert!(missing_version(&app, &dir, &file, &remove));
        assert!(!missing_version(&app, &dir, &file, &dir.join("setup.exe")));
        assert!(!missing_version(
            &app,
            &cwd.join(format!("{name} 2.7")),
            &file,
            &remove
        ));
        assert!(!missing_version(&app, &cwd, &file, &remove));
        app.version = "2.8.1".into();
        app.name = format!("{name} 2.8.1");
        assert!(!missing_version(&app, &dir, &file, &remove));
        app.version = "2.7.1".into();
        app.name = format!("{name} 2.7.1");
        app.source.view = X64;
        assert!(!missing_version(&app, &dir, &file, &remove));
    }

    #[test]
    fn ambiguous_installer_never_falls_back_to_an_ordinary_parent() {
        let (base, _root) = test_settings_key();
        let key = KeyPath {
            path: base.clone(),
            user: true,
            view: X64,
            registration: false,
        };
        let name = base.strip_prefix("Software\\").unwrap();
        let mut app = fixture(name, "Harbor LLC", "2.0", None, false);
        app.source.view = X64;
        app.location = Some(Path::new(r"E:\Apps").join(name));
        let apps = [&app];
        let guard = Guard::new(apps.into_iter());
        let child = format!(r"{base}\Preferences");
        let _data = TestKey::create(child.clone(), &[("History", "keep me".into())]);
        assert!(requires_check(&app, &key).unwrap());
        let row = Candidate {
            entry: app.clone(),
            target: Target::Key(key.clone()),
            stamp: keys::inspect(&key).unwrap(),
        };
        let mut rows = vec![row.clone()];
        let mut probe = Probe::new(&apps, &guard, true);
        probe.protect(&mut rows, false, &Roots::default());
        assert!(rows.is_empty());
        let _nested = TestKey::create(
            format!(r"{child}\Install"),
            &[("Path64", r"E:\Other".into())],
        );
        assert!(probe.key_risk(&app, &key).unwrap().is_some());
        let mut rows = vec![row];
        probe.protect(&mut rows, false, &Roots::default());
        assert!(rows.is_empty());
        assert!(probe.report.findings.iter().any(|f| f.protected));
    }

    #[test]
    fn timeout_revokes_new_alias_and_path_permissions() {
        let app = fixture("Harbor Suite", "Harbor LLC", "1.2", None, true);
        let apps = [&app];
        let guard = Guard::new(apps.into_iter());
        let mut probe = Probe::new(&apps, &guard, true);
        let key = KeyPath {
            path: r"Software\Harbor Suite".into(),
            user: true,
            view: X64,
            registration: false,
        };
        let stamp = Stamp {
            identity: "a".repeat(40),
            revision: 2,
        };
        let s = Install::new(
            key.clone(),
            Path::new(r"E:\Apps\Harbor Suite\Main.exe"),
            &app,
            Some(&stamp),
        )
        .unwrap();
        let mut items = vec![];
        probe.offer(
            &app,
            Target::Install(Box::new(s)),
            stamp.clone(),
            &mut items,
        );
        let alias = KeyPath {
            path: format!(r"{}\Main.exe", rules::APP_PATHS),
            ..key
        };
        probe.offer(&app, Target::VerifiedKey(alias), stamp, &mut items);
        assert_eq!(items.len(), 2);
        probe.report.truncated = true;
        probe.retract_incomplete(&mut items);
        assert!(items.is_empty());
        assert_eq!(probe.report.findings.len(), 2);
        assert!(probe.report.findings.iter().all(|f| f.protected));
    }
}
