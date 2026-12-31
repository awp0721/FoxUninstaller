//! Tests of the passive observations and permission boundaries.

use super::*;
use crate::{
    catalog::fixture,
    cleanup::{self, KeepList, Mode, Record, Vault, analysis, lookup::shortcut::tests::link},
};
use std::fs;
use windows_sys::Win32::System::Registry::KEY_WOW64_64KEY;

struct Temp(PathBuf);
impl Temp {
    fn new() -> Self {
        let p = std::env::current_dir()
            .unwrap()
            .join("target")
            .join(format!("FoxFixture{}", cleanup::new_id().unwrap()));
        fs::create_dir(&p).unwrap();
        Self(p)
    }
}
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

fn setup(root: &Path) -> (Roots, Proof) {
    let folder = root.join("HarborStudio");
    let menu = root.join("Programs");
    let group = menu.join("HarborStudio");
    fs::create_dir(&folder).unwrap();
    fs::create_dir_all(&group).unwrap();
    let main = folder.join("Harbor.exe");
    let remover = folder.join("Uninstall.exe");
    let path = group.join("Harbor Studio Editor.lnk");
    fs::write(&main, b"test program").unwrap();
    fs::write(&remover, b"test remover").unwrap();
    let mut entry = fixture("Harbor Studio 3.1", "Harbor LLC", "3.1", None, true);
    entry.source.key = root.file_name().unwrap().to_str().unwrap().to_owned();
    entry.source.view = KEY_WOW64_64KEY;
    entry.command = format!("\"{}\"", remover.display());
    entry.location = Some(folder.clone());
    entry.icon = main.display().to_string();
    fs::write(&path, link(&entry.icon, "", true)).unwrap();
    let (stamp, direct) = files::shortcut(&path).unwrap();
    let seen = Observation {
        owner: entry.source.clone(),
        path,
        direct,
        stamp,
    };
    let roots = Roots {
        shortcuts: vec![rules::ShortcutRoot {
            dir: menu,
            menu: true,
            user: true,
        }],
        ..Default::default()
    };
    (
        roots,
        Proof {
            entry,
            seen,
            main,
            remover: Some(remover),
            alternate: None,
            root_volume: None,
            home: files::inspect(&folder).unwrap(),
            basis: "测试程序、菜单和发布者一致。",
        },
    )
}

fn scan(p: &Proof) -> Scan {
    let mut scan = Scan::default();
    let address = p.seen.path.display().to_string();
    scan.deep
        .links
        .seen
        .insert(address.to_lowercase(), p.seen.clone());
    scan.deep.findings.push(Finding {
        source: p.entry.source.clone(),
        app: p.entry.name.clone(),
        kind: Kind::Shortcut,
        address,
        additional: vec!["second.lnk".into()],
        protected: false,
        reason: "仅供核对".into(),
        reference: Some(super::super::Reference {
            target: rules::reference_path(&p.main),
            common: "指向原程序".into(),
            limits: vec!["首处限制", "第二处限制"],
        }),
    });
    scan
}

fn before(p: &Proof) -> Scan {
    let mut first = scan(p);
    first
        .deep
        .links
        .proofs
        .links
        .insert(rules::lower(&p.seen.path), p.clone());
    first
        .deep
        .links
        .annotate(&mut first.deep.findings, &first.items, &Roots::default());
    first
}

#[test]
fn a_session_proof_cannot_be_used_for_a_changed_or_protected_link() {
    let temp = Temp::new();
    let (roots, p) = setup(&temp.0);
    let mut first = before(&p);
    let saved = analysis::baseline(std::slice::from_ref(&p.entry), &first);
    let mut unchanged = scan(&p);
    saved.check_links(&mut unchanged);
    assert!(unchanged.items.is_empty());
    fs::remove_file(&p.main).unwrap();
    saved.check_links(&mut unchanged);
    assert!(unchanged.items.is_empty());
    fs::remove_file(p.remover.as_ref().unwrap()).unwrap();
    let mut other = p.entry.clone();
    other.source.key.push('2');
    assert!(!p.clear(&Guard::new([&p.entry, &other].into_iter())));
    for index in 0..8 {
        let mut test = scan(&p);
        let seen = test.deep.links.seen.values_mut().next().unwrap();
        match index {
            0 => seen.stamp.revision += 1,
            1 => seen.stamp.identity.push('0'),
            2 => seen.direct = p.remover.clone().unwrap(),
            3 => seen.owner = other.source.clone(),
            4 => test.deep.findings[0].protected = true,
            5 => test.deep.truncated = true,
            6 => test.skipped = 1,
            _ => test.deep.findings[0].source = other.source.clone(),
        }
        saved.check_links(&mut test);
        assert!(test.items.is_empty(), "case {index}");
    }
    first.deep.findings[0].protected = true;
    first
        .deep
        .links
        .annotate(&mut first.deep.findings, &first.items, &Roots::default());
    assert!(first.deep.links.proofs.links.is_empty());
    let mut now = scan(&p);
    saved.check_links(&mut now);
    assert_eq!(now.items.len(), 1);
    let c = now.items.remove(0);
    assert_eq!(now.deep.findings[0].address, "second.lnk");
    assert!(now.deep.findings[0].reason.contains("第二处限制"));
    assert!(!now.deep.findings[0].reason.contains("首处限制"));
    assert_eq!(now.retired_basis(&c), Some(p.basis));
    let mut keep = KeepList::default();
    keep.add(c.keep_path().unwrap());
    assert!(c.kept(&keep));
    assert!(!c.evidence().contains("test program"));
    assert!(c.review_detail().contains(&p.entry.icon));
    assert!(
        Record::isolate(
            &c,
            &Vault::open(&temp.0.join("Store"), true).unwrap(),
            &roots
        )
        .is_err()
    );
    let dir = p.main.parent().unwrap();
    fs::rename(dir, temp.0.join("Old")).unwrap();
    fs::create_dir(dir).unwrap();
    assert!(!p.absent());
}

#[test]
fn generic_uninstall_is_never_a_retired_link() {
    let temp = Temp::new();
    let (roots, p) = setup(&temp.0);
    let nested = p.seen.path.with_file_name("Uninstall.lnk");
    assert!(!roots.valid_shortcut(&nested, true));
    let root = &roots.shortcuts[0].dir;
    let mut wrong = p.candidate().unwrap();
    if let Target::Retired(ref mut link) = wrong.target {
        link.path = root.join("Uninstall.lnk");
        assert!(!link.valid(&roots));
    }
}

#[test]
fn retired_link_reopens_from_journal_and_never_replaces_a_live_entry() {
    let temp = Temp::new();
    let (roots, p) = setup(&temp.0);
    let before = analysis::baseline(std::slice::from_ref(&p.entry), &before(&p));
    fs::remove_file(&p.main).unwrap();
    fs::remove_file(p.remover.as_ref().unwrap()).unwrap();
    let mut now = scan(&p);
    before.check_links(&mut now);
    let c = &now.items[0];
    let store = temp.0.join("Journal").join("Recovery");
    let vault = Vault::open(&store, true).unwrap();
    for mode in [Mode::Preview, Mode::Force] {
        assert!(Record::isolate_when(c, &vault, &roots, Some(mode), Some(&before)).is_err());
    }
    assert!(Record::isolate_when(c, &vault, &roots, Some(Mode::After), None).is_err());
    let record = Record::isolate_when(c, &vault, &roots, Some(Mode::After), Some(&before)).unwrap();
    assert!(!p.seen.path.exists());
    let reopened = Vault::open(&store, false).unwrap();
    let (list, skipped) = reopened.list(&roots).unwrap();
    assert_eq!(skipped, 0);
    assert_eq!(list, [record]);
    fs::write(&p.main, b"new app").unwrap();
    assert!(list[0].finish(&reopened, &roots, false).is_err());
    fs::remove_file(&p.main).unwrap();
    fs::write(&p.seen.path, b"other link").unwrap();
    assert!(list[0].finish(&reopened, &roots, false).is_err());
    assert_eq!(fs::read(&p.seen.path).unwrap(), b"other link");
    fs::remove_file(&p.seen.path).unwrap();
    list[0].finish(&reopened, &roots, false).unwrap();
    assert_eq!(files::shortcut(&p.seen.path).unwrap().0, p.seen.stamp);
    assert!(reopened.list(&roots).unwrap().0.is_empty());
}

#[test]
fn registration_alternate_and_system_references_also_veto_moves() {
    let temp = Temp::new();
    let (_, mut p) = setup(&temp.0);
    let alternate = p.main.with_file_name("Harbor32.exe");
    p.alternate = Some(alternate.clone());
    let first = before(&p);
    assert!(first.deep.findings[0].reason.contains(p.basis));
    assert!(!first.deep.findings[0].reason.contains("首处限制"));
    let saved = analysis::baseline(std::slice::from_ref(&p.entry), &first);
    fs::remove_file(&p.main).unwrap();
    fs::remove_file(p.remover.as_ref().unwrap()).unwrap();
    fs::write(&alternate, b"live sibling").unwrap();
    let mut now = scan(&p);
    saved.check_links(&mut now);
    assert!(now.items.is_empty());
    assert!(now.deep.findings[0].reason.contains("继续保留"));
    fs::remove_file(&alternate).unwrap();
    now.deep
        .links
        .system_programs
        .insert(rules::reference_path(p.remover.as_ref().unwrap()));
    saved.check_links(&mut now);
    assert!(now.items.is_empty());
    now.deep.links.system_programs.clear();
    saved.check_links(&mut now);
    let c = &now.items[0];
    let guard = Guard::new(std::iter::empty());
    assert!(saved.link_ready(c, &guard));
    fs::write(p.remover.as_ref().unwrap(), b"reinstalled").unwrap();
    assert!(!saved.link_ready(c, &guard));
    assert!(p.seen.path.exists());
}

#[test]
#[ignore = "full system reference scans with temporary program and menu roots"]
fn fresh_scan_rechecks_retired_link_before_isolation() {
    let temp = Temp::new();
    let (roots, p) = setup(&temp.0);
    let apps = std::slice::from_ref(&p.entry);
    let baseline = analysis::baseline(apps, &before(&p));
    fs::remove_file(&p.main).unwrap();
    fs::remove_file(p.remover.as_ref().unwrap()).unwrap();
    fs::remove_dir(p.main.parent().unwrap()).unwrap();
    let mut now = cleanup::inspect(apps, Mode::After, &roots, apps, true);
    baseline.check_links(&mut now);
    let c = p.candidate().unwrap();
    assert!(
        now.items.contains(&c),
        "skipped={}, truncated={}, findings={:?}",
        now.skipped,
        now.deep.truncated,
        now.deep.findings
    );
    let vault = Vault::open(&temp.0.join("Journal").join("Recovery"), true).unwrap();
    let report = cleanup::isolate_checked(
        vec![c],
        Mode::After,
        apps,
        (&roots, &vault),
        &KeepList::default(),
        apps,
        Some(&baseline),
    )
    .unwrap();
    assert_eq!(report.successes, 1);
    assert!(!p.seen.path.exists());
    let list = vault.list(&roots).unwrap().0;
    assert_eq!(list.len(), 1);
    list[0].finish(&vault, &roots, false).unwrap();
    assert_eq!(files::shortcut(&p.seen.path).unwrap().0, p.seen.stamp);
}

// Construct only a typed preflight proof. The menu scan, file identities,
// link parsing, journal, replacement checks and recovery all use real files.
#[test]
fn manuals_require_a_verified_neighbor_and_only_the_original_empty_menu_can_move() {
    let tmp = Temp::new();
    let (mut roots, mut p) = setup(&tmp.0);
    let menu = roots.shortcuts[0].dir.clone();
    roots.folders.push((menu.clone(), true));
    let dir = menu.join("WinRAR");
    let home = tmp.0.join("WinRAR");
    fs::create_dir(&dir).unwrap();
    fs::create_dir(&home).unwrap();
    p.main = home.join("WinRAR.exe");
    p.remover = Some(home.join("uninstall.exe"));
    p.seen.path = dir.join("WinRAR 中文帮助.lnk");
    p.seen.direct = home.join("WinRAR.chm");
    p.entry.location = Some(home.clone());
    p.entry.icon = p.main.display().to_string();
    p.entry.command = format!("\"{}\"", p.remover.as_ref().unwrap().display());
    p.entry.date.clear();
    let reg = cleanup::TestKey::create(
        format!(r"{}\{}", registry::ROOT, p.entry.source.key),
        &[
            ("DisplayName", p.entry.name.clone()),
            ("Publisher", p.entry.publisher.clone()),
            ("DisplayVersion", p.entry.version.clone()),
            ("InstallLocation", home.display().to_string()),
            ("DisplayIcon", p.entry.icon.clone()),
            ("UninstallString", p.entry.command.clone()),
        ],
    );
    assert!(registry::unchanged(&p.entry));
    let main_link = dir.join("WinRAR.lnk");
    for f in [&p.main, p.remover.as_ref().unwrap(), &p.seen.direct] {
        fs::write(f, b"test files only").unwrap();
    }
    fs::write(
        &p.seen.path,
        link(p.seen.direct.to_str().unwrap(), "", true),
    )
    .unwrap();
    fs::write(&main_link, link(&p.entry.icon, "", true)).unwrap();
    p.seen.stamp = files::shortcut(&p.seen.path).unwrap().0;
    p.home = files::inspect(&home).unwrap();
    let primary = Candidate {
        entry: p.entry.clone(),
        target: Target::Shortcut(main_link.clone()),
        stamp: files::shortcut(&main_link).unwrap().0,
    };
    let id = rules::lower(&dir);
    let observe = || {
        let mut scan = Scan::default();
        scan.deep
            .links
            .menu_paths
            .insert(id.clone(), (p.entry.source.clone(), dir.clone()));
        scan.deep.findings.push(Finding {
            source: p.entry.source.clone(),
            app: p.entry.name.clone(),
            kind: Kind::Folder,
            address: dir.display().to_string(),
            additional: vec![],
            reason: String::new(),
            reference: None,
            protected: false,
        });
        scan
    };
    let capture = |items: &[Candidate]| {
        let mut s = observe();
        s.deep.findings.extend(scan(&p).deep.findings);
        s.deep
            .links
            .proofs
            .links
            .insert(rules::lower(&p.seen.path), p.clone());
        s.deep.links.annotate(&mut s.deep.findings, items, &roots);
        s.deep.links.proofs
    };
    let missing = capture(&[]);
    assert!(missing.links.is_empty() && missing.menus.is_empty());
    let items = std::slice::from_ref(&primary);
    let extra = dir.join("notes.txt");
    fs::write(&extra, b"private").unwrap();
    assert!(capture(items).menus.is_empty());
    fs::remove_file(&extra).unwrap();
    let saved = capture(items);
    assert_eq!(saved.links.len(), 1);
    assert!(saved.menus.contains_key(&id));
    drop(reg);
    for path in [&p.main, p.remover.as_ref().unwrap(), &main_link] {
        fs::remove_file(path).unwrap();
    }
    assert!(!p.absent(), "the original manual is still present");
    fs::remove_file(&p.seen.direct).unwrap();
    assert!(p.absent());
    let review = || {
        let mut s = observe();
        saved.recheck_menus(&mut s, &Guard::default(), &|_| true);
        s.items
    };
    assert!(review().is_empty(), "a shortcut remains");
    let vault = Vault::open(&tmp.0.join("Journal").join("Recovery"), true).unwrap();
    let journal = |c: &Candidate| {
        let record = Record {
            id: cleanup::new_id().unwrap(),
            date: crate::local::timestamp(),
            name: c.entry.name.clone(),
            target: c.target.clone(),
            stamp: c.stamp.clone(),
        };
        vault.save(&record, &roots).unwrap();
        record
    };
    let c = p.candidate().unwrap();
    let Target::Retired(ref doc) = c.target else {
        panic!()
    };
    assert!(doc.valid(&roots));
    let record = journal(&c);
    files::change_retired(doc, &record.id, &c.stamp, false, false, |_| true).unwrap();
    assert!(
        review().is_empty(),
        "an isolated sibling is still in the menu"
    );
    fs::write(&p.seen.direct, b"new file").unwrap();
    assert!(record.finish(&vault, &roots, false).is_err());
    fs::remove_file(&p.seen.direct).unwrap();
    fs::write(&p.main, b"new program").unwrap();
    assert!(record.finish(&vault, &roots, false).is_err());
    fs::remove_file(&p.main).unwrap();
    vault.list(&roots).unwrap().0[0]
        .finish(&vault, &roots, false)
        .unwrap();
    assert_eq!(files::shortcut(&p.seen.path).unwrap().0, p.seen.stamp);
    fs::remove_file(&p.seen.path).unwrap();
    let empty = review().pop().unwrap();
    assert!(matches!(
        empty.target,
        Target::VerifiedFolder(_, Contents::Vacated)
    ));
    assert!(Record::isolate(&empty, &vault, &roots).is_err());
    fs::write(&extra, b"created later").unwrap();
    assert!(review().is_empty());
    assert!(
        files::private::change_as(
            &dir,
            &cleanup::new_id().unwrap(),
            &empty.stamp,
            false,
            false,
            Contents::Vacated
        )
        .is_err()
    );
    assert_eq!(fs::read(&extra).unwrap(), b"created later");
    fs::remove_file(&extra).unwrap();
    let current = review().pop().unwrap();
    let stored = journal(&current);
    files::private::change_as(
        &dir,
        &stored.id,
        &current.stamp,
        false,
        false,
        Contents::Vacated,
    )
    .unwrap();
    let public = Roots {
        folders: vec![(menu.clone(), false)],
        shortcuts: vec![rules::ShortcutRoot {
            dir: menu,
            menu: true,
            user: false,
        }],
        ..Default::default()
    };
    assert!(vault.list(&public).unwrap().0.is_empty());
    fs::create_dir(&dir).unwrap();
    assert!(
        review().is_empty(),
        "a new empty directory is a different object"
    );
    assert!(stored.finish(&vault, &roots, false).is_err());
    fs::remove_dir(&dir).unwrap();
    vault.list(&roots).unwrap().0[0]
        .finish(&vault, &roots, false)
        .unwrap();
    assert!(dir.is_dir() && fs::read_dir(&dir).unwrap().next().is_none());
}

#[test]
#[ignore = "full post-uninstall scans with a temporary current-account menu"]
fn fresh_scan_rechecks_vacated_menu_before_isolation() {
    let temp = Temp::new();
    let (mut roots, p) = setup(&temp.0);
    let apps = std::slice::from_ref(&p.entry);
    let dir = p.seen.path.parent().unwrap();
    roots.folders.push((roots.shortcuts[0].dir.clone(), true));
    let doc = p.main.with_file_name("Guide.txt");
    fs::write(&doc, b"test").unwrap();
    let mut first = before(&p);
    first.deep.links.proofs.menus.insert(
        rules::lower(dir),
        menu::Original::fixture(p.clone(), dir, doc.clone()),
    );
    first.deep.findings.push(Finding {
        source: p.entry.source.clone(),
        app: p.entry.name.clone(),
        kind: Kind::Folder,
        address: dir.display().to_string(),
        additional: vec![],
        protected: false,
        reason: menu::BASIS.into(),
        reference: None,
    });
    let baseline = analysis::baseline(apps, &first);
    for path in [&p.main, p.remover.as_ref().unwrap(), &p.seen.path, &doc] {
        fs::remove_file(path).unwrap();
    }
    fs::remove_dir(p.main.parent().unwrap()).unwrap();
    let mut now = cleanup::inspect(apps, Mode::After, &roots, apps, true);
    baseline.check_links(&mut now);
    let c = now
        .items
        .iter()
        .find(|c| matches!(&c.target,Target::VerifiedFolder(path,Contents::Vacated) if path==dir))
        .unwrap_or_else(|| {
            panic!(
                "skipped={},truncated={},findings={:?}",
                now.skipped, now.deep.truncated, now.deep.findings
            )
        })
        .clone();
    let vault = Vault::open(&temp.0.join("Journal").join("Recovery"), true).unwrap();
    let report = cleanup::isolate_checked(
        vec![c],
        Mode::After,
        apps,
        (&roots, &vault),
        &KeepList::default(),
        apps,
        Some(&baseline),
    )
    .unwrap();
    assert_eq!(report.successes, 1);
    assert!(!dir.exists());
    let list = vault.list(&roots).unwrap().0;
    assert_eq!(list.len(), 1);
    list[0].finish(&vault, &roots, false).unwrap();
    assert!(dir.is_dir() && fs::read_dir(dir).unwrap().next().is_none());
}

#[test]
fn shared_or_nested_shell_roots_are_not_a_private_menu() {
    let temp = Temp::new();
    let (mut roots, p) = setup(&temp.0);
    let private = roots.shortcuts[0].dir.clone();
    roots.folders.push((private.clone(), true));
    let dir = p.seen.path.parent().unwrap();
    assert!(roots.valid_menu_folder(dir));
    assert!(roots.valid_shortcut(&p.seen.path, true));
    for common in [
        private.clone(),
        temp.0.clone(),
        dir.to_owned(),
        dir.join("Common"),
    ] {
        roots.shortcuts.push(rules::ShortcutRoot {
            dir: common,
            menu: true,
            user: false,
        });
        assert!(!roots.valid_menu_folder(dir));
        roots.shortcuts.pop();
    }
    roots.shortcuts.push(rules::ShortcutRoot {
        dir: private,
        menu: true,
        user: false,
    });
    assert!(!roots.valid_shortcut(&p.seen.path, true));
}

#[test]
fn reserved_names_and_local_html_do_not_open_a_general_file_rule() {
    let tmp = Temp::new();
    let (mut roots, _) = setup(&tmp.0);
    let group = roots.shortcuts[0].dir.join("FileZilla FTP Client");
    let path = group.join("Uninstall.lnk");
    let original = tmp.0.join(r"FileZilla FTP Client\uninstall.exe");
    assert!(!link_location(&roots, &path, &original, false));
    roots.shortcuts[0].user = false;
    assert!(!roots.valid_shortcut(&path, false));
    assert!(link_location(&roots, &path, &original, false));
    assert!(!link_location(&roots, &path, &original, true));
    assert!(!link_location(
        &roots,
        &path,
        &tmp.0.join("uninstall.exe"),
        false
    ));
    roots.startup.push(rules::reference_path(&group));
    assert!(!link_location(&roots, &path, &original, false));
    let notes = tmp.0.join(r"Programs\Git\Git Release Notes.lnk");
    let page = tmp.0.join(r"Git\ReleaseNotes.html");
    assert!(direct_allowed(&notes, &page));
    assert!(link_location(&roots, &notes, &page, false));
    roots.shortcuts[0].user = true;
    assert!(!link_location(&roots, &notes, &page, false));
    assert!(!direct_allowed(&notes, &page.with_extension("url")));
    assert!(!direct_allowed(&notes, &page.with_file_name("index.html")));
    assert!(!direct_allowed(&notes.with_file_name("Git.lnk"), &page));
    assert!(!direct_allowed(
        &notes,
        &tmp.0.join(r"Other\ReleaseNotes.html")
    ));
}

#[test]
fn new_menu_entries_require_the_entire_original_home_to_be_absent_even_on_recovery() {
    let temp = Temp::new();
    let (mut roots, mut p) = setup(&temp.0);
    roots.shortcuts[0].user = false;
    let group = roots.shortcuts[0].dir.join("FileZilla FTP Client");
    let home = temp.0.join("FileZilla FTP Client");
    fs::create_dir(&home).unwrap();
    fs::create_dir(&group).unwrap();
    p.seen.path = group.join("Uninstall.lnk");
    p.seen.direct = home.join("uninstall.exe");
    p.remover = Some(p.seen.direct.clone());
    p.main = home.join("FileZilla.exe");
    p.entry.location = Some(home.clone());
    p.home = files::inspect(&home).unwrap();
    let contents = link(p.seen.direct.to_str().unwrap(), "", true);
    fs::write(&p.seen.path, &contents).unwrap();
    p.seen.stamp = files::shortcut(&p.seen.path).unwrap().0;
    assert!(before(&p).deep.links.proofs.links.is_empty());
    let Target::Retired(l) = p.candidate().unwrap().target else {
        panic!()
    };
    assert!(l.valid(&roots));
    let candidate = p.candidate().unwrap();
    assert!(candidate.public_shortcut() && candidate.all_users());
    assert!(candidate.evidence().contains("目标范围　全机"));
    assert!(!p.absent());
    fs::remove_dir(&home).unwrap();
    assert!(p.absent());
    // An actual FileZilla installation on the test host must never serve as
    // either the original or the replacement in this synthetic catalog.
    let empty = Guard::new(std::iter::empty());
    assert!(p.clear(&empty));
    assert!(l.restore_allowed(&empty));
    let mut replacement = fixture("Other", "Other", "2", None, false);
    replacement.location = Some(temp.0.join("New Install"));
    replacement.source.key = "FileZilla Client".into();
    assert!(!l.restore_allowed(&Guard::new([&replacement].into_iter())));
    replacement.source.key = "Different installer".into();
    replacement.name = "FileZilla 3.70.0".into();
    assert!(!l.restore_allowed(&Guard::new([&replacement].into_iter())));
    assert!(!p.unshared(&HashSet::from([rules::reference_path(
        &home.join("service.exe")
    )])));
    fs::create_dir(&home).unwrap();
    let other = home.join("other-program.txt");
    fs::write(&other, b"owned by another application").unwrap();
    assert!(!p.absent());
    assert!(!l.restore_allowed(&empty));
    assert_eq!(fs::read(&other).unwrap(), b"owned by another application");
    fs::remove_file(&other).unwrap();
    fs::remove_dir(&home).unwrap();
    assert!(l.restore_allowed(&empty));
    assert_eq!(fs::read(&p.seen.path).unwrap(), contents);
}

#[test]
fn inno_proofs_require_the_public_original_and_reject_reuse() {
    let temp = Temp::new();
    let (mut roots, mut p) = setup(&temp.0);
    let group = roots.shortcuts[0].dir.join("Embarcadero RAD Studio 10.4");
    let dest = PathBuf::from(r"C:\21.0\bin\migrationtool.exe");
    p.seen.path = group.join("Migration Tool.lnk");
    p.seen.direct = dest;
    p.entry.name = "Embarcadero RAD Studio 10.4".into();
    p.entry.source.user = false;
    p.entry.location = Some(r"C:\21.0".into());
    p.remover = Some(r"C:\21.0\unins000.exe".into());
    let Target::Retired(mut original) = p.candidate().unwrap().target else {
        panic!()
    };
    assert!(p.needs_vacant_home());
    assert!(original.public_shortcut());
    assert!(!original.valid(&roots));
    roots.shortcuts[0].user = false;
    assert!(original.valid(&roots));
    assert!(p.clear(&Guard::new(std::iter::empty())));
    for dir in [
        PathBuf::from(r"C:\21.0\other"),
        group.join("Other"),
        temp.0.join("Migration Tool"),
    ] {
        let mut other = fixture("Another", "Other", "2", None, false);
        other.location = Some(dir);
        assert!(!p.clear(&Guard::new([&other].into_iter())));
    }
    assert!(!p.unshared(&HashSet::from([r"c:\21.0\helper.exe".to_string()])));
    original.path = group.join("Uninstall.lnk");
    assert!(!original.valid(&roots));
    original.program = r"C:\21.0\unins000.exe".into();
    assert!(original.valid(&roots));
    original.path = roots.shortcuts[0].dir.join("Uninstall.lnk");
    assert!(!original.valid(&roots));
}
