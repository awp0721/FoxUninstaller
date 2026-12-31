//! All mutations are restricted to temporary GUID-named fixtures.
use super::*;
use crate::cleanup::lookup::shortcut::tests::link;

fn review(tmp: &Temp, app: &Entry, before: &[Entry]) -> Vec<Candidate> {
    discover(std::slice::from_ref(app), Mode::After, &tmp.roots, before).items
}

fn root(tmp: &mut Temp, menu: bool) -> PathBuf {
    let dir = tmp.root.join(if menu {
        "FixturePrograms"
    } else {
        "FixtureDesktop"
    });
    fs::create_dir(&dir).unwrap();
    tmp.roots.shortcuts.push(rules::ShortcutRoot {
        dir: dir.clone(),
        user: true,
        menu,
    });
    dir
}

#[test]
fn named_remover_never_authorizes_a_sibling_or_an_argument() {
    let mut tmp = Temp::new();
    let mut app = tmp.app();
    let bin = tmp.root.join(format!("Localized{}", tmp.name));
    fs::create_dir(&bin).unwrap();
    let main = bin.join(format!("{}.exe", tmp.name));
    let remove = bin.join(format!("卸载{}.exe", tmp.name));
    app.icon = main.display().to_string();
    app.command = format!(r#""{}""#, remove.display());
    app.location = None;
    fs::write(&main, b"fixture").unwrap();
    fs::write(&remove, b"remove fixture").unwrap();
    let desktop = root(&mut tmp, false);
    let menu = root(&mut tmp, true).join(&tmp.name);
    fs::create_dir(&menu).unwrap();
    let link_name = format!("{}.lnk", tmp.name);
    let path = desktop.join(&link_name);
    let customized = menu.join(&link_name);
    let bytes = link(&app.icon, "", true);
    let mut args = bytes.clone();
    args[20] |= windows_sys::Win32::UI::Shell::SLDF_HAS_ARGS as u8;
    fs::write(&path, &bytes).unwrap();
    fs::write(&customized, &args).unwrap();
    let list = review(&tmp, &app, &[]);
    assert_eq!(list.len(), 1);
    let item = &list[0];
    assert_eq!(item.target, Target::Shortcut(path.clone()));
    let mut other = fixture("Unrelated", "", "", None, true);
    other.location = Some(bin.join("plugin"));
    assert!(review(&tmp, &app, &[other]).is_empty());
    let mut bad = app.clone();
    bad.command.push_str(" --profile Other");
    assert!(review(&tmp, &bad, &[]).is_empty());
    let mut bad = app.clone();
    bad.source.key.push_str("Alternative");
    assert!(review(&tmp, &bad, &[]).is_empty());
    let alias = tmp.root.join("hard.exe");
    fs::hard_link(&main, &alias).unwrap();
    let vault = tmp.vault();
    assert!(Record::isolate(item, &vault, &tmp.roots).is_err());
    fs::remove_file(alias).unwrap();
    assert!(vault.list(&tmp.roots).unwrap().0.is_empty());
    let record = Record::isolate(item, &vault, &tmp.roots).unwrap();
    assert!(!path.exists());
    assert_eq!(fs::read(&customized).unwrap(), args);
    record.finish(&vault, &tmp.roots, false).unwrap();
    assert_eq!(fs::read(&path).unwrap(), bytes);
    let again = review(&tmp, &app, &[]).pop().unwrap();
    Record::isolate(&again, &vault, &tmp.roots)
        .unwrap()
        .finish(&vault, &tmp.roots, true)
        .unwrap();
    assert_eq!(fs::read(&main).unwrap(), b"fixture");
    assert_eq!(fs::read(&remove).unwrap(), b"remove fixture");
    assert_eq!(fs::read(&customized).unwrap(), args);
}

#[test]
fn menu_must_match_the_registered_installation_and_stay_outside_startup() {
    let mut tmp = Temp::new();
    let mut app = tmp.app();
    let folder = format!("{} Desktop Edition", tmp.name);
    let bin = tmp.root.join(&folder);
    app.icon = bin.join(format!("{}.exe", tmp.name)).display().to_string();
    app.command = format!(r#""{}""#, bin.join("uninstall.exe").display());
    app.location = Some(bin);
    let menu = root(&mut tmp, true);
    let own = menu.join(&folder);
    for dir in [&own, &menu.join(format!("{} Personal", tmp.name))] {
        fs::create_dir(dir).unwrap();
        fs::write(
            dir.join(format!("{}.lnk", tmp.name)),
            link(&app.icon, "", true),
        )
        .unwrap();
    }
    let list = review(&tmp, &app, &[]);
    assert_eq!(list.len(), 1);
    assert_eq!(
        list[0].target,
        Target::Shortcut(own.join(format!("{}.lnk", tmp.name)))
    );
    tmp.roots.startup.push(rules::reference_path(&own));
    assert!(review(&tmp, &app, &[]).is_empty());
    assert!(Record::isolate(&list[0], &tmp.vault(), &tmp.roots).is_err());
    assert!(own.is_dir());
}

#[test]
fn read_version_from_a_local_file_and_reject_a_hard_link_or_invalid_file() {
    let tmp = Temp::new();
    let file = tmp.root.join("Sample.exe");
    fs::copy(std::env::current_exe().unwrap(), &file).unwrap();
    let product = files::product::read(&file).unwrap();
    assert_eq!(product.version, env!("CARGO_PKG_VERSION"));
    assert_eq!(product.original, "FoxUninstaller.exe");
    assert_eq!(product.name, "Fox Uninstaller");
    fs::hard_link(&file, tmp.root.join("second.exe")).unwrap();
    assert!(files::product::read(&file).is_none());
    let bad = tmp.root.join("invalid.exe");
    fs::write(&bad, b"fixture").unwrap();
    assert!(files::product::read(&bad).is_none());
}
