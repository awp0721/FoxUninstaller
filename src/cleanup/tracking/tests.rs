use super::*;

#[test]
#[ignore = "read-only snapshots of live installation locations"]
fn live_inventory() {
    let (a, apps) = inventory::capture(&Roots::system()).unwrap();
    let mut counts = BTreeMap::new();
    for r in a.rows.values() {
        *counts.entry(&r.kind).or_insert(0) += 1;
    }
    println!("apps={} counts={counts:?} gaps={:?}", apps.len(), a.gaps);
    assert!(a.rows.len() > apps.len());
    let (b, after) = inventory::capture(&Roots::system()).unwrap();
    let mut diff = difference(&a, &b);
    diff.attribute(&a, &b, &after, &Roots::system());
    let mut counts = BTreeMap::new();
    for c in &diff.changes {
        *counts.entry((&c.kind, &c.state)).or_insert(0) += 1;
    }
    println!("changes={counts:?} gaps={:?}", b.gaps);
    assert!(!diff.changes.iter().any(Change::matched));
    let book = Book {
        pending: Some(a),
        history: vec![diff],
        ..Default::default()
    };
    store::test_round_trip(&book);
}

use crate::{
    catalog::fixture,
    cleanup::{self, TestKey, lookup::shortcut::tests::link},
};
use std::{fs, path::PathBuf, slice::from_ref};

struct Temp(PathBuf);
impl Drop for Temp {
    fn drop(&mut self) {
        assert_eq!(
            self.0.parent(),
            Some(std::env::current_dir().unwrap().join("target").as_path())
        );
        assert!(
            self.0
                .file_name()
                .unwrap()
                .to_str()
                .unwrap()
                .starts_with("FoxFixture")
        );
        fs::remove_dir_all(&self.0).unwrap()
    }
}

#[test]
#[ignore = "two inventories and a private volatile software fixture, no installed application is run"]
fn installation_to_uninstall_and_restore() {
    let name = format!(
        "FoxFixture{}",
        cleanup::new_id()
            .unwrap()
            .trim_start_matches(cleanup::PREFIX)
    );
    let base = std::env::current_dir().unwrap().join("target").join(&name);
    fs::create_dir(&base).unwrap();
    let _temp = Temp(base.clone());
    let mut roots = Roots::system();
    let desktop = base.join("Desktop");
    let programs = base.join("Apps");
    fs::create_dir(&desktop).unwrap();
    fs::create_dir(&programs).unwrap();
    roots.program_files[0] = programs.clone();
    roots
        .shortcuts
        .iter_mut()
        .find(|s| s.user && !s.menu)
        .unwrap()
        .dir = desktop.clone();
    let (before, _) = inventory::capture(&roots).unwrap();
    let home = programs.join(&name);
    fs::create_dir(&home).unwrap();
    let exe = home.join(format!("{name}.exe"));
    let remove = home.join("Uninstall.exe");
    let path = desktop.join(format!("{name}.lnk"));
    fs::write(&exe, b"inert product").unwrap();
    fs::write(&remove, b"inert uninstaller").unwrap();
    let bytes = link(exe.to_str().unwrap(), "", true);
    fs::write(&path, &bytes).unwrap();
    let registration = TestKey::create(
        format!(r"{}\{name}", registry::ROOT),
        &[
            ("DisplayName", name.clone()),
            ("Publisher", "Fixture Lab".into()),
            ("DisplayVersion", "1.0".into()),
            ("InstallLocation", home.display().to_string()),
            ("DisplayIcon", exe.display().to_string()),
            ("UninstallString", format!("\"{}\"", remove.display())),
        ],
    );
    let (after, apps) = inventory::capture(&roots).unwrap();
    let app = apps.iter().find(|a| a.name == name).unwrap();
    let mut session = difference(&before, &after);
    session.attribute(&before, &after, &apps, &roots);
    let matched = session
        .changes
        .iter()
        .filter(|v| v.matched())
        .collect::<Vec<_>>();
    println!(
        "binding count={} decision={} gaps={:?} registrations={} keys={}",
        matched.len(),
        session.decision,
        session.issues,
        session.changes.iter().filter(|v| v.kind == APP).count(),
        session
            .changes
            .iter()
            .filter(|v| v.kind == inventory::RAW)
            .count()
    );
    assert_eq!(matched.len(), 1);
    assert_eq!(matched[0].address, path.display().to_string());
    let book = Book {
        history: vec![session],
        ..Default::default()
    };
    store::test_round_trip(&book);
    let one = from_ref(app);
    let mut pre = cleanup::inspect(one, Mode::Preview, &roots, &apps, true);
    Evidence::review(&mut pre, one, Mode::Preview, Ok(book));
    assert_eq!(pre.items.len(), 1);
    assert!(pre.installation_basis(&pre.items[0]).is_some());
    let baseline = cleanup::analysis::baseline(one, &pre);
    drop(registration);
    fs::remove_file(&exe).unwrap();
    fs::remove_file(&remove).unwrap();
    fs::remove_dir(&home).unwrap();
    let post = || {
        let mut s = cleanup::inspect(one, Mode::After, &roots, &apps, true);
        baseline.check_links(&mut s);
        s
    };
    let result = post();
    assert_eq!(result.items.len(), 1);
    let vault = cleanup::Vault::open(&base.join("Private").join("Recovery"), true).unwrap();
    let entries = result.items.clone();
    let report = cleanup::isolate_checked(
        entries,
        Mode::After,
        one,
        (&roots, &vault),
        &cleanup::KeepList::default(),
        &apps,
        Some(&baseline),
    )
    .unwrap();
    assert_eq!(report.successes, 1);
    assert!(!path.exists());
    let mut records = vault.list(&roots).unwrap().0;
    assert_eq!(records.len(), 1);
    records.remove(0).finish(&vault, &roots, false).unwrap();
    assert_eq!(fs::read(&path).unwrap(), bytes);
    // Even identical bytes at a reused path must fail the original stamp.
    fs::rename(&path, base.join("old.lnk")).unwrap();
    fs::write(&path, &bytes).unwrap();
    let later = post();
    assert!(later.items.is_empty());
    assert!(
        later
            .deep
            .findings
            .iter()
            .any(|v| v.protected && v.address == path.display().to_string())
    );
}

fn row(s: &mut Snapshot, kind: &str, address: &str, input: &str) {
    s.rows.insert(
        address.to_lowercase(),
        Row {
            kind: kind.into(),
            address: address.into(),
            stamp: fingerprint(input),
            summary: "测试".into(),
        },
    );
}

fn sample() -> Entry {
    let mut e = fixture("Harbor Studio", "North Lab", "1", None, true);
    e.location = Some(r"E:\Apps\Harbor Studio".into());
    e.source.view = windows_sys::Win32::System::Registry::KEY_WOW64_64KEY;
    e
}

#[test]
fn compare_tracks_new_changed_missing_and_unreadable_without_persisting_raw_data() {
    let mut old = Snapshot::default();
    let mut now = Snapshot::default();
    row(&mut old, START, "old", "--pass sample-secret");
    row(&mut now, START, "old", "--pass changed-secret");
    row(&mut old, PROGRAM, "gone", "before");
    row(&mut now, SERVICE, "added", "service config");
    row(&mut now, LINK, "denied", "shortcut");
    old.gaps.insert(LINK.into());
    for s in [&mut old, &mut now] {
        row(s, TASK, "same", "<Xml>do not persist</Xml>")
    }
    let d = difference(&old, &now);
    assert_eq!(d.changes.len(), 4);
    for (id, state) in [
        ("old", CHANGED),
        ("gone", REMOVED),
        ("added", ADDED),
        ("denied", UNKNOWN),
    ] {
        let c = d.changes.iter().find(|c| c.address == id).unwrap();
        assert_eq!(c.state, state);
        assert!(!c.matched() && !c.before.contains("secret") && !c.after.contains("secret"));
    }
}

#[test]
fn exclusive_requires_one_new_registration_a_new_root_and_no_other_owner() {
    let a = sample();
    let mut other = fixture("Other App", "Other Lab", "2", None, false);
    let mut after = Snapshot::default();
    let before = Snapshot::default();
    let path = source(&a.source);
    row(&mut after, APP, &path, "installed");
    row(
        &mut after,
        inventory::RAW,
        &format!("登记键 {path}"),
        "marker",
    );
    row(
        &mut after,
        DIRECTORY,
        a.location.as_ref().unwrap().to_str().unwrap(),
        "folder",
    );
    let session = difference(&before, &after);
    assert_eq!(ownership::exclusive(&session, from_ref(&a)), Some(&a));
    other.location = Some(a.location.as_ref().unwrap().join("tools"));
    assert!(ownership::exclusive(&session, &[a.clone(), other.clone()]).is_none());
    let mut old = Snapshot::default();
    row(
        &mut old,
        DIRECTORY,
        a.location.as_ref().unwrap().to_str().unwrap(),
        "existing",
    );
    assert!(ownership::exclusive(&difference(&old, &after), from_ref(&a)).is_none());
    let mut old = Snapshot::default();
    row(&mut old, APP, &path, "old version");
    assert!(ownership::exclusive(&difference(&old, &after), from_ref(&a)).is_none());
    old.gaps.insert(APP.into());
    assert!(ownership::exclusive(&difference(&old, &after), from_ref(&a)).is_none());
    row(
        &mut after,
        APP,
        &source(&other.source),
        "parallel installer",
    );
    assert!(ownership::exclusive(&difference(&before, &after), from_ref(&a)).is_none());
}

#[test]
fn unfinished_or_damaged_tracking_keeps_ordinary_matches_readonly() {
    let app = sample();
    let c = Candidate {
        entry: app.clone(),
        target: Target::Folder(app.location.clone().unwrap()),
        stamp: cleanup::Stamp {
            identity: "fixture".into(),
            revision: 1,
        },
    };
    for book in [
        Err("invalid".into()),
        Ok(Book {
            pending: Some(Snapshot::default()),
            ..Default::default()
        }),
    ] {
        let mut s = Scan {
            items: vec![c.clone()],
            ..Default::default()
        };
        Evidence::review(&mut s, from_ref(&app), Mode::Force, book);
        assert!(s.items.is_empty() && s.deep.findings[0].protected);
    }
    let mut s = Scan {
        items: vec![c],
        ..Default::default()
    };
    Evidence::review(&mut s, from_ref(&app), Mode::Preview, Ok(Book::default()));
    assert_eq!(s.items.len(), 1);
    assert!(s.installation_basis(&s.items[0]).is_none());
}

#[test]
fn new_subfolder_coverage_never_backdates_an_install() {
    let mut before = Snapshot::default();
    let mut after = Snapshot::default();
    row(&mut after, "扫描范围", inventory::COVERAGE, "v1");
    row(
        &mut after,
        inventory::CHILD,
        r"C:\Profiles\Acme\Logs",
        "stamp",
    );
    let status = |s: &Snapshot| {
        difference(s, &after)
            .changes
            .into_iter()
            .find(|v| v.kind == inventory::CHILD)
            .unwrap()
            .state
    };
    assert_eq!(status(&before), UNKNOWN);
    row(&mut before, "扫描范围", inventory::COVERAGE, "v1");
    assert_eq!(status(&before), ADDED);
    row(&mut before, "数据目录", r"C:\Profiles\Acme", "");
    before
        .rows
        .get_mut(r"c:\profiles\acme")
        .unwrap()
        .stamp
        .clear();
    assert_eq!(status(&before), UNKNOWN);
    before.rows.remove(r"c:\profiles\acme");
    before.gaps.insert(inventory::CHILD.into());
    assert_eq!(status(&before), UNKNOWN);
}
