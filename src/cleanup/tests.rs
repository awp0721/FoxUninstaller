//! Only GUID-named fixtures created here may be changed by these tests.
use super::*;
use crate::{catalog::fixture, wide};
use std::{
    fs,
    path::Path,
    ptr::{null, null_mut},
};
use windows_sys::Win32::System::Registry::*;

// Display-only fixtures for exercising the native selection and review controls.
pub(crate) fn sample_scan() -> Scan {
    let entry = fixture("Harbor Mail", "", "", None, true);
    let items = [
        Target::Folder(r"C:\Users\Example\AppData\Roaming\Harbor Mail".into()),
        Target::Key(KeyPath {
            user: true,
            view: KEY_WOW64_64KEY,
            path: r"Software\Harbor Mail".into(),
            registration: false,
        }),
    ]
    .into_iter()
    .map(|target| Candidate {
        entry: entry.clone(),
        target,
        stamp: Stamp {
            identity: String::new(),
            revision: 0,
        },
    })
    .collect();
    Scan {
        items,
        shared: vec![(
            entry.name,
            SharedPath {
                path: r"C:\Program Files\Harbor Mail".into(),
                reason: "「Harbor Calendar」登记在子目录中".into(),
            },
        )],
        ..Scan::default()
    }
}

struct Temp {
    root: PathBuf,
    name: String,
    roots: Roots,
}
impl Temp {
    fn new() -> Self {
        let name = format!("FoxFixture{}", new_id().unwrap().trim_start_matches(PREFIX));
        let root = std::env::current_dir().unwrap().join("target").join(&name);
        fs::create_dir(&root).unwrap();
        let apps = root.join("Apps");
        fs::create_dir(&apps).unwrap();
        Self {
            root,
            name,
            roots: Roots {
                folders: vec![(apps, true)],
            },
        }
    }
    fn vault(&self) -> Vault {
        Vault::open(&self.root.join("Data").join("Recovery"), true).unwrap()
    }
    fn folder(&self) -> PathBuf {
        self.roots.folders[0].0.join(&self.name)
    }
    fn app(&self) -> Entry {
        let mut e = fixture(&self.name, "", "", None, true);
        e.source.view = KEY_WOW64_64KEY;
        e.location = Some(self.folder());
        e.date.clear();
        e
    }
    fn data(&self) -> Candidate {
        fs::create_dir(self.folder()).unwrap();
        fs::create_dir(self.folder().join("subdir")).unwrap();
        fs::write(
            self.folder().join("subdir").join("用户 数据.txt"),
            b"sample",
        )
        .unwrap();
        let target = Target::Folder(self.folder());
        Candidate {
            entry: self.app(),
            stamp: target.inspect().unwrap(),
            target,
        }
    }
}
impl Drop for Temp {
    fn drop(&mut self) {
        assert!(self.name.starts_with("FoxFixture") && self.root.ends_with(&self.name));
        assert_eq!(
            self.root.parent().unwrap(),
            std::env::current_dir().unwrap().join("target")
        );
        let _ = fs::remove_dir_all(&self.root);
    }
}

#[test]
fn lookup_verifies_the_manifest_parent_and_folder_identity_without_restoring() {
    let temp = Temp::new();
    let vault = temp.vault();
    let candidate = temp.data();
    let record = Record::isolate(&candidate, &vault, &temp.roots).unwrap();
    let backup = temp.folder().with_file_name(record.id());
    let inspect = |path: &Path| lookup::inspect_isolation(path, &vault, &temp.roots);
    let hit = inspect(&backup).unwrap();
    assert_eq!(hit.occupied, Some(false));
    assert_eq!(hit.record, record);
    assert!(record.is_live_folder() && !temp.folder().exists());
    let measure = || lookup::measure_in(&record, &vault, &temp.roots, &|| false);
    let Some(lookup::Found::Measured(info, Some(size))) = measure() else {
        panic!()
    };
    assert_eq!(
        size,
        Estimate {
            bytes: 6,
            complete: true
        }
    );
    assert_eq!(info.record, record);
    assert!(lookup::measure_in(&record, &vault, &temp.roots, &|| true).is_none());
    let nested = backup.join(new_id().unwrap());
    fs::create_dir(&nested).unwrap();
    fs::write(nested.join("hidden"), b"skip").unwrap();
    let Some(lookup::Found::Measured(_, Some(partial))) = measure() else {
        panic!()
    };
    assert_eq!(
        partial,
        Estimate {
            bytes: 6,
            complete: false
        }
    );
    assert_eq!(hit.folder, backup);
    assert!(inspect(&temp.root.join(record.id())).is_none());
    assert!(inspect(&backup.with_file_name(".FoxUndo-invalid")).is_none());
    fs::create_dir(temp.folder()).unwrap();
    assert_eq!(inspect(&backup).unwrap().occupied, Some(true));
    assert!(inspect(&temp.folder()).is_none());
    let moved = backup.with_file_name("moved-fixture");
    fs::rename(&backup, &moved).unwrap();
    fs::create_dir(&backup).unwrap();
    assert!(inspect(&backup).is_none() && !record.is_live_folder());
    assert!(measure().is_none());
    fs::remove_dir(&backup).unwrap();
    fs::rename(&moved, &backup).unwrap();
    assert!(inspect(&backup).is_some());
    vault.forget(&record, &temp.roots).unwrap();
    assert!(measure().is_none());
    assert!(inspect(&backup).is_none());
    assert_eq!(
        fs::read(backup.join("subdir").join("用户 数据.txt")).unwrap(),
        b"sample"
    );
}

#[test]
fn directory_is_reversible_across_reopen_and_never_overwrites() {
    let temp = Temp::new();
    let c = temp.data();
    let r = Record::isolate(&c, &temp.vault(), &temp.roots).unwrap();
    assert!(!temp.folder().exists());
    let vault = temp.vault();
    let (records, skipped) = vault.list(&temp.roots).unwrap();
    assert_eq!(skipped, 0);
    assert_eq!(records.as_slice(), std::slice::from_ref(&r));
    fs::create_dir(temp.folder()).unwrap();
    fs::write(temp.folder().join("new"), b"new").unwrap();
    assert!(r.finish(&vault, &temp.roots, false).is_err());
    assert_eq!(fs::read(temp.folder().join("new")).unwrap(), b"new");
    fs::remove_dir_all(temp.folder()).unwrap();
    records[0].finish(&vault, &temp.roots, false).unwrap();
    assert_eq!(
        fs::read(temp.folder().join("subdir").join("用户 数据.txt")).unwrap(),
        b"sample"
    );
    assert!(vault.list(&temp.roots).unwrap().0.is_empty());
    let r = Record::isolate(
        &Candidate {
            stamp: c.target.inspect().unwrap(),
            ..c
        },
        &vault,
        &temp.roots,
    )
    .unwrap();
    let backup = temp.folder().with_file_name(&r.id);
    r.finish(&vault, &temp.roots, true).unwrap();
    assert!(!backup.exists());
}
#[test]
fn receipts_follow_verified_records_and_never_adopt_a_reused_path() {
    use crate::receipts::{self, Kind, Receipt, State};
    let temp = Temp::new();
    let vault = temp.vault();
    let store = receipts::Store::default();
    let mut c = temp.data();
    let isolate_one = |candidate: &Candidate| {
        let r = Record::isolate(candidate, &vault, &temp.roots).unwrap();
        let mut report = Report::default();
        report.push(
            candidate.title(),
            candidate.detail(),
            Applied::Done(r.id.clone()),
        );
        let mut receipt = Receipt::new(Kind::Force, &temp.name, 1);
        receipt.isolation(Ok(report));
        store.append(&receipt).unwrap();
        r
    };
    let first = isolate_one(&c);
    let active = || temp.vault().list(&temp.roots).unwrap().0;
    assert_eq!(
        receipts::links(&store.read().unwrap(), &active()),
        [Some(0)]
    );
    // Force a real collision and confirm a failed recovery remains linked.
    fs::create_dir(temp.folder()).unwrap();
    let blocked = finish_in(active(), false, &vault, &temp.roots);
    assert_eq!(blocked.successes, 0);
    store.resolve(&blocked, false).unwrap();
    assert_eq!(store.read().unwrap()[0].count(State::Isolated), 1);
    fs::remove_dir(temp.folder()).unwrap();
    let restored = finish_in(active(), false, &vault, &temp.roots);
    assert_eq!(restored.successes, 1);
    store.resolve(&restored, false).unwrap();
    assert_eq!(store.read().unwrap()[0].count(State::Restored), 1);
    c.stamp = c.target.inspect().unwrap();
    let second = isolate_one(&c);
    assert_ne!(first.id(), second.id());
    let history = store.read().unwrap();
    assert_eq!(receipts::links(&history, &[first, second]), [None, Some(0)]);
    let mut wrong = history.clone();
    wrong[0].lines[0].detail.push_str("-other");
    assert_eq!(receipts::links(&wrong, &active()), [None]);
    let purged = finish_in(active(), true, &vault, &temp.roots);
    assert_eq!(purged.successes, 1);
    store.resolve(&purged, true).unwrap();
    let history = store.read().unwrap();
    assert_eq!(history[0].count(State::Purged), 1);
    assert_eq!(history[1].count(State::Restored), 1);
    assert!(active().is_empty());
}

#[test]
fn changed_source_foreign_backup_and_damaged_receipt_are_rejected() {
    let temp = Temp::new();
    let c = temp.data();
    let v = temp.vault();
    let other = temp.root.join("previous");
    fs::rename(temp.folder(), &other).unwrap();
    fs::create_dir(temp.folder()).unwrap();
    assert!(Record::isolate(&c, &v, &temp.roots).is_err());
    assert!(v.list(&temp.roots).unwrap().0.is_empty());
    let r = Record::isolate(
        &Candidate {
            stamp: c.target.inspect().unwrap(),
            ..c
        },
        &v,
        &temp.roots,
    )
    .unwrap();
    let backup = temp.folder().with_file_name(&r.id);
    fs::rename(&backup, temp.folder()).unwrap();
    fs::create_dir(&backup).unwrap();
    assert!(r.finish(&v, &temp.roots, true).is_err());
    assert!(backup.exists());
    let receipt = temp
        .root
        .join("Data")
        .join("Recovery")
        .join(format!("{}.undo", r.id));
    fs::write(receipt, b"broken").unwrap();
    assert!(r.finish(&v, &temp.roots, false).is_err());
    let (records, skipped) = v.list(&temp.roots).unwrap();
    assert!(records.is_empty());
    assert_eq!(skipped, 1);
}
#[test]
fn rules_reject_broad_or_shared_targets() {
    let temp = Temp::new();
    let mut e = temp.app();
    let root = &temp.roots.folders[0].0;
    for name in [
        "..",
        "Windows",
        "WINDOWS",
        "Microsoft",
        "packages",
        "Program Files",
        "Common Files",
        "backup:stream",
        "..\\bad",
        "test.",
        "Start Menu",
        "Temp",
        "AUX.log",
        "foo/bar",
        "my~1",
        "FoxUninstaller",
        "abc\u{202e}def",
    ] {
        assert!(!temp.roots.valid_folder(&root.join(name)), "{name}");
    }
    assert!(
        !temp
            .roots
            .valid_folder(Path::new(r"\\host\share\Tools\FoxTool"))
    );
    assert!(
        !temp
            .roots
            .valid_folder(Path::new(r"C:\Users\Public\Documents\FoxTool"))
    );
    assert!(!temp.roots.valid_folder(Path::new(r"C:\Apps\foo\..\Other")));
    let mut other = fixture("OtherTest", "", "", None, true);
    other.location = Some(temp.folder().join("nested"));
    let guard = Guard::new([&other].into_iter());
    assert!(
        !temp
            .roots
            .targets(&e, true, &guard)
            .contains(&Target::Folder(temp.folder()))
    );
    other.location = None;
    other.name = format!("{} (x64)", e.name);
    let guard = Guard::new([&other].into_iter());
    assert!(
        temp.roots
            .targets(&e, true, &guard)
            .iter()
            .all(Target::registration)
    );
    e.installer = true;
    assert!(temp.roots.targets(&e, true, &guard).is_empty());
    e.installer = false;
    e.command = "msiexec.exe /i bad".into();
    assert!(!supports_force(&e));
    e.command.clear();
    e.component = true;
    assert!(!supports_force(&e));
    assert!(!is_isolated(".FoxUndo-"));
    assert!(!is_isolated(".FoxUndo-1234567890123456789012345678901\\"));
}

pub(crate) struct TestKey(String);
pub(crate) fn test_settings_key() -> (String, TestKey) {
    let path = format!(
        r"Software\FoxFixture{}",
        new_id().unwrap().trim_start_matches(PREFIX)
    );
    let guard = TestKey::create(path.clone(), &[]);
    (path, guard)
}

pub(crate) fn fake_uninstaller(fail: bool) -> (Entry, TestKey) {
    let name = format!("FoxFixture{}", new_id().unwrap().trim_start_matches(PREFIX));
    let mut e = fixture(&name, "", "", None, true);
    e.source.view = KEY_WOW64_64KEY;
    e.date.clear();
    let exe = std::env::current_exe().unwrap();
    let code = if fail { 73 } else { 0 };
    e.command = format!(
        r#""{}" --exact native::tests::child_probe --skip "probe signal {code}""#,
        exe.display()
    );
    let key = TestKey::create(
        format!(r"{}\{name}", registry::ROOT),
        &[
            ("DisplayName", name),
            ("UninstallString", e.command.clone()),
        ],
    );
    assert!(registry::unchanged(&e));
    (e, key)
}
impl TestKey {
    fn create(path: String, values: &[(&str, String)]) -> Self {
        assert!(path.contains("FoxFixture"));
        unsafe {
            let mut key = null_mut();
            let mut kind = 0;
            let rc = RegCreateKeyExW(
                HKEY_CURRENT_USER,
                wide(&path).as_ptr(),
                0,
                null(),
                REG_OPTION_VOLATILE,
                KEY_ALL_ACCESS | KEY_WOW64_64KEY,
                null(),
                &mut key,
                &mut kind,
            );
            assert_eq!(rc, 0);
            assert_eq!(kind, REG_CREATED_NEW_KEY);
            for (name, value) in values {
                let value = wide(value);
                assert_eq!(
                    RegSetValueExW(
                        key,
                        wide(name).as_ptr(),
                        0,
                        REG_SZ,
                        value.as_ptr().cast(),
                        (value.len() * 2) as u32
                    ),
                    0
                );
            }
            RegCloseKey(key);
        }
        Self(path)
    }
}
impl Drop for TestKey {
    fn drop(&mut self) {
        assert!(self.0.contains("FoxFixture"));
        unsafe {
            RegDeleteTreeW(HKEY_CURRENT_USER, wide(&self.0).as_ptr());
        }
    }
}
#[test]
fn force_and_recovery_against_synthetic_uninstall_registration() {
    let temp = Temp::new();
    let app = temp.app();
    let _ = temp.data();
    let _reg = TestKey::create(
        format!(r"{}\{}", registry::ROOT, app.name),
        &[
            ("DisplayName", app.name.clone()),
            ("InstallLocation", temp.folder().display().to_string()),
        ],
    );
    let _prefs = TestKey::create(
        format!(r"Software\{}", app.name),
        &[("Client", "Example".into())],
    );
    let _child = TestKey::create(format!(r"Software\{}\Sub", app.name), &[]);
    assert!(registry::unchanged(&app));
    let preview = discover(std::slice::from_ref(&app), Mode::Preview, &temp.roots, &[]);
    assert_eq!(preview.items.len(), 2);
    assert!(isolate(preview.items, Mode::Preview, &KeepList::default(), &[]).is_err());
    assert!(
        discover(std::slice::from_ref(&app), Mode::After, &temp.roots, &[])
            .items
            .is_empty()
    );
    let scan = discover(std::slice::from_ref(&app), Mode::Force, &temp.roots, &[]);
    assert_eq!(scan.items.len(), 3);
    let v = temp.vault();
    // Even an outdated selection submitted directly to the write boundary cannot
    // rename a kept directory, its preferences, or hide the registration on failure.
    let mut keep = KeepList::default();
    for candidate in &scan.items {
        if let Some(path) = candidate.keep_path() {
            keep.add(path);
        }
    }
    assert_eq!(keep.paths().len(), 2);
    let kept = isolate_in(
        scan.items.clone(),
        Mode::Force,
        std::slice::from_ref(&app),
        &temp.roots,
        &v,
        &keep,
        &[],
    )
    .unwrap();
    assert_eq!(kept.successes, 0);
    assert!(registry::unchanged(&app) && temp.folder().exists());
    assert!(v.list(&temp.roots).unwrap().0.is_empty());
    let report = isolate_in(
        scan.items,
        Mode::Force,
        std::slice::from_ref(&app),
        &temp.roots,
        &v,
        &KeepList::default(),
        &[],
    )
    .unwrap();
    assert_eq!(report.successes, 3, "{:?}", report.rows);
    let store = crate::receipts::Store::default();
    let mut receipt =
        crate::receipts::Receipt::for_scan(Mode::Force, std::slice::from_ref(&app)).unwrap();
    receipt.isolation(Ok(report));
    let history = store.append(&receipt).unwrap();
    assert!(registry::absent(&app.source));
    assert!(!temp.folder().exists());
    let (rows, skipped) = v.list(&temp.roots).unwrap();
    assert_eq!((rows.len(), skipped), (3, 0));
    assert_eq!(crate::receipts::links(&history, &rows), [Some(0); 3]);
    store.clear().unwrap();
    assert!(store.read().unwrap().is_empty());
    assert_eq!(v.list(&temp.roots).unwrap().0.len(), 3);
    for r in rows {
        r.finish(&v, &temp.roots, false).unwrap()
    }
    assert!(registry::unchanged(&app));
    assert!(temp.folder().is_dir());
    drop(_reg);
    let scan = discover(std::slice::from_ref(&app), Mode::After, &temp.roots, &[]);
    assert_eq!(scan.items.len(), 2);
    let kept = isolate_in(
        scan.items.clone(),
        Mode::After,
        std::slice::from_ref(&app),
        &temp.roots,
        &v,
        &keep,
        &[],
    )
    .unwrap();
    assert_eq!(kept.successes, 0);
    assert!(temp.folder().exists() && v.list(&temp.roots).unwrap().0.is_empty());
    let r = isolate_in(
        scan.items,
        Mode::After,
        &[app],
        &temp.roots,
        &v,
        &KeepList::default(),
        &[],
    )
    .unwrap();
    assert_eq!(r.successes, 2, "{:?}", r.rows);
    for r in v.list(&temp.roots).unwrap().0 {
        r.finish(&v, &temp.roots, true).unwrap()
    }
    assert!(v.list(&temp.roots).unwrap().0.is_empty());
}

#[test]
fn shared_directory_stays_excluded_after_both_registrations_disappear() {
    let temp = Temp::new();
    let stale = temp.data();
    let app = temp.app();
    let mut other = app.clone();
    other.name.push_str(" Plugin");
    other.source.key = other.name.clone();
    other.location = Some(temp.folder().join("Plugin"));
    let before = [app, other];
    assert!(before.iter().all(|e| registry::absent(&e.source)));
    // Recovery after a batch, then a rescan of just one removed entry.
    for removed in [&before[..], &before[..1]] {
        let scan = discover(removed, Mode::After, &temp.roots, &before);
        assert!(scan.items.is_empty());
        assert!(scan.shared[0].1.reason.contains("Plugin"));
    }
    let vault = temp.vault();
    let result = isolate_in(
        vec![stale],
        Mode::After,
        &before[..1],
        &temp.roots,
        &vault,
        &KeepList::default(),
        &before,
    )
    .unwrap();
    assert_eq!(result.successes, 0);
    assert!(temp.folder().exists() && vault.list(&temp.roots).unwrap().0.is_empty());
}

// Optional read-only integration check. Output is aggregate only: no application names or paths.
#[test]
#[ignore = "checks a full Windows desktop profile"]
fn desktop_scan_coverage() {
    let live = registry::enumerate();
    let entries: Vec<_> = live
        .items
        .into_iter()
        .map(|i| i.data)
        .filter(|e| !e.component)
        .collect();
    let roots = Roots::system();
    let all = registry::enumerate();
    let guard = Guard::new(all.items.iter().map(|i| &i.data));
    let mut counts = [0; 6];
    for e in &entries {
        let Some(loc) = &e.location else { continue };
        counts[0] += 1;
        if crate::command::local_drive(loc) && loc.is_dir() {
            counts[1] += 1;
        }
        let norm = PathBuf::from(
            loc.to_string_lossy()
                .replace('/', "\\")
                .trim_end_matches('\\'),
        );
        if !roots.valid_folder(&norm) {
            continue;
        }
        counts[2] += 1;
        let t = Target::Folder(norm);
        if !roots.targets(e, false, &Guard::default()).contains(&t) {
            continue;
        }
        counts[3] += 1;
        if !roots.targets(e, false, &guard).contains(&t) {
            continue;
        }
        counts[4] += 1;
        if t.inspect().is_ok() {
            counts[5] += 1;
        }
    }
    println!(
        "InstallLocation coverage (declared, present, permitted path, name match, nonshared, accessible): {counts:?}"
    );
    let started = std::time::Instant::now();
    let scan = scan(&entries, Mode::Preview, &entries);
    let apps: HashSet<_> = scan.items.iter().map(|c| c.entry.source.clone()).collect();
    let folders = scan
        .items
        .iter()
        .filter(|c| matches!(c.target, Target::Folder(_)))
        .count();
    assert!(scan.items.iter().all(|c| !c.target.registration()));
    println!(
        "Desktop scan: {} visible, {} with candidates, {} directories, {} registry keys, {} shared, {} skipped. Duration {:?}.",
        entries.len(),
        apps.len(),
        folders,
        scan.items.len() - folders,
        scan.shared.len(),
        scan.skipped,
        started.elapsed()
    );
}

#[test]
fn a_locked_or_replaced_folder_keeps_the_uninstall_registration() {
    use std::os::windows::fs::OpenOptionsExt;
    use windows_sys::Win32::Storage::FileSystem::*;
    let temp = Temp::new();
    let app = temp.app();
    let _ = temp.data();
    let _reg = TestKey::create(
        format!(r"{}\{}", registry::ROOT, app.name),
        &[
            ("DisplayName", app.name.clone()),
            ("InstallLocation", temp.folder().display().to_string()),
        ],
    );
    let vault = temp.vault();
    let selected = std::slice::from_ref(&app);
    let scan = discover(selected, Mode::Force, &temp.roots, &[]);
    assert_eq!(scan.items.len(), 2);
    let lock = fs::File::options()
        .access_mode(FILE_LIST_DIRECTORY | FILE_READ_ATTRIBUTES)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
        .open(temp.folder())
        .unwrap();
    let locked = isolate_in(
        scan.items.clone(),
        Mode::Force,
        selected,
        &temp.roots,
        &vault,
        &KeepList::default(),
        &[],
    )
    .unwrap();
    if locked.successes != 0 {
        drop(lock);
        for r in vault.list(&temp.roots).unwrap().0 {
            let _ = r.finish(&vault, &temp.roots, false);
        }
        panic!("a locked directory was moved: {:?}", locked.rows);
    }
    assert!(registry::unchanged(&app));
    drop(lock);
    fs::rename(temp.folder(), temp.root.join("moved")).unwrap();
    fs::create_dir(temp.folder()).unwrap();
    let changed = isolate_in(
        scan.items,
        Mode::Force,
        selected,
        &temp.roots,
        &vault,
        &KeepList::default(),
        &[],
    )
    .unwrap();
    assert_eq!(changed.successes, 0);
    assert!(registry::unchanged(&app));
    assert!(temp.folder().is_dir());
    assert!(vault.list(&temp.roots).unwrap().0.is_empty());
}

#[test]
fn registry_restore_refuses_a_new_installation_with_the_same_name() {
    let temp = Temp::new();
    let app = temp.app();
    let path = format!(r"{}\{}", registry::ROOT, app.name);
    let _original = TestKey::create(
        path.clone(),
        &[
            ("DisplayName", app.name.clone()),
            ("InstallLocation", temp.folder().display().to_string()),
        ],
    );
    let scan = discover(std::slice::from_ref(&app), Mode::Force, &temp.roots, &[]);
    assert_eq!(scan.items.len(), 1);
    let v = temp.vault();
    let r = Record::isolate(&scan.items[0], &v, &temp.roots).unwrap();
    assert!(registry::absent(&app.source));
    let new = TestKey::create(path, &[("DisplayName", format!("{} New", app.name))]);
    assert!(r.finish(&v, &temp.roots, false).is_err());
    assert!(!registry::absent(&app.source) && !registry::unchanged(&app));
    assert_eq!(v.list(&temp.roots).unwrap().0.len(), 1);
    drop(new);
    r.finish(&v, &temp.roots, false).unwrap();
    assert!(registry::unchanged(&app));
}

#[test]
fn a_different_install_folder_needs_a_matching_binary_parent() {
    let temp = Temp::new();
    let mut app = temp.app();
    let declared = temp.folder();
    app.name = "Example Product 5.2".into();
    let target = Target::Folder(declared.clone());
    let guard = Guard::default();
    assert!(!temp.roots.targets(&app, false, &guard).contains(&target));
    app.icon = declared.join("application.exe").display().to_string();
    assert!(temp.roots.targets(&app, false, &guard).contains(&target));
    app.icon.clear();
    app.command = format!(r#""{}" /remove"#, declared.join("uninstall.exe").display());
    assert!(temp.roots.targets(&app, false, &guard).contains(&target));
    app.command = format!(
        r#""{}""#,
        declared
            .with_file_name("another")
            .join("uninstall.exe")
            .display()
    );
    assert!(!temp.roots.targets(&app, false, &guard).contains(&target));
    app.location = Some(temp.root.join("Documents"));
    app.icon = temp
        .root
        .join("Documents")
        .join("app.exe")
        .display()
        .to_string();
    assert!(
        !temp
            .roots
            .targets(&app, false, &guard)
            .contains(&Target::Folder(app.location.clone().unwrap()))
    );
}

#[test]
fn refuse_linked_candidates_and_never_purge_through_a_directory_link() {
    use std::os::windows::{fs::symlink_dir, process::CommandExt};
    let temp = Temp::new();
    let app = temp.app();
    let external = temp.root.join("separate");
    let link = temp.folder();
    fs::create_dir(&external).unwrap();
    fs::write(external.join("keep.txt"), b"keep").unwrap();
    // When Windows developer mode is off, create an NTFS junction only between the two fixtures.
    let make_link = |path: &Path| {
        if symlink_dir(&external, path).is_err() {
            let exe = PathBuf::from(std::env::var_os("SystemRoot").unwrap())
                .join(r"System32\WindowsPowerShell\v1.0\powershell.exe");
            let output=std::process::Command::new(exe).creation_flags(0x08000000)
                .args(["-NoProfile","-NonInteractive","-Command",
                    "New-Item -ItemType Junction -Path $env:FOX_TEST_LINK -Target $env:FOX_TEST_TARGET -ErrorAction Stop | Out-Null"])
                .env("FOX_TEST_LINK",path).env("FOX_TEST_TARGET",&external).output().unwrap();
            assert!(
                output.status.success(),
                "{}",
                String::from_utf8_lossy(&output.stderr)
            );
        }
    };
    make_link(&link);
    assert!(files::inspect(&link).is_err());
    assert!(files::inspect(&link.join("child")).is_err());
    fs::remove_dir(&link).unwrap();
    let _ = temp.data();
    make_link(&link.join("subdir").join("nested-link"));
    let size = estimate::measure(&link, &files::inspect(&link).unwrap(), &|| false).unwrap();
    assert_eq!((size.bytes, size.complete), (6, false));
    let target = Target::Folder(link);
    let c = Candidate {
        entry: app,
        stamp: target.inspect().unwrap(),
        target,
    };
    let v = temp.vault();
    let r = Record::isolate(&c, &v, &temp.roots).unwrap();
    r.finish(&v, &temp.roots, true).unwrap();
    assert_eq!(fs::read(external.join("keep.txt")).unwrap(), b"keep");
}

#[test]
fn an_ancestor_cannot_be_renamed_until_pins_are_released() {
    let temp = Temp::new();
    let _ = temp.data();
    let apps = temp.folder().parent().unwrap().to_path_buf();
    let other = temp.root.join("Replaced");
    let pins = files::parents(&temp.folder()).unwrap();
    assert!(
        fs::rename(&apps, &other).is_err(),
        "open directory allowed an ancestor swap"
    );
    drop(pins);
    fs::rename(&apps, &other).unwrap();
    assert!(other.exists() && !apps.exists());
}
