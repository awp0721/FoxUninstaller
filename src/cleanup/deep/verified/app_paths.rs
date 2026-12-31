//! An App Paths alias has one physical address per hive, independent of
//! the bitness of its uninstaller. Keep HKCU and HKLM strictly separate.
use super::*;
use crate::cleanup::files::product::Product;

fn key_for(user: bool, name: &str) -> KeyPath {
    KeyPath {
        user,
        view: X64,
        registration: false,
        path: format!(r"{}\{name}", rules::APP_PATHS),
    }
}

pub(in crate::cleanup) fn unshadowed(user: bool, name: &str) -> bool {
    Reader::open(!user, X64, &key_for(!user, name).path)
        .is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound)
}

// Guard's general name list deliberately omits reserved directory names.
// A command alias must also be unique against those executable names.
fn shared_alias(app: &Entry, guard: &Guard, file: &Path) -> bool {
    file.file_stem()
        .and_then(|s| s.to_str())
        .is_none_or(|s| guard.shared_name(app, s))
        || guard
            .entries
            .iter()
            .any(|other| other.source != app.source && claims_alias(other, file))
}

fn claims_alias(other: &Entry, file: &Path) -> bool {
    let same = |p: &Path| {
        p.file_name()
            .zip(file.file_name())
            .is_some_and(|(a, b)| a.eq_ignore_ascii_case(b))
    };
    command::icon_location(&other.icon).is_some_and(|(p, _)| same(&p))
        || command::split_command(other.command.trim()).is_some_and(|(p, _)| same(Path::new(p)))
}

// A replacement may not have registered App Paths yet. Also reject a
// different owner of the directory or startup name when restoring a backup.
fn owner_matches(
    guard: &Guard,
    user: bool,
    product: &str,
    file: &Path,
    require_owner: bool,
) -> bool {
    let Some(dir) = file.parent() else {
        return false;
    };
    let base = rules::reference_path(dir);
    let mut found = false;
    for &other in &guard.entries {
        if !claims_alias(other, file) {
            continue;
        }
        if found
            || other.name != product
            || other.source.user != user
            || other.component
            || require_owner && !direct_install(other, file)
            || !command::icon_location(&other.icon)
                .is_some_and(|(p, _)| rules::reference_path(&p) == rules::reference_path(file))
            || guard.conflict(other, &base)
        {
            return false;
        }
        found = true;
    }
    found || !require_owner && !guard.claimed(&base)
}

pub(in crate::cleanup) fn pin_alias(
    key: &KeyPath,
    values: &keys::Values,
    expected: Option<&str>,
) -> Option<files::product::PinnedImage> {
    let file = launch_path(values.get("")?)?;
    if !rules::app_path(key)
        || !fields(&file, values)
        || !file
            .file_name()?
            .eq_ignore_ascii_case(key.path.rsplit('\\').next()?)
    {
        return None;
    }
    let pin = files::product::pin_image(&file)?;
    expected.is_none_or(|id| pin.id == id).then_some(pin)
}

pub(in crate::cleanup) fn restore_alias(
    key: &KeyPath,
    product: &str,
    values: &keys::Values,
    require_owner: bool,
) -> bool {
    let Some(file) = values.get("").and_then(|s| launch_path(s)) else {
        return false;
    };
    let current = crate::registry::enumerate();
    let guard = Guard::new(current.items.iter().map(|i| &i.data));
    current.skipped == 0 && owner_matches(&guard, key.user, product, &file, require_owner)
}

// A single absolute path, optionally quoted as one unit. Never reduce a
// search list, a command, a path with dot components or an expansion.
fn exact(raw: &str, expected: &Path, directory: bool) -> bool {
    let text = raw
        .strip_prefix('"')
        .and_then(|v| v.strip_suffix('"'))
        .unwrap_or(raw);
    let text = if directory {
        text.strip_suffix('\\').unwrap_or(text)
    } else {
        text
    };
    !text.contains([';', '%', '$', '/', '"'])
        && expected.as_os_str().eq_ignore_ascii_case(text)
        && same_path(raw, expected)
}

pub(super) fn fields(file: &Path, values: &keys::Values) -> bool {
    values.get("").is_some_and(|s| exact(s, file, false))
        && values.iter().all(|(k, v)| {
            k.is_empty() || k == "path" && file.parent().is_some_and(|d| exact(v, d, true))
        })
}

pub(in crate::cleanup::deep) fn path_reason(
    app: &Entry,
    guard: &Guard,
    key: &Reader,
    file: &Path,
) -> &'static str {
    if shared_alias(app, guard, file) {
        "另有软件登记了同名程序或产品，不能独占这一启动名称。"
    } else if key.name(0, false).ok() != Some(None) {
        "含下级登记或无法完整读取，不能隔离整个应用路径键。"
    } else if !key
        .text("Path")
        .is_ok_and(|s| s.is_none_or(|v| file.parent().is_some_and(|d| exact(&v, d, true))))
    {
        "Path 不是主程序所在的单一目录，保留原有搜索路径。"
    } else if file
        .parent()
        .and_then(Path::file_name)
        .and_then(|n| n.to_str())
        .is_none_or(|s| !locations::usable(s) || guard.shared_name(app, s))
    {
        "程序所在目录名称通用或与其他软件重名，缺少独占目录证据。"
    } else {
        "主程序、卸载器和产品目录无法相互印证，或键内含其他字段。"
    }
}

fn installer_identity(app: &Entry, group: &str, stem: &str, info: &Product) -> bool {
    let Some(vendor) = app.publisher.split_whitespace().next() else {
        return false;
    };
    vendor.len() >= 3
        && locations::usable(group)
        && group.contains(' ')
        && stem.len() >= 4
        && stem.bytes().all(|c| c.is_ascii_alphanumeric())
        && (locations::usable(stem) || stem.eq_ignore_ascii_case("code"))
        && !stem.to_ascii_lowercase().starts_with("unins")
        && !matches!(
            stem.to_ascii_lowercase().as_str(),
            "update" | "start" | "run" | "host" | "install" | "bootstrap" | "manager"
        )
        && group
            .split_whitespace()
            .next_back()
            .is_some_and(|w| w.eq_ignore_ascii_case(stem))
        && app
            .name
            .eq_ignore_ascii_case(&format!("{vendor} {group} (User)"))
        && !app.version.is_empty()
        && info.version == app.version
        && info.company.eq_ignore_ascii_case(&app.publisher)
        && info.name.eq_ignore_ascii_case(group)
        && info.description.eq_ignore_ascii_case(group)
}

// Keep this proof private to App Paths and exact, argument-free user links.
// In particular it never adds an alias to folder, preference or Run scans.
fn installer(app: &Entry, guard: &Guard, file: &Path) -> Option<Program> {
    let source = app.source.key.to_ascii_lowercase();
    let dir = file.parent()?;
    let base = rules::reference_path(dir);
    let plan = command::plan(app).ok()?;
    let remover = launch_path(plan.file.to_str()?)?;
    if !app.source.user
        || !rules::supports_force(app)
        || !command::valid_id(source.strip_suffix("_is1")?)
        || !app.name.to_ascii_lowercase().ends_with(" (user)")
        || rules::reference_path(file) == rules::reference_path(&remover)
        || !plan.args.is_empty()
        || !remover.file_name()?.eq_ignore_ascii_case("unins000.exe")
        || rules::reference_path(remover.parent()?) != base
        || !shared::specific_folder(&base, locations::usable)
        || rules::reference_path(app.location.as_deref()?) != base
        || guard.conflict(app, &base)
        || guard.shared_name(app, dir.file_name()?.to_str()?)
        || guard.shared_name(app, &app.name)
        || !files::plain_or_missing(&remover)
    {
        return None;
    }
    let path = format!(r"{}\{}", crate::registry::ROOT, app.source.key);
    let r = Reader::open(true, app.source.view, &path).ok()?;
    let group = r.strict_string("Inno Setup: Icon Group").ok()?;
    let install = r.strict_string("Inno Setup: App Path").ok()?;
    if !exact(&install, dir, true)
        || guard.shared_name(app, &group)
        || !installer_identity(
            app,
            &group,
            file.file_stem()?.to_str()?,
            &files::product::read(file)?,
        )
    {
        return None;
    }
    Some(Program {
        file: file.to_owned(),
        install: dir.to_owned(),
        aliases: vec![group],
    })
}

// A shell alias is visible outside the product. Require an explicit home
// and a standalone uninstaller, even when folder and program names agree.
fn direct_install(app: &Entry, file: &Path) -> bool {
    let Some(dir) = file.parent() else {
        return false;
    };
    app.location
        .as_deref()
        .and_then(Path::to_str)
        .is_some_and(|s| exact(s, dir, true))
        && command::plan(app).is_ok_and(|p| {
            p.args.is_empty()
                && p.file
                    .parent()
                    .is_some_and(|home| home.as_os_str().eq_ignore_ascii_case(dir.as_os_str()))
                && !p.file.as_os_str().eq_ignore_ascii_case(file.as_os_str())
        })
}

fn check(app: &Entry, guard: &Guard, file: &Path) -> Option<(KeyPath, Stamp, keys::Values)> {
    let name = file.file_name()?.to_str()?;
    let key = key_for(app.source.user, name);
    let (stamp, values) = keys::inspect_leaf(&key).ok()?;
    if !rules::supports_force(app)
        || !fields(file, &values)
        || !direct_install(app, file)
        || !unshadowed(key.user, name)
        || !single_source(app)
        || shared_alias(app, guard, file)
        || !files::plain_or_missing(file)
    {
        return None;
    }
    Some((key, stamp, values))
}

pub(in crate::cleanup::deep) fn installer_link(
    app: &Entry,
    guard: &Guard,
    roots: &Roots,
    path: &Path,
    direct: &Path,
) -> bool {
    (|| {
        if !app.source.user || !app.name.to_ascii_lowercase().ends_with(" (user)") {
            return None;
        }
        let (icon, _) = command::icon_location(&app.icon)?;
        let file = launch_path(icon.to_str()?)?;
        if rules::reference_path(&file) != rules::reference_path(direct) {
            return None;
        }
        let (_, _, values) = check(app, guard, &file)?;
        if values.len() != 1 {
            return None;
        }
        let program = installer(app, guard, &file)?;
        let group = program.aliases.first()?;
        let parent = path.parent()?;
        (path.file_stem()?.eq_ignore_ascii_case(group)
            && roots
                .shortcuts
                .iter()
                .any(|r| r.user && (parent == r.dir || r.menu && parent == r.dir.join(group))))
        .then_some(())
    })()
    .is_some()
}

pub(in crate::cleanup::deep) fn candidate(app: &Entry, guard: &Guard) -> Option<Candidate> {
    let (icon, _) = command::icon_location(&app.icon)?;
    let file = launch_path(icon.to_str()?)?;
    let (key, stamp, values) = check(app, guard, &file)?;
    let program = Program::corroborated(app, guard).or_else(|| {
        (values.len() == 1)
            .then(|| installer(app, guard, &file))
            .flatten()
    })?;
    if !program.owns(app, &key, &values) {
        return None;
    }
    Some(Candidate {
        entry: app.clone(),
        target: Target::VerifiedKey(key),
        stamp,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        catalog::fixture,
        cleanup::{KeepList, KeepPath},
    };

    #[test]
    fn one_shared_app_path_per_hive_without_merging_ordinary_views() {
        let mut app = fixture("Harbor Mail", "Harbor LLC", "1.2.3", None, false);
        app.source.view = X86;
        let key = key_for(false, "HarborMail.exe");
        let old = KeyPath {
            view: X86,
            ..key.clone()
        };
        let user = key_for(true, "HarborMail.exe");
        let regular = KeyPath {
            path: r"Software\Harbor Mail".into(),
            ..old.clone()
        };
        assert_eq!(key.view, X64);
        assert_eq!(old.physical_view(), X64);
        assert_eq!(regular.physical_view(), X86);
        let mut keep = KeepList::default();
        keep.add(KeepPath::from_target(&Target::VerifiedKey(old.clone())).unwrap());
        assert!(keep.blocks(&Target::VerifiedKey(key.clone())));
        assert!(!keep.blocks(&Target::VerifiedKey(user.clone())));
        let p = Program {
            file: r"C:\Apps\Harbor Mail\HarborMail.exe".into(),
            install: r"C:\Apps\Harbor Mail".into(),
            aliases: vec![app.name.clone()],
        };
        let values = keys::Values::from([("".into(), p.file.display().to_string())]);
        assert!(p.owns(&app, &key, &values));
        assert!(!p.owns(&app, &old, &values));
        assert!(!p.owns(&app, &user, &values));
        app.source.user = true;
        assert!(!p.owns(&app, &key, &values));
    }

    #[test]
    fn alias_restore_checks_the_new_occupant_before_renaming() {
        let mut original = fixture("Harbor Mail", "Harbor LLC", "1.2", None, true);
        let file = Path::new(r"E:\Apps\Harbor Mail\HarborMail.exe");
        original.icon = file.display().to_string();
        original.location = file.parent().map(Path::to_owned);
        original.command = r#""E:\Apps\Harbor Mail\uninstall.exe""#.into();
        // An old receipt has no image identifier. A live executable with no
        // registered owner may be a portable replacement at the same path.
        assert!(!owner_matches(
            &Guard::default(),
            true,
            &original.name,
            file,
            true
        ));
        assert!(owner_matches(
            &Guard::default(),
            true,
            &original.name,
            file,
            false
        ));
        let ok = |entries: &[&Entry]| {
            owner_matches(
                &Guard::new(entries.iter().copied()),
                true,
                &original.name,
                file,
                true,
            )
        };
        assert!(ok(&[&original]));
        let mut other = fixture("Another", "Other", "3", None, false);
        other.icon = r"D:\Other\HarborMail.exe".into();
        assert!(!ok(&[&other]));
        assert!(!ok(&[&original, &other]));
        other.icon.clear();
        other.command = "HarborMail.exe /remove".into();
        assert!(!ok(&[&other]));
        assert!(shared_alias(
            &original,
            &Guard::new([&other].into_iter()),
            file
        ));
        other.command.clear();
        other.location = original.location.clone();
        assert!(!ok(&[&other]));
        assert!(!ok(&[&original, &other]));
        other.location = Some(r"E:\Other".into());
        assert!(ok(&[&original, &other]));
    }

    #[test]
    fn alias_requires_an_explicit_home_and_a_dedicated_uninstaller() {
        let mut app = fixture("Harbor Mail", "Harbor LLC", "1.0", None, true);
        let file = Path::new(r"E:\Apps\Harbor Mail\HarborMail.exe");
        app.command = r#""E:\Apps\Harbor Mail\uninstall.exe""#.into();
        assert!(!direct_install(&app, file));
        app.location = file.parent().map(Path::to_owned);
        assert!(direct_install(&app, file));
        for command in [
            r#""E:\Apps\Harbor Mail\uninstall.exe" /product:another"#,
            r#""E:\Apps\Harbor Mail\HarborMail.exe""#,
            r#""E:\Apps\Shared\uninstall.exe""#,
        ] {
            app.command = command.into();
            assert!(!direct_install(&app, file), "{command}");
        }
    }

    #[test]
    fn paths_must_be_single_literals_and_match_the_executable() {
        let file = Path::new(r"C:\Apps\Harbor Mail\HarborMail.exe");
        let mut v = keys::Values::from([("".into(), file.display().to_string())]);
        v.insert("path".into(), "C:\\Apps\\Harbor Mail\\".into());
        assert!(fields(file, &v));
        for invalid in [
            r"C:\Apps\Harbor Mail;",
            r"C:\Apps\Harbor Mail;D:\Else",
            r"C:\Apps\.\Harbor Mail",
            r" C:\Apps\Harbor Mail",
            r"C:\Apps\Harbor Mail\HarborMail.exe",
            r"%APPDATA%\Harbor Mail",
            r"C:/Apps/Harbor Mail",
        ] {
            v.insert("path".into(), invalid.into());
            assert!(!fields(file, &v), "{invalid}");
        }
        v.remove("path");
        for invalid in [
            r"C:\Apps\Harbor Mail\HarborMail.exe --flag",
            r"C:\Apps\Harbor Mail\.\HarborMail.exe",
            r"C:\Apps\Harbor Mail\HarborMail.exe\",
            r"\\host\Apps\Harbor Mail\HarborMail.exe",
        ] {
            v.insert("".into(), invalid.into());
            assert!(!fields(file, &v));
        }
    }

    #[test]
    fn user_installer_needs_complete_file_identity_and_no_other_alias_owner() {
        let app = fixture(
            "Harbor Studio Code (User)",
            "Harbor LLC",
            "1.2.3",
            None,
            true,
        );
        let mut info = Product {
            company: app.publisher.clone(),
            name: "Studio Code".into(),
            description: "Studio Code".into(),
            version: app.version.clone(),
            ..Product::default()
        };
        assert!(installer_identity(&app, "Studio Code", "Code", &info));
        assert!(rules::app_path(&key_for(true, "Code.exe")));
        assert!(!rules::app_path(&key_for(false, "Code.exe")));
        assert!(!rules::segment("Code"));
        assert!(!installer_identity(&app, "Studio Code", "Other", &info));
        for stem in [
            "Launcher",
            "Helper",
            "Host",
            "Update",
            "unins000",
            "Setup",
            "Manager",
            "Application",
        ] {
            let label = format!("Studio {stem}");
            let mut generic = app.clone();
            generic.name = format!("Harbor {label} (User)");
            let product = Product {
                name: label.clone(),
                description: label.clone(),
                company: app.publisher.clone(),
                version: app.version.clone(),
                ..Product::default()
            };
            assert!(
                !installer_identity(&generic, &label, stem, &product),
                "{stem}"
            );
        }
        let file = Path::new(r"C:\Apps\Harbor Studio Code\Code.exe");
        assert!(!shared_alias(&app, &Guard::default(), file));
        let mut other = fixture("Another App", "Other", "", None, false);
        other.icon = r"D:\Other\CODE.exe".into();
        assert!(shared_alias(
            &app,
            &Guard::new([&app, &other].into_iter()),
            file
        ));
        info.version = "1.2.4".into();
        assert!(!installer_identity(&app, "Studio Code", "Code", &info));
        info.version = app.version.clone();
        info.company = "Harbor AB".into();
        assert!(!installer_identity(&app, "Studio Code", "Code", &info));
        info.company = app.publisher.clone();
        info.description = "Something else".into();
        assert!(!installer_identity(&app, "Studio Code", "Code", &info));
    }
}
