//! End-to-end mutations here stay inside one temporary project directory and
//! volatile, randomly named HKCU settings keys. No real shell locations are used.
use super::*;
use crate::cleanup::lookup::shortcut::tests::link;

impl Temp {
    fn product(&self) -> Entry {
        let mut app = self.app();
        app.name = self.name.replacen("FoxFixture", "Fox Fixture", 1);
        app.icon = self
            .folder()
            .join(format!("{}.exe", self.name))
            .display()
            .to_string();
        app
    }

    fn shortcut(&mut self) -> PathBuf {
        let root = self.root.join("FixtureDesktop");
        fs::create_dir(&root).unwrap();
        self.roots.shortcuts.push(rules::ShortcutRoot {
            dir: root.clone(),
            user: true,
            menu: false,
        });
        root.join(format!("{}.lnk", self.name))
    }

    pub(super) fn localized(&self) -> Entry {
        let mut app = self.product();
        app.name = format!("{} 本地版", self.name);
        app.version = "7.1".to_owned();
        app.command = format!(r#""{}""#, self.folder().join("unins000.exe").display());
        app
    }

    fn matches(&self, app: &Entry) -> Vec<Candidate> {
        discover(std::slice::from_ref(app), Mode::After, &self.roots, &[])
            .items
            .into_iter()
            .filter(Candidate::deep_match)
            .collect()
    }

    fn apply(&self, item: &Candidate, before: &[Entry], keep: &KeepList) -> Report {
        isolate_in(
            vec![item.clone()],
            Mode::After,
            std::slice::from_ref(&item.entry),
            &self.roots,
            &self.vault(),
            keep,
            before,
        )
        .unwrap()
    }
}

#[test]
fn localized_shortcuts_recheck_each_file_and_restore_only_the_removal_link() {
    let mut temp = Temp::new();
    let binary_link = temp.shortcut();
    let app = temp.localized();
    let uninstall = temp.folder().join("unins000.exe");
    let shortcut = binary_link.with_file_name(format!("卸载 {}.lnk", app.name));
    let customized = binary_link.with_file_name(format!("{}.lnk", app.name));
    let unrelated = binary_link.with_file_name("Uninstall Other.lnk");
    let mut args = link(&app.icon, "", true);
    args[20] |= windows_sys::Win32::UI::Shell::SLDF_HAS_ARGS as u8;
    let data = link(uninstall.to_str().unwrap(), "", true);
    fs::write(&binary_link, link(&app.icon, "", true)).unwrap();
    fs::write(&shortcut, &data).unwrap();
    fs::write(&customized, &args).unwrap();
    fs::write(&unrelated, &data).unwrap();
    let items = temp.matches(&app);
    assert_eq!(items.len(), 2, "{items:?}");
    let main = items
        .iter()
        .find(|c| c.target == Target::Shortcut(binary_link.clone()))
        .unwrap();
    let removal = items
        .iter()
        .find(|c| c.target == Target::UninstallLink(shortcut.clone()))
        .unwrap();
    assert!(
        removal
            .review_detail()
            .contains(uninstall.to_str().unwrap())
    );
    assert!(!removal.autostart());
    let mut keep = KeepList::default();
    keep.add(removal.keep_path().unwrap());
    assert!(removal.kept(&keep) && !main.kept(&keep));
    let mut other = fixture("Neighbor", "", "", None, true);
    other.location = Some(temp.folder().join("Shared"));
    assert_eq!(
        temp.apply(removal, &[other], &KeepList::default())
            .successes,
        0
    );
    let mut changed = app.clone();
    changed.command.push_str(" /remove");
    assert!(
        temp.matches(&changed)
            .iter()
            .all(|c| !matches!(c.target, Target::UninstallLink(_)))
    );
    fs::write(&binary_link, &args).unwrap();
    assert_eq!(temp.apply(main, &[], &KeepList::default()).successes, 0);
    let vault = temp.vault();
    for purge in [false, true] {
        let report = temp.apply(removal, &[], &KeepList::default());
        assert_eq!(report.successes, 1, "{:?}", report.rows);
        assert!(!shortcut.exists());
        let (records, ignored) = vault.list(&temp.roots).unwrap();
        assert_eq!((records.len(), ignored), (1, 0));
        assert_eq!(records[0].target, removal.target);
        records[0].finish(&vault, &temp.roots, purge).unwrap();
        assert_eq!(shortcut.exists(), !purge);
        assert_eq!(fs::read(&unrelated).unwrap(), data);
        assert_eq!(fs::read(&customized).unwrap(), args);
        assert_eq!(fs::read(&binary_link).unwrap(), args);
    }
}

#[test]
fn localized_proof_excludes_hard_links_system_launchers_and_startup_shortcuts() {
    let mut temp = Temp::new();
    let path = temp.shortcut();
    let mut app = temp.localized();
    let folder = temp.root.join(&temp.name);
    fs::create_dir(&folder).unwrap();
    let file = folder.join(format!("{}.exe", temp.name));
    let uninstall = folder.join("unins001.exe");
    app.location = Some(folder.clone());
    app.command = format!(r#""{}""#, uninstall.display());
    app.icon = file.display().to_string();
    fs::write(&file, b"fixture").unwrap();
    fs::write(&uninstall, b"remove fixture").unwrap();
    let link_data = link(&app.icon, "", true);
    fs::write(&path, &link_data).unwrap();
    let startup = temp.root.join("FixtureStartup");
    fs::create_dir(&startup).unwrap();
    temp.roots.user_startup = Some(startup.clone());
    temp.roots.startup.push(rules::reference_path(&startup));
    let start_link = startup.join(path.file_name().unwrap());
    assert!(temp.roots.valid_startup_link(&start_link));
    fs::write(&start_link, &link_data).unwrap();
    let items = temp.matches(&app);
    assert_eq!(items.len(), 1);
    assert_eq!(items[0].target, Target::Shortcut(path.clone()));
    let hard = temp.root.join("shared.exe");
    for target in [&file, &uninstall] {
        fs::hard_link(target, &hard).unwrap();
        assert_eq!(
            temp.apply(&items[0], &[], &KeepList::default()).successes,
            0
        );
        fs::remove_file(&hard).unwrap();
    }
    for bad in [
        temp.root.join("unins001.exe"),
        folder.join("Other.exe"),
        folder.join("cmd.exe"),
        file.clone(),
    ] {
        let mut changed = app.clone();
        changed.command = format!(r#""{}""#, bad.display());
        assert!(temp.matches(&changed).is_empty());
    }
    let mut unanchored = app.clone();
    unanchored.location = None;
    unanchored.source.key = "Unknown".into();
    assert!(temp.matches(&unanchored).is_empty());
    let data = link(uninstall.to_str().unwrap(), "", true);
    fs::write(&path, data).unwrap();
    assert!(temp.matches(&app).is_empty());
    assert_eq!(fs::read(&file).unwrap(), b"fixture");
    assert_eq!(fs::read(&uninstall).unwrap(), b"remove fixture");
    assert_eq!(fs::read(start_link).unwrap(), link_data);
}

#[test]
fn localized_leaf_needs_matching_executable_version_and_only_known_values() {
    let temp = Temp::new();
    let app = temp.localized();
    let key = format!(r"Software\{}", temp.name);
    let fields = [
        ("", app.icon.clone()),
        ("InstallDir", temp.folder().display().to_string()),
        ("Language", "zh-CN".into()),
        ("Version", app.version.clone()),
    ];
    let original = TestKey::create(key.clone(), &fields);
    let mut items = temp.matches(&app);
    assert_eq!(items.len(), 1);
    let c = items.pop().unwrap();
    assert!(matches!(&c.target, Target::VerifiedKey(k) if k.path == key));
    let vault = temp.vault();
    assert_eq!(temp.apply(&c, &[], &KeepList::default()).successes, 1);
    let (records, ignored) = vault.list(&temp.roots).unwrap();
    assert_eq!((records.len(), ignored), (1, 0));
    records[0].finish(&vault, &temp.roots, false).unwrap();
    assert_eq!(
        keys::Reader::open(true, KEY_WOW64_64KEY, &key)
            .unwrap()
            .text("")
            .unwrap(),
        Some(app.icon.clone())
    );
    drop(original);
    for (i, text) in [
        (0, r"E:\Other\Other.exe"),
        (1, r"E:\Other"),
        (2, r"zh-CN\Other"),
        (3, "8.0"),
    ] {
        let mut invalid = fields.clone();
        invalid[i].1 = text.into();
        let _invalid = TestKey::create(key.clone(), &invalid);
        assert!(temp.matches(&app).is_empty());
    }
    let mut extra = fields.to_vec();
    extra.push(("UserData", "keep".into()));
    let _changed = TestKey::create(key.clone(), &extra);
    assert!(temp.matches(&app).is_empty());
    assert_eq!(temp.apply(&c, &[], &KeepList::default()).successes, 0);
    assert_eq!(
        keys::Reader::open(true, KEY_WOW64_64KEY, &key)
            .unwrap()
            .text("UserData")
            .unwrap()
            .as_deref(),
        Some("keep")
    );
}

#[test]
fn deep_prefs_agree_with_installation_and_survive_restore_and_purge_beside_another_product() {
    let temp = Temp::new();
    let mut app = temp.product();
    let (base, _root) = test_settings_key();
    app.publisher = base.strip_prefix("Software\\").unwrap().into();
    let key = format!(r"{base}\{}", temp.name);
    let neighbor = format!("{key} Plus");
    let _neighbor = TestKey::create(neighbor.clone(), &[("Mode", "neighbor".into())]);
    let _product = TestKey::create(
        key.clone(),
        &[
            ("ExePath", app.icon.clone()),
            ("InstallDir", temp.folder().display().to_string()),
            ("DisplayName", app.name.clone()),
        ],
    );
    let text = |k: &str, name: &str| {
        keys::Reader::open(true, KEY_WOW64_64KEY, k)
            .ok()?
            .text(name)
            .unwrap()
    };
    let vault = temp.vault();
    for purge in [false, true] {
        let scan = inspect(
            std::slice::from_ref(&app),
            Mode::After,
            &temp.roots,
            &[],
            true,
        );
        assert_eq!(scan.items.len(), 1);
        let c = &scan.items[0];
        assert!(c.deep_match() && c.review_detail().contains(&app.icon));
        assert!(!scan.deep.findings.iter().any(|f| f.address == c.detail()));
        let mut keep = KeepList::default();
        keep.add(c.keep_path().unwrap());
        assert_eq!(temp.apply(c, &[], &keep).successes, 0);
        let report = temp.apply(c, &[], &KeepList::default());
        assert_eq!(report.successes, 1, "{:?}", report.rows);
        assert_eq!(text(&key, "ExePath"), None);
        let (records, ignored) = vault.list(&temp.roots).unwrap();
        assert_eq!((records.len(), ignored), (1, 0));
        let record = &records[0];
        let backup = format!(r"{base}\{}", record.id());
        let Target::VerifiedKey(k) = &record.target else {
            panic!()
        };
        keys::backup_exists(k, record.id()).unwrap();
        // Ordinary scanning must never descend into a recovery backup.
        assert!(keys::Reader::open(true, KEY_WOW64_64KEY, &backup).is_err());
        let child = TestKey::create(format!(r"{backup}\Foreign"), &[]);
        for action in [true, false] {
            assert!(record.finish(&vault, &temp.roots, action).is_err());
        }
        drop(child);
        if !purge {
            let collision = TestKey::create(key.clone(), &[("Mode", "new".into())]);
            assert!(record.finish(&vault, &temp.roots, false).is_err());
            assert_eq!(text(&key, "Mode").as_deref(), Some("new"));
            drop(collision);
        }
        record.finish(&vault, &temp.roots, purge).unwrap();
        assert_eq!(text(&key, "ExePath"), (!purge).then_some(app.icon.clone()));
        assert_eq!(text(&neighbor, "Mode").as_deref(), Some("neighbor"));
        assert!(vault.list(&temp.roots).unwrap().0.is_empty());
    }
}

#[test]
fn changed_ambiguous_or_incomplete_settings_never_reach_a_rename() {
    let temp = Temp::new();
    let app = temp.product();
    let key = format!(r"Software\{}", temp.name);
    let path = temp.folder().display().to_string();
    let original = TestKey::create(key.clone(), &[("InstallDir", path.clone())]);
    let entries = [&app];
    let mut items = vec![];
    let guard = Guard::new(entries.into_iter());
    deep::check(&entries, &guard, &temp.roots, &mut items, false, true, None);
    assert!(items.is_empty());
    let c = temp.matches(&app).pop().unwrap();
    let mut other = fixture("Unrelated Studio", "", "", None, true);
    other.location = Some(temp.folder().join("Plugin"));
    assert_eq!(
        temp.apply(&c, &[other.clone()], &KeepList::default())
            .successes,
        0
    );
    other.location = None;
    other.icon = format!(r"E:\Other\{}.exe", temp.name);
    assert_eq!(temp.apply(&c, &[other], &KeepList::default()).successes, 0);
    let _child = TestKey::create(format!(r"{key}\Another product"), &[]);
    assert!(temp.matches(&app).is_empty());
    assert_eq!(temp.apply(&c, &[], &KeepList::default()).successes, 0);
    drop(_child);
    drop(original);
    for values in [
        vec![("DisplayName", app.name.clone())],
        vec![("ExePath", format!("{} --profile another", app.icon))],
        vec![
            ("InstallDir", path.clone()),
            ("Path", format!("{path} Plus")),
        ],
        vec![
            ("InstallDir", path.clone()),
            ("Extra", "unrecognized".into()),
        ],
        vec![("InstallDir", path.clone()), ("Publisher", "Other".into())],
    ] {
        let _invalid = TestKey::create(key.clone(), &values);
        assert!(temp.matches(&app).is_empty(), "{values:?}");
    }
    let _new = TestKey::create(key.clone(), &[("ExePath", app.icon.clone())]);
    assert_eq!(temp.matches(&app).len(), 1);
    assert_eq!(temp.apply(&c, &[], &KeepList::default()).successes, 0);
    assert!(Record::isolate(&c, &temp.vault(), &temp.roots).is_err());
    assert!(temp.vault().list(&temp.roots).unwrap().0.is_empty());
    assert_eq!(
        keys::Reader::open(true, KEY_WOW64_64KEY, &key)
            .unwrap()
            .text("ExePath")
            .unwrap(),
        Some(app.icon)
    );
}

#[test]
fn protected_shortcuts_cannot_be_moved_by_selecting_the_containing_directory() {
    let temp = Temp::new();
    let app = temp.product();
    fs::create_dir(temp.folder()).unwrap();
    let nested = temp.folder().join("Shell").join("Child");
    fs::create_dir_all(&nested).unwrap();
    let path = nested.join(format!("{}.lnk", temp.name));
    let own = link(&app.icon, "", true);
    fs::write(&path, &own).unwrap();
    let entries = std::slice::from_ref(&app);
    let check = || discover(entries, Mode::After, &temp.roots, &[]);
    let result = check();
    assert_eq!(result.items.len(), 1);
    let candidate = &result.items[0];
    assert_eq!(candidate.target, Target::Folder(temp.folder()));
    let mut arguments = own.clone();
    arguments[20] |= windows_sys::Win32::UI::Shell::SLDF_HAS_ARGS as u8;
    for bytes in [arguments, link(r"E:\Other App\Other.exe", "", true)] {
        fs::write(&path, &bytes).unwrap();
        let scan = check();
        assert!(scan.items.is_empty() && scan.deep.findings[0].protected);
        assert_eq!(
            temp.apply(candidate, &[], &KeepList::default()).successes,
            0
        );
        assert_eq!(fs::read(&path).unwrap(), bytes);
    }
    fs::write(&path, own).unwrap();
    fs::write(temp.folder().join("Another.lnk"), link(&app.icon, "", true)).unwrap();
    assert!(check().items.is_empty());
}

#[test]
fn startup_journals_bind_kind_scope_and_task_cannot_be_purged_even_in_a_batch() {
    let temp = Temp::new();
    let vault = temp.vault();
    let (scan, task) = sample_startup();
    vault.save(&task, &temp.roots).unwrap();
    let value = Record {
        id: new_id().unwrap(),
        target: scan.items[0].target.clone(),
        ..task.clone()
    };
    vault.save(&value, &temp.roots).unwrap();
    assert_eq!(vault.list(&temp.roots).unwrap().0.len(), 2);
    assert!(task.finish(&vault, &temp.roots, true).is_err());
    let report = finish_in(vec![value, task.clone()], true, &vault, &temp.roots);
    assert!(
        report
            .rows
            .iter()
            .all(|r| matches!(r.result, Applied::Skipped(_)))
    );
    assert_eq!(vault.list(&temp.roots).unwrap().0.len(), 2);
    for target in [
        Target::Task(r"\Microsoft\Windows\System".into()),
        Target::Task(r"\..\Other".into()),
        Target::Run(keys::RunValue {
            user: true,
            view: KEY_WOW64_32KEY,
            name: "Other".into(),
        }),
        Target::Run(keys::RunValue {
            user: false,
            view: KEY_WOW64_64KEY,
            name: r"Run\Other".into(),
        }),
    ] {
        let bad = Record {
            id: new_id().unwrap(),
            target,
            ..task.clone()
        };
        assert!(vault.save(&bad, &temp.roots).is_err());
    }
}

#[test]
fn component_journals_reject_untrusted_names_scopes_and_paths() {
    use deep::components::{Slot, tests::example};
    let temp = Temp::new();
    let vault = temp.vault();
    let (_, mut records) = sample_components();
    records.extend(sample_program_settings().1);
    for record in &records {
        assert!(record.binding() && !record.restore_only());
        vault.save(record, &temp.roots).unwrap();
    }
    let mut ext = example(Slot::ProgId);
    ext.name = ".txt".into();
    let mut machine = example(Slot::Application);
    machine.user = false;
    let mut system = example(Slot::Inproc);
    system.file = r"C:\Windows\System32\HarborMail.dll".into();
    let mut shared = example(Slot::Shared);
    shared.name = "Other.dll".into();
    let mut injected = example(Slot::Layers);
    injected.name = r"Software\Other".into();
    let mut foreign_cache = example(Slot::Display);
    foreign_cache.user = false;
    let mut hidden = example(Slot::Display);
    hidden.name = "Other\tPublisher".into();
    for invalid in [
        ext,
        machine,
        system,
        shared,
        injected,
        foreign_cache,
        hidden,
    ] {
        let bad = Record {
            id: new_id().unwrap(),
            target: Target::Binding(invalid),
            ..records[0].clone()
        };
        assert!(vault.save(&bad, &temp.roots).is_err());
    }
    let (saved, skipped) = vault.list(&temp.roots).unwrap();
    assert_eq!((saved.len(), skipped), (5, 0));
    assert!(saved.iter().all(|r| records.contains(r)));
}

#[test]
fn service_journals_reject_unsafe_paths_and_block_mixed_permanent_cleanup() {
    let temp = Temp::new();
    let vault = temp.vault();
    let (_, mut records) = sample_services();
    for record in &records {
        assert!(record.service() && record.restore_only() && !record.task());
        vault.save(record, &temp.roots).unwrap();
        assert!(record.finish(&vault, &temp.roots, true).is_err());
        for bad in [
            r"C:\Windows\System32\drivers\HarborMail.sys",
            r"\\machine\share\Harbor Mail\HarborMail.exe",
            r"C:\Apps\Other.exe",
        ] {
            let invalid = Record {
                id: new_id().unwrap(),
                target: Target::Service(deep::services::Unit {
                    name: "HarborMail".into(),
                    image: bad.into(),
                }),
                ..record.clone()
            };
            assert!(vault.save(&invalid, &temp.roots).is_err());
        }
    }
    let neighbor = temp.data();
    records.push(Record::isolate(&neighbor, &vault, &temp.roots).unwrap());
    let (saved, skipped) = vault.list(&temp.roots).unwrap();
    assert_eq!((saved.len(), skipped), (3, 0));
    assert!(saved.iter().all(|r| records.contains(r)));
    let report = finish_in(saved, true, &vault, &temp.roots);
    assert!(
        report
            .rows
            .iter()
            .all(|row| matches!(row.result, Applied::Skipped(_)))
    );
    assert_eq!(vault.list(&temp.roots).unwrap().0.len(), 3);
    records
        .last()
        .unwrap()
        .finish(&vault, &temp.roots, false)
        .unwrap();
    assert!(temp.folder().is_dir());
}

#[test]
fn a_missing_service_file_must_remain_missing() {
    let temp = Temp::new();
    let unit = deep::services::Unit {
        name: "HarborMailService".into(),
        image: temp.folder().join("HarborMailSvc.exe"),
    };
    assert!(unit.missing().is_ok());
    fs::create_dir(temp.folder()).unwrap();
    assert!(unit.missing().is_ok());
    fs::write(&unit.image, b"new program").unwrap();
    assert!(unit.missing().is_err());
    assert_eq!(fs::read(unit.image).unwrap(), b"new program");
}

#[test]
fn startup_link_leaves_startup_location_and_restores_only_when_vacant() {
    let mut temp = Temp::new();
    let dir = temp.root.join("Startup");
    let public = temp.root.join("CommonStartup");
    fs::create_dir(&dir).unwrap();
    fs::create_dir(&public).unwrap();
    temp.roots.user_startup = Some(dir.clone());
    temp.roots.startup = vec![rules::reference_path(&dir), rules::reference_path(&public)];
    let app = temp.product();
    let path = dir.join(format!("{}.lnk", app.name));
    let other = dir.join("Other.lnk");
    let shared = public.join(path.file_name().unwrap());
    let own = link(&app.icon, "", true);
    let neighbor = link(r"C:\Apps\Other\Other.exe", "", true);
    fs::write(&path, &own).unwrap();
    fs::write(&other, &neighbor).unwrap();
    fs::write(&shared, &own).unwrap();
    assert!(!temp.roots.valid_startup_link(&shared));
    let vault = temp.vault();
    for purge in [false, true] {
        let items = temp.matches(&app);
        assert_eq!(items.len(), 1);
        let c = &items[0];
        assert!(c.autostart() && c.target == Target::StartupLink(path.clone()));
        let mut keep = KeepList::default();
        keep.add(c.keep_path().unwrap());
        assert_eq!(temp.apply(c, &[], &keep).successes, 0);
        let report = temp.apply(c, &[], &KeepList::default());
        assert_eq!(report.successes, 1, "{:?}", report.rows);
        let record = vault.list(&temp.roots).unwrap().0.pop().unwrap();
        assert!(record.autostart() && !record.task());
        assert!(!path.exists() && !dir.join(record.id()).exists());
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 1);
        fs::write(&path, &neighbor).unwrap();
        assert!(record.finish(&vault, &temp.roots, false).is_err());
        assert_eq!(fs::read(&path).unwrap(), neighbor);
        if !purge {
            fs::remove_file(&path).unwrap();
        }
        record.finish(&vault, &temp.roots, purge).unwrap();
        assert_eq!(
            fs::read(&path).unwrap(),
            if purge { &neighbor } else { &own }.as_slice()
        );
        assert_eq!(fs::read(&other).unwrap(), neighbor);
        assert_eq!(fs::read(&shared).unwrap(), own);
        assert!(vault.list(&temp.roots).unwrap().0.is_empty());
    }
}

#[test]
fn a_mixed_start_menu_allows_only_the_product_link_and_excludes_redirected_startup() {
    let mut temp = Temp::new();
    let menu = temp.root.join("FixturePrograms");
    let app = temp.product();
    let parent = menu.join(&app.name);
    fs::create_dir_all(&parent).unwrap();
    temp.roots.folders.push((menu.clone(), true));
    temp.roots.shortcuts.push(rules::ShortcutRoot {
        dir: menu,
        user: true,
        menu: true,
    });
    let path = parent.join(format!("{}.lnk", temp.name));
    let own = link(&app.icon, "", true);
    fs::write(&path, &own).unwrap();
    let neighbor = parent.join("Calendar.lnk");
    let other = link(r"C:\Apps\Calendar\Calendar.exe", "", true);
    fs::write(&neighbor, &other).unwrap();
    let entries = std::slice::from_ref(&app);
    let scan = discover(entries, Mode::After, &temp.roots, &[]);
    assert_eq!(scan.items.len(), 1);
    let c = &scan.items[0];
    assert_eq!(c.target, Target::Shortcut(path.clone()));
    assert!(
        scan.deep
            .findings
            .iter()
            .any(|f| f.protected && f.address == parent.display().to_string())
    );
    temp.roots.startup.push(rules::reference_path(&parent));
    assert_eq!(temp.apply(c, &[], &KeepList::default()).successes, 0);
    assert!(
        discover(entries, Mode::After, &temp.roots, &[])
            .items
            .is_empty()
    );
    temp.roots.startup.clear();
    assert_eq!(temp.apply(c, &[], &KeepList::default()).successes, 1);
    assert!(!path.exists());
    assert_eq!(fs::read(&neighbor).unwrap(), other);
    let vault = temp.vault();
    let r = vault.list(&temp.roots).unwrap().0.pop().unwrap();
    r.finish(&vault, &temp.roots, false).unwrap();
    assert_eq!(fs::read(&path).unwrap(), own);
    assert_eq!(fs::read(&neighbor).unwrap(), other);
}

#[test]
fn private_data_requires_product_registration_and_current_content_at_every_stage() {
    let mut temp = Temp::new();
    let app = temp.product();
    let root = temp.root.join("FixtureRoaming");
    temp.roots.user_data.push(root.clone());
    temp.roots.folders.push((root.clone(), true));
    let data = root.join(&temp.name);
    fs::create_dir_all(&data).unwrap();
    let cache = data.join(format!("{}.cache", temp.name));
    fs::write(&cache, b"app").unwrap();
    let key = format!(r"Software\{}", temp.name);
    let register = |exe: &str, value: &Path| {
        TestKey::create(
            key.clone(),
            &[
                ("ExePath", exe.into()),
                ("CacheDir", value.display().to_string()),
                ("ProductName", app.name.clone()),
            ],
        )
    };
    let matches = || temp.matches(&app);
    assert!(matches().is_empty());
    for (exe, path) in [
        (r"C:\Apps\Neighbor\Other.exe", data.clone()),
        (&app.icon, root.clone()),
        (&app.icon, temp.folder()),
        (&app.icon, root.join("Other").join(&temp.name)),
        (
            &app.icon,
            root.join("..").join("FixtureRoaming").join(&temp.name),
        ),
    ] {
        let _wrong = register(exe, &path);
        assert!(matches().is_empty(), "{path:?}");
    }
    let evidence = register(&app.icon, &data);
    let apps = std::slice::from_ref(&app);
    let scan = inspect(apps, Mode::After, &temp.roots, &[], true);
    assert_eq!(scan.items.len(), 2, "{:?}", scan.deep);
    assert!(scan.items.iter().all(Candidate::deep_match));
    let c = scan
        .items
        .iter()
        .find(|c| c.target == Target::VerifiedFolder(data.clone(), Contents::Cache))
        .unwrap();
    assert!(!scan.deep.findings.iter().any(|f| f.address == c.detail()));
    let mut keep = KeepList::default();
    keep.add(test_folder(&root.to_string_lossy()));
    assert!(c.kept(&keep));
    let mut other = fixture("Unrelated", "", "", None, true);
    other.location = Some(data.join("Other Product"));
    assert_eq!(temp.apply(c, &[other], &KeepList::default()).successes, 0);
    let other_name = format!("{}Other", temp.name);
    let other = fixture(&other_name, "", "", None, true);
    let _shared = TestKey::create(
        format!(r"Software\{other_name}"),
        &[("DataDir", data.display().to_string())],
    );
    assert_eq!(temp.apply(c, &[other], &KeepList::default()).successes, 0);
    drop(_shared);
    drop(evidence);
    assert!(Record::isolate(c, &temp.vault(), &temp.roots).is_err());
    assert!(temp.vault().list(&temp.roots).unwrap().0.is_empty());
    assert_eq!(temp.apply(c, &[], &KeepList::default()).successes, 0);
    let _key = register(&app.icon, &data);
    let foreign = data.join("Personal.txt");
    fs::write(&foreign, b"personal").unwrap();
    assert_eq!(temp.apply(c, &[], &KeepList::default()).successes, 0);
    assert_eq!(fs::read(&foreign).unwrap(), b"personal");
    fs::remove_file(&foreign).unwrap();
    let vault = temp.vault();
    let current = matches();
    assert_eq!(current.len(), 2);
    let report = isolate_in(
        current,
        Mode::After,
        apps,
        &temp.roots,
        &vault,
        &KeepList::default(),
        &[],
    )
    .unwrap();
    assert_eq!(report.successes, 2, "{:?}", report.rows);
    assert!(!data.exists());
    let (records, ignored) = vault.list(&temp.roots).unwrap();
    assert_eq!((records.len(), ignored), (2, 0));
    let r = records.iter().find(|r| r.is_folder()).unwrap();
    assert!(r.is_live_folder());
    for target in [
        Target::Folder(data.clone()),
        Target::VerifiedFolder(temp.folder(), Contents::Cache),
        Target::VerifiedFolder(root.clone(), Contents::Cache),
        Target::VerifiedFolder(
            root.join("..").join("FixtureRoaming").join(&temp.name),
            Contents::Cache,
        ),
        Target::VerifiedFolder(root.join("Shared").join(&temp.name), Contents::Cache),
    ] {
        let bad = Record {
            id: new_id().unwrap(),
            target,
            ..r.clone()
        };
        assert!(vault.save(&bad, &temp.roots).is_err());
    }
    let mut missing_digest = r.clone();
    missing_digest.id = new_id().unwrap();
    missing_digest.stamp.identity.truncate(40);
    assert!(vault.save(&missing_digest, &temp.roots).is_err());
    assert_eq!(estimate::measure_isolation(r, &|| false).unwrap().bytes, 3);
    fs::create_dir(&data).unwrap();
    assert!(r.finish(&vault, &temp.roots, false).is_err());
    fs::remove_dir(&data).unwrap();
    assert_eq!(finish_in(records, false, &vault, &temp.roots).successes, 2);
    assert_eq!(fs::read(cache).unwrap(), b"app");
    assert!(vault.list(&temp.roots).unwrap().0.is_empty());
}

#[test]
fn private_data_rejects_unrelated_names_nested_data_streams_and_hard_links() {
    let temp = Temp::new();
    let dir = temp.folder();
    fs::create_dir(&dir).unwrap();
    let file = dir.join(format!("{}.log", temp.name));
    fs::write(&file, b"test").unwrap();
    let inspect = || files::private::inspect(&dir);
    let sub = dir.join("Private");
    fs::create_dir(&sub).unwrap();
    assert!(inspect().is_err());
    fs::remove_dir(&sub).unwrap();
    for name in [
        "Other.log".to_owned(),
        format!("{}.exe", temp.name),
        new_id().unwrap(),
    ] {
        let path = dir.join(name);
        fs::write(&path, b"other").unwrap();
        assert!(inspect().is_err());
        fs::remove_file(&path).unwrap();
    }
    let link = temp.root.join("another.log");
    fs::hard_link(&file, &link).unwrap();
    assert!(inspect().is_err());
    fs::remove_file(&link).unwrap();
    assert!(inspect().is_ok());
    let stream = format!("{}:data", file.display());
    fs::write(&stream, b"someone else").unwrap();
    assert!(inspect().is_err());
    assert_eq!(fs::read(stream).unwrap(), b"someone else");
}

#[test]
fn temporary_child_lock_keeps_the_same_directory_and_never_hides_a_change() {
    use std::os::windows::fs::OpenOptionsExt;
    use windows_sys::Win32::Storage::FileSystem::FILE_SHARE_READ;
    let temp = Temp::new();
    let dir = temp.folder();
    fs::create_dir(&dir).unwrap();
    let log = dir.join(format!("{}.log", temp.name));
    let id = new_id().unwrap();
    let backup = dir.with_file_name(&id);
    for replace in [true, false] {
        fs::write(&log, b"original").unwrap();
        let stamp = files::private::inspect(&dir).unwrap();
        let lock = fs::File::options()
            .read(true)
            .share_mode(FILE_SHARE_READ)
            .open(&log)
            .unwrap();
        let path = dir.clone();
        let child = std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(35));
            if replace {
                fs::write(path.join("Other.txt"), b"keep").unwrap();
            }
            drop(lock);
        });
        let moved = files::private::change(&dir, &id, &stamp, false, false);
        child.join().unwrap();
        if replace {
            assert!(moved.is_err() && !backup.exists());
            assert_eq!(fs::read(dir.join("Other.txt")).unwrap(), b"keep");
            fs::remove_file(dir.join("Other.txt")).unwrap();
        } else {
            moved.unwrap();
            files::private::change(&dir, &id, &stamp, true, false).unwrap();
            assert_eq!(fs::read(&log).unwrap(), b"original");
        }
    }
}

#[test]
fn private_folder_moves_bind_contents_and_never_purge_a_new_child() {
    let temp = Temp::new();
    let dir = temp.folder();
    fs::create_dir(&dir).unwrap();
    let log = dir.join(format!("{}.log", temp.name));
    let id = new_id().unwrap();
    let backup = dir.with_file_name(&id);
    let empty = files::private::inspect(&dir).unwrap();
    fs::write(&log, b"first").unwrap();
    assert!(files::private::change(&dir, &id, &empty, false, false).is_err());
    let initial = files::private::inspect(&dir).unwrap();
    fs::write(&log, b"other").unwrap();
    assert!(files::private::change(&dir, &id, &initial, false, false).is_err());
    let stamp = files::private::inspect(&dir).unwrap();
    files::private::change(&dir, &id, &stamp, false, false).unwrap();
    assert!(!dir.exists());
    let neighbor = backup.join("Other.txt");
    fs::write(&neighbor, b"unrelated").unwrap();
    for purge in [false, true] {
        assert!(files::private::change(&dir, &id, &stamp, true, purge).is_err());
        assert_eq!(fs::read(&neighbor).unwrap(), b"unrelated");
    }
    fs::remove_file(&neighbor).unwrap();
    files::private::change(&dir, &id, &stamp, true, false).unwrap();
    assert_eq!(fs::read(&log).unwrap(), b"other");
    let stamp = files::private::inspect(&dir).unwrap();
    files::private::change(&dir, &id, &stamp, false, false).unwrap();
    files::private::change(&dir, &id, &stamp, true, true).unwrap();
    assert!(!backup.exists());
}

#[test]
fn nested_menu_rechecks_only_the_direct_link_and_never_moves_a_mixed_parent() {
    let mut temp = Temp::new();
    let menu = temp.root.join("FixturePrograms");
    let mut app = temp.product();
    app.publisher = "Fixture Studio LLC".into();
    app.version = "2.5.0".into();
    temp.roots.folders.push((menu.clone(), true));
    temp.roots.shortcuts.push(rules::ShortcutRoot {
        dir: menu.clone(),
        user: true,
        menu: true,
    });
    let parent = menu.join(&app.publisher).join(&app.name);
    let version = parent.join(&app.version);
    fs::create_dir_all(&version).unwrap();
    let own = link(&app.icon, "", true);
    let neighbor = link(r"C:\Apps\Calendar\Calendar.exe", "", true);
    let path = version.join(format!("{}.lnk", temp.name));
    let foreign = version.join("Calendar.lnk");
    fs::write(&path, &own).unwrap();
    fs::write(&foreign, &neighbor).unwrap();
    let scan = discover(std::slice::from_ref(&app), Mode::After, &temp.roots, &[]);
    assert!(
        scan.deep
            .findings
            .iter()
            .any(|f| f.protected && f.address == parent.display().to_string())
    );
    assert_eq!(scan.items.len(), 1);
    let c = &scan.items[0];
    assert_eq!(c.target, Target::Shortcut(path.clone()));
    assert!(
        !temp
            .roots
            .valid_shortcut(&version.join("Extra").join("Example.lnk"), true)
    );
    temp.roots.startup.push(rules::lower(&parent));
    assert_eq!(temp.apply(c, &[], &KeepList::default()).successes, 0);
    temp.roots.startup.clear();
    let mut with_args = own.clone();
    with_args[20] |= windows_sys::Win32::UI::Shell::SLDF_HAS_ARGS as u8;
    fs::write(&path, with_args).unwrap();
    assert_eq!(temp.apply(c, &[], &KeepList::default()).successes, 0);
    fs::write(&path, &own).unwrap();
    let c = temp.matches(&app).pop().unwrap();
    assert_eq!(temp.apply(&c, &[], &KeepList::default()).successes, 1);
    assert!(!path.exists());
    assert_eq!(fs::read(&foreign).unwrap(), neighbor);
    let vault = temp.vault();
    let r = vault.list(&temp.roots).unwrap().0.pop().unwrap();
    r.finish(&vault, &temp.roots, false).unwrap();
    assert_eq!(fs::read(&path).unwrap(), own);
    assert_eq!(fs::read(&foreign).unwrap(), neighbor);
}

#[test]
fn force_never_falls_back_to_a_plain_key_or_hides_registration_after_evidence_disappears() {
    let temp = Temp::new();
    let mut app = temp.product();
    app.name = temp.name.clone();
    let _reg = TestKey::create(
        format!(r"{}\{}", registry::ROOT, app.source.key),
        &[
            ("DisplayName", app.name.clone()),
            ("DisplayIcon", app.icon.clone()),
            ("InstallLocation", temp.folder().display().to_string()),
        ],
    );
    let key = format!(r"Software\{}", app.name);
    let settings = TestKey::create(key.clone(), &[("ExePath", app.icon.clone())]);
    let apps = std::slice::from_ref(&app);
    let preview = discover(apps, Mode::Preview, &temp.roots, &[]);
    assert_eq!(preview.items.len(), 1);
    assert!(preview.items[0].deep_match());
    let mut keep = KeepList::default();
    keep.add(preview.items[0].keep_path().unwrap());
    let force = discover(apps, Mode::Force, &temp.roots, &[]);
    assert_eq!(force.items.len(), 2);
    assert!(force.items[0].kept(&keep));
    drop(settings);
    let plain = TestKey::create(key.clone(), &[]);
    let current = discover(apps, Mode::Force, &temp.roots, &[]);
    assert!(!current.items[0].deep_match());
    let report = isolate_in(
        force.items,
        Mode::Force,
        apps,
        &temp.roots,
        &temp.vault(),
        &KeepList::default(),
        &[],
    )
    .unwrap();
    assert_eq!(report.successes, 0);
    assert!(registry::unchanged(&app));
    assert!(temp.vault().list(&temp.roots).unwrap().0.is_empty());
    drop(plain);
    let _other = TestKey::create(key, &[("ExePath", r"E:\Neighbor\Other.exe".into())]);
    let conflict = discover(apps, Mode::Force, &temp.roots, &[]);
    assert!(conflict.items.iter().all(Candidate::registration));
    assert!(conflict.deep.findings[0].protected);
}

#[test]
fn shortcut_moves_only_the_reviewed_file_and_never_follows_or_overwrites() {
    let mut temp = Temp::new();
    let path = temp.shortcut();
    let app = temp.product();
    fs::create_dir(temp.folder()).unwrap();
    fs::write(&app.icon, b"untouched").unwrap();
    let bytes = link(&app.icon, "", true);
    fs::write(&path, &bytes).unwrap();
    let vault = temp.vault();
    for purge in [false, true] {
        let c = temp.matches(&app).pop().unwrap();
        assert_eq!(c.target, Target::Shortcut(path.clone()));
        let mut keep = KeepList::default();
        keep.add(test_folder(path.parent().unwrap().to_str().unwrap()));
        assert_eq!(temp.apply(&c, &[], &keep).successes, 0);
        let report = temp.apply(&c, &[], &KeepList::default());
        assert_eq!(report.successes, 1, "{:?}", report.rows);
        let (records, ignored) = vault.list(&temp.roots).unwrap();
        assert_eq!((records.len(), ignored), (1, 0));
        let record = &records[0];
        assert!(!record.is_folder() && !path.exists());
        let backup = path.with_file_name(record.id());
        assert_eq!(fs::read(&backup).unwrap(), bytes);
        if !purge {
            fs::write(&path, b"another shortcut").unwrap();
            assert!(record.finish(&vault, &temp.roots, false).is_err());
            assert_eq!(fs::read(&path).unwrap(), b"another shortcut");
            fs::remove_file(&path).unwrap();
        }
        record.finish(&vault, &temp.roots, purge).unwrap();
        assert!(!backup.exists());
        assert_eq!(path.exists(), !purge);
        assert_eq!(fs::read(&app.icon).unwrap(), b"untouched");
        assert!(vault.list(&temp.roots).unwrap().0.is_empty());
    }
}

#[test]
fn changed_shortcuts_arguments_and_links_outside_the_allowlist_are_protected() {
    let mut temp = Temp::new();
    let path = temp.shortcut();
    let app = temp.product();
    let bytes = link(&app.icon, "", true);
    fs::write(&path, &bytes).unwrap();
    let c = temp.matches(&app).pop().unwrap();
    let neighbor = link(r"C:\Example\Unrelated.exe", "", true);
    fs::write(&path, &neighbor).unwrap();
    assert!(temp.matches(&app).is_empty());
    assert_eq!(temp.apply(&c, &[], &KeepList::default()).successes, 0);
    assert!(Record::isolate(&c, &temp.vault(), &temp.roots).is_err());
    assert_eq!(fs::read(&path).unwrap(), neighbor);
    let mut args = bytes.clone();
    args[20] |= windows_sys::Win32::UI::Shell::SLDF_HAS_ARGS as u8;
    fs::write(&path, args).unwrap();
    assert!(temp.matches(&app).is_empty());
    fs::write(&path, bytes).unwrap();
    let alias = path.with_file_name("Other.lnk");
    fs::hard_link(&path, &alias).unwrap();
    assert!(temp.matches(&app).is_empty());
    fs::remove_file(&alias).unwrap();
    temp.roots.shortcuts[0].user = false;
    assert!(temp.matches(&app).is_empty());
    temp.roots.shortcuts[0].user = true;
    for name in [
        r"Startup\Example.lnk",
        r"..\Example.lnk",
        "Other.exe",
        "Example.lnk:stream",
        "a.lnk",
    ] {
        assert!(!temp.roots.valid_shortcut(&path.with_file_name(name), false));
    }
    let c = temp.matches(&app).pop().unwrap();
    let vault = temp.vault();
    let r = Record::isolate(&c, &vault, &temp.roots).unwrap();
    let backup = path.with_file_name(r.id());
    fs::write(&backup, &neighbor).unwrap();
    assert!(r.finish(&vault, &temp.roots, false).is_err());
    assert!(r.finish(&vault, &temp.roots, true).is_err());
    assert_eq!(fs::read(&backup).unwrap(), neighbor);
    assert_eq!(vault.list(&temp.roots).unwrap().0, [r]);
}
