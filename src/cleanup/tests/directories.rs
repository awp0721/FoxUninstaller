//! No real shell folders or application data are modified by these tests.
use super::*;
use crate::cleanup::lookup::shortcut::tests::link;

fn scan(tmp: &Temp, e: &Entry) -> Scan {
    discover(std::slice::from_ref(e), Mode::After, &tmp.roots, &[])
}

#[test]
fn exclusive_menu_checks_every_link_and_keeps_the_individual_choices() {
    let mut tmp = Temp::new();
    let app = tmp.localized();
    let menu = tmp.root.join("FixtureMenu");
    tmp.roots.folders.push((menu.clone(), true));
    tmp.roots.shortcuts.push(rules::ShortcutRoot {
        dir: menu.clone(),
        user: true,
        menu: true,
    });
    let folder = menu.join(&tmp.name);
    fs::create_dir_all(&folder).unwrap();
    let main = folder.join(format!("{}.lnk", tmp.name));
    let removal = folder.join(format!("卸载 {}.lnk", app.name));
    let bytes = link(&app.icon, "", true);
    fs::write(&main, &bytes).unwrap();
    fs::write(
        &removal,
        link(
            tmp.folder().join("unins000.exe").to_str().unwrap(),
            "",
            true,
        ),
    )
    .unwrap();
    let current = scan(&tmp, &app);
    assert_eq!(current.items.len(), 3, "{:?}", current.deep);
    let parent = current.items.iter().find(|x| x.menu_folder()).unwrap();
    assert_eq!(
        parent.target,
        Target::VerifiedFolder(folder.clone(), Contents::Menu)
    );
    let child = current
        .items
        .iter()
        .find(|c| matches!(c.target, Target::Shortcut(_)))
        .unwrap();
    assert!(parent.includes_link(child));
    let mut keep = KeepList::default();
    keep.add(child.keep_path().unwrap());
    assert!(parent.kept(&keep));
    let mut grouped = current.items.clone();
    group_menus(&mut grouped);
    assert_eq!(grouped, std::slice::from_ref(parent));
    let other = folder.join("Another.lnk");
    fs::write(&other, link(r"E:\Neighbor\Other.exe", "", true)).unwrap();
    let changed = scan(&tmp, &app);
    assert_eq!(changed.items.len(), 2);
    assert!(!changed.items.iter().any(Candidate::menu_folder));
    let vault = tmp.vault();
    assert!(Record::isolate(parent, &vault, &tmp.roots).is_err());
    fs::remove_file(&other).unwrap();
    let mut custom = bytes.clone();
    custom[20] |= windows_sys::Win32::UI::Shell::SLDF_HAS_ARGS as u8;
    fs::write(&main, custom).unwrap();
    assert!(Record::isolate(parent, &vault, &tmp.roots).is_err());
    fs::write(&main, &bytes).unwrap();
    let hard = tmp.root.join("other.lnk");
    fs::hard_link(&main, &hard).unwrap();
    assert!(!scan(&tmp, &app).items.iter().any(Candidate::menu_folder));
    fs::remove_file(&hard).unwrap();
    tmp.roots.startup.push(rules::reference_path(&folder));
    assert!(scan(&tmp, &app).items.is_empty());
    tmp.roots.startup.clear();
    let selected = scan(&tmp, &app).items;
    let report = isolate_in(
        selected,
        Mode::After,
        std::slice::from_ref(&app),
        &tmp.roots,
        &vault,
        &KeepList::default(),
        &[],
    )
    .unwrap();
    assert_eq!(
        (report.successes, report.rows.len()),
        (1, 1),
        "{:?}",
        report.rows
    );
    assert!(!folder.exists());
    let (records, bad) = vault.list(&tmp.roots).unwrap();
    assert_eq!((records.len(), bad), (1, 0));
    let record = &records[0];
    let backup = folder.with_file_name(record.id());
    let foreign = backup.join("foreign.txt");
    fs::write(&foreign, b"keep").unwrap();
    for purge in [false, true] {
        assert!(record.finish(&vault, &tmp.roots, purge).is_err());
    }
    assert_eq!(fs::read(&foreign).unwrap(), b"keep");
    fs::remove_file(foreign).unwrap();
    fs::create_dir(&folder).unwrap();
    assert!(record.finish(&vault, &tmp.roots, false).is_err());
    fs::remove_dir(&folder).unwrap();
    record.finish(&vault, &tmp.roots, false).unwrap();
    assert_eq!(fs::read(&main).unwrap(), bytes);
    assert!(removal.is_file());
}

#[test]
fn empty_product_requires_the_same_publisher_and_an_empty_mirror_through_purge() {
    let mut tmp = Temp::new();
    let mut app = tmp.app();
    app.source.user = false;
    app.publisher = format!("Vendor{}", tmp.name);
    app.name = tmp.name.replacen("FoxFixture", "Fox Fixture", 1);
    let programs = tmp.roots.folders[0].0.clone();
    tmp.roots.folders[0].1 = false;
    let data = tmp.root.join("FixtureProgramData");
    tmp.roots.folders.push((data.clone(), false));
    tmp.roots.program_data = Some(data.clone());
    tmp.roots.program_files.push(programs.clone());
    let product = PathBuf::from(&app.publisher).join(&tmp.name);
    let dir = data.join(&product);
    fs::create_dir_all(&dir).unwrap();
    let install = programs.join(&product);
    app.location = Some(PathBuf::from(format!(r"{}\", install.display())));
    app.icon = install
        .join(format!("{}.exe", tmp.name))
        .display()
        .to_string();
    app.command = format!(r#""{}""#, install.join("uninstall.exe").display());
    let current = scan(&tmp, &app);
    let c = current
        .items
        .iter()
        .find(|x| x.target == Target::VerifiedFolder(dir.clone(), Contents::Empty))
        .unwrap();
    let vault = tmp.vault();
    let mut wrong = app.clone();
    wrong.publisher.push_str("Plus");
    assert!(
        !scan(&tmp, &wrong)
            .items
            .iter()
            .any(|item| item.target == c.target)
    );
    let mut other = fixture("Another", "", "", None, false);
    other.location = Some(dir.join("Other"));
    let shared = discover(
        std::slice::from_ref(&app),
        Mode::After,
        &tmp.roots,
        &[other],
    );
    assert!(!shared.items.contains(c));
    let data_file = dir.join("data.ini");
    fs::write(&data_file, b"personal").unwrap();
    assert!(Record::isolate(c, &vault, &tmp.roots).is_err());
    assert_eq!(fs::read(&data_file).unwrap(), b"personal");
    fs::remove_file(data_file).unwrap();
    let current = scan(&tmp, &app);
    let fresh = current.items.iter().find(|x| x.target == c.target).unwrap();
    let r = Record::isolate(fresh, &vault, &tmp.roots).unwrap();
    assert_eq!(vault.list(&tmp.roots).unwrap().0, std::slice::from_ref(&r));
    let extra = dir.with_file_name(r.id()).join("unexpected.log");
    fs::write(&extra, b"keep").unwrap();
    for purge in [false, true] {
        assert!(r.finish(&vault, &tmp.roots, purge).is_err());
    }
    assert_eq!(fs::read(&extra).unwrap(), b"keep");
    fs::remove_file(extra).unwrap();
    r.finish(&vault, &tmp.roots, true).unwrap();
    assert!(!dir.with_file_name(r.id()).exists());
    assert!(dir.parent().unwrap().exists());
}

#[test]
fn registered_child_leaves_profile_and_unrelated_files_in_place() {
    let mut tmp = Temp::new();
    let app = tmp.localized();
    let root = tmp.root.join("FixtureRoaming");
    tmp.roots.user_data.push(root.clone());
    tmp.roots.folders.push((root.clone(), true));
    let parent = root.join(&tmp.name);
    let dir = parent.join("Logs");
    fs::create_dir_all(&dir).unwrap();
    let data = parent.join("settings.ini");
    let log = dir.join(format!("{}.log", tmp.name));
    fs::write(&data, b"private").unwrap();
    fs::write(&log, b"fixture").unwrap();
    assert!(scan(&tmp, &app).items.is_empty());
    let key = format!(r"Software\{}", tmp.name);
    let fields = [
        ("ExePath", app.icon.clone()),
        ("LogDir", dir.display().to_string()),
    ];
    let evidence = TestKey::create(key.clone(), &fields);
    let items = scan(&tmp, &app).items;
    let c = items
        .iter()
        .find(|c| c.target == Target::VerifiedFolder(dir.clone(), Contents::Child))
        .unwrap();
    assert!(
        !items
            .iter()
            .any(|it| it.target == Target::Folder(parent.clone()))
    );
    let mut keep = KeepList::default();
    keep.add(c.keep_path().unwrap());
    assert!(c.kept(&keep));
    let vault = tmp.vault();
    drop(evidence);
    assert!(Record::isolate(c, &vault, &tmp.roots).is_err());
    let _evidence = TestKey::create(key, &fields);
    let extra = dir.join("another.log");
    fs::write(&extra, b"keep").unwrap();
    assert!(Record::isolate(c, &vault, &tmp.roots).is_err());
    fs::remove_file(extra).unwrap();
    let items = scan(&tmp, &app).items;
    let fresh = items.iter().find(|x| x.target == c.target).unwrap();
    let r = Record::isolate(fresh, &vault, &tmp.roots).unwrap();
    assert_eq!(fs::read(&data).unwrap(), b"private");
    assert!(!dir.exists());
    r.finish(&vault, &tmp.roots, false).unwrap();
    assert_eq!(fs::read(log).unwrap(), b"fixture");
}

#[test]
fn link_layout_binds_the_registered_directory_and_never_runs_the_updater() {
    let mut tmp = Temp::new();
    let mut app = tmp.app();
    let dir = tmp.folder();
    let menu = tmp.root.join("FixtureDesktop");
    fs::create_dir(&menu).unwrap();
    tmp.roots.shortcuts.push(rules::ShortcutRoot {
        dir: menu.clone(),
        user: true,
        menu: false,
    });
    let path = menu.join(format!("{}.lnk", tmp.name));
    let exe = dir.join(format!("{}.exe", tmp.name));
    fs::write(&path, link(exe.to_str().unwrap(), "", true)).unwrap();
    app.icon = dir.join("product.ico").display().to_string();
    let update = dir.join("Update.exe");
    app.command = format!(r#""{}" --uninstall"#, update.display());
    let current = scan(&tmp, &app);
    assert_eq!(current.items.len(), 1);
    assert!(
        current.items[0]
            .review_detail()
            .contains(exe.to_str().unwrap())
    );
    app.command.push_str(" --extra");
    assert!(scan(&tmp, &app).items.is_empty());
    app.name.push_str(" Local");
    app.icon = exe.display().to_string();
    app.command = format!(
        r#""{}""#,
        dir.join("Uninstall").join("unins000.exe").display()
    );
    assert_eq!(scan(&tmp, &app).items.len(), 1);
    app.command = format!(r#""{}""#, dir.join("Plugin").join("unins000.exe").display());
    assert!(scan(&tmp, &app).items.is_empty());
}
