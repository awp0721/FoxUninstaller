//! Synthetic comparisons only. Nothing here launches a vendor uninstaller.
use super::*;
use crate::cleanup::{
    Contents, KeyPath, SharedPath, Stamp, TestKey, fake_uninstaller, test_settings_key,
};
use std::slice::from_ref;
use windows_sys::Win32::System::Registry::KEY_WOW64_64KEY as X64;

fn app(user: bool) -> Entry {
    let mut app = catalog::fixture("Harbor Mail", "Harbor LLC", "1.2", None, user);
    app.source.view = X64;
    app
}

fn candidate(owner: &Entry, path: &str) -> Candidate {
    Candidate {
        entry: owner.clone(),
        target: Target::Folder(path.into()),
        stamp: Stamp {
            identity: "a".repeat(40),
            revision: 1,
        },
    }
}

fn settings(owner: &Entry) -> Candidate {
    Candidate {
        entry: owner.clone(),
        target: Target::Key(KeyPath {
            user: true,
            view: X64,
            registration: false,
            path: r"Software\Harbor Mail".into(),
        }),
        stamp: Stamp {
            identity: "prefs".into(),
            revision: 1,
        },
    }
}

fn group(owner: &Entry, first: &str, others: &[&str]) -> deep::Finding {
    deep::Finding {
        source: owner.source.clone(),
        app: owner.name.clone(),
        kind: deep::Kind::Shortcut,
        address: first.into(),
        additional: others.iter().map(|s| s.to_string()).collect(),
        reference: None,
        protected: false,
        reason: "private-reference-data".into(),
    }
}

pub(in crate::cleanup) fn baseline(apps: &[Entry], scan: &Scan) -> Baseline {
    Baseline {
        started: "2026-12-31 09:00:00".into(),
        entries: apps.iter().map(|e| (e.source.clone(), e.clone())).collect(),
        snapshot: Snapshot::read(scan),
        usage: uninstall::Baseline::default(),
        batch: apps.len() > 1,
    }
}

fn checked(before: &Baseline, apps: &[Entry], scan: &mut Scan) -> Report {
    let verified = apps.iter().map(|a| a.source.clone()).collect();
    compare(
        before,
        apps,
        scan,
        &KeepList::default(),
        HashMap::new(),
        &verified,
    )
}

#[test]
fn regrouping_and_case_do_not_turn_references_into_removals() {
    let a = app(true);
    let apps = from_ref(&a);
    let mut scan = Scan::default();
    scan.deep
        .findings
        .push(group(&a, "First.lnk", &["Second.lnk", "Old.lnk"]));
    let before = baseline(apps, &scan);
    scan.deep.findings = vec![
        group(&a, "SECOND.LNK", &["New.lnk"]),
        group(&a, "first.lnk", &[]),
    ];
    scan.shared.push((
        a.name.clone(),
        SharedPath {
            path: r"E:\Apps\Shared".into(),
            reason: "登记重叠".into(),
        },
    ));
    let report = checked(&before, apps, &mut scan);
    assert_eq!(
        report.counts,
        Counts {
            present: 2,
            not_seen: 1,
            only_after: 1,
            ..Counts::default()
        }
    );
    assert_eq!(report.subjects[0].items.len(), 4);
    assert_eq!(report.tag(&a.source, "SECOND.lnk"), Some(Change::Present));
    assert_eq!(report.tag(&a.source, "Old.lnk"), Some(Change::NotSeen));
    assert_eq!(report.tag(&a.source, "New.lnk"), Some(Change::OnlyAfter));
    assert_eq!(
        (report.readonly, report.shared, report.selectable),
        (2, 1, 0)
    );
    assert!(scan.items.is_empty());
}

#[test]
fn same_name_different_sources_and_partial_batch_stay_separate() {
    let apps = [app(true), app(false)];
    let mut scan = Scan::default();
    scan.deep
        .findings
        .push(group(&apps[0], "Personal.lnk", &[]));
    scan.deep.findings.push(group(&apps[1], "Shared.lnk", &[]));
    let before = baseline(&apps, &scan);
    let all = checked(&before, &apps, &mut scan);
    assert_eq!(all.subjects.len(), 2);
    assert_eq!(all.subjects[0].name, all.subjects[1].name);
    assert_ne!(all.subjects[0].scope, all.subjects[1].scope);
    assert_eq!(all.tag(&apps[0].source, "Shared.lnk"), None);
    assert_eq!(
        all.tag(&apps[1].source, "Shared.lnk"),
        Some(Change::Present)
    );
    // Only the first uninstaller finished before the queue was stopped.
    scan.deep.findings.pop();
    let one = checked(&before, &apps[..1], &mut scan);
    assert!(one.batch);
    assert_eq!(one.subjects.len(), 1);
    assert_eq!(
        one.counts,
        Counts {
            present: 1,
            ..Counts::default()
        }
    );
    assert_eq!(one.tag(&apps[1].source, "Shared.lnk"), None);
}

#[test]
fn changed_owner_never_inherits_permission_at_the_same_address() {
    let apps = [app(true), app(false)];
    let path = r"E:\Apps\Harbor Mail";
    let mut scan = Scan::default();
    scan.items.push(candidate(&apps[0], path));
    let before = baseline(&apps, &scan);
    scan.items = vec![candidate(&apps[1], &path.to_lowercase())];
    let report = checked(&before, &apps, &mut scan);
    assert!(scan.items.is_empty());
    assert_eq!((report.selectable, report.protected), (0, 1));
    assert_eq!(report.tag(&apps[0].source, path), Some(Change::Uncertain));
    assert_eq!(report.tag(&apps[1].source, path), Some(Change::Uncertain));
    assert_eq!(report.counts.missing, 0);
}

#[test]
fn protected_or_replaced_targets_are_removed_before_assigning_selection_indices() {
    let a = app(true);
    let apps = from_ref(&a);
    let protected = candidate(&a, r"E:\Apps\Harbor Settings");
    let mut finding = group(&a, &protected.detail(), &[]);
    finding.kind = deep::Kind::Folder;
    finding.protected = true;
    let mut scan = Scan::default();
    scan.deep.findings.push(finding);
    let mut replaced = candidate(&a, r"E:\Apps\Harbor Mail");
    let mut modified = candidate(&a, r"E:\Apps\Harbor Logs");
    scan.items = vec![replaced.clone(), modified.clone()];
    let before = baseline(apps, &scan);
    scan.deep.findings.clear();
    replaced.stamp.identity = "b".repeat(40);
    modified.stamp.revision += 1;
    scan.items = vec![protected.clone(), modified.clone(), replaced.clone()];
    let report = checked(&before, apps, &mut scan);
    assert_eq!(scan.items.as_slice(), from_ref(&modified));
    assert_eq!((report.selectable, report.protected), (1, 2));
    for target in [&protected, &replaced] {
        assert!(
            scan.deep
                .findings
                .iter()
                .any(|f| f.protected && f.address == target.detail())
        );
    }
    assert_eq!(
        report.tag(&a.source, &modified.detail()),
        Some(Change::Changed)
    );
}

#[test]
fn invalid_registration_or_reused_installation_blocks_even_other_settings() {
    let a = app(true);
    let apps = from_ref(&a);
    let mut scan = Scan::default();
    scan.items.push(candidate(&a, r"E:\Data\Harbor Mail"));
    let mut before = baseline(apps, &scan);
    let report = compare(
        &before,
        apps,
        &mut scan,
        &KeepList::default(),
        HashMap::new(),
        &HashSet::new(),
    );
    assert_eq!(report.counts, Counts::default());
    assert!(!report.warning.is_empty());
    assert!(scan.items.is_empty() && scan.deep.findings[0].protected);

    scan.deep.findings.clear();
    scan.items.push(candidate(&a, r"E:\Data\Harbor Mail"));
    let usage = HashMap::from([(
        a.source.clone(),
        uninstall::Delta {
            replaced: true,
            ..Default::default()
        },
    )]);
    let verified = HashSet::from([a.source.clone()]);
    let report = compare(
        &before,
        apps,
        &mut scan,
        &KeepList::default(),
        usage,
        &verified,
    );
    assert_eq!((report.selectable, report.protected), (0, 1));
    assert!(scan.items.is_empty());

    before.entries.get_mut(&a.source).unwrap().version = "0.9".into();
    scan.deep.findings.clear();
    scan.items.push(candidate(&a, r"E:\Data\Harbor Mail"));
    let mismatch = checked(&before, apps, &mut scan);
    assert_eq!(mismatch.counts, Counts::default());
    assert_eq!(mismatch.selectable, 0);
    assert!(scan.items.is_empty());
}

#[test]
fn partial_scans_do_not_invent_changes_for_one_sided_observations() {
    let a = app(true);
    let apps = from_ref(&a);
    let mut first = Scan {
        skipped: 1,
        ..Default::default()
    };
    first
        .deep
        .findings
        .push(group(&a, "Same.lnk", &["Before.lnk"]));
    let before = baseline(apps, &first);
    let mut last = Scan::default();
    last.deep.truncated = true;
    last.deep.unreadable = 2;
    last.deep
        .findings
        .push(group(&a, "Same.lnk", &["After.lnk"]));
    let r = checked(&before, apps, &mut last);
    assert_eq!(
        r.counts,
        Counts {
            present: 1,
            unknown: 2,
            ..Counts::default()
        }
    );
    assert!(r.warning.contains("卸载前") && r.warning.contains("卸载后"));
    assert!(r.warning.contains("无法读取"));
    assert_eq!(r.tag(&a.source, "Same.lnk"), Some(Change::Present));
}

#[test]
fn unreadable_alone_prevents_claims_about_first_or_last_appearance() {
    let a = app(true);
    let apps = from_ref(&a);
    let mut scan = Scan::default();
    scan.deep.unreadable = 1;
    scan.deep.findings.push(group(&a, "Old.lnk", &[]));
    let before = baseline(apps, &scan);
    scan.deep.findings = vec![group(&a, "New.lnk", &[])];
    let report = checked(&before, apps, &mut scan);
    assert_eq!(
        report.counts,
        Counts {
            unknown: 2,
            ..Counts::default()
        }
    );
}

#[test]
fn retargeted_read_only_reference_changes_without_adding_a_choice() {
    let a = app(true);
    let apps = from_ref(&a);
    let mut scan = Scan::default();
    let mut f = group(&a, "Same.lnk", &[]);
    f.reference = Some(deep::Reference {
        target: r"e:\apps\mail\old.exe".into(),
        common: "程序路径匹配".into(),
        limits: vec!["旧目标"],
    });
    scan.deep.findings.push(f);
    let before = baseline(apps, &scan);
    scan.deep.findings[0].reference.as_mut().unwrap().target = r"e:\apps\mail\new.exe".into();
    let report = checked(&before, apps, &mut scan);
    assert_eq!(report.tag(&a.source, "Same.lnk"), Some(Change::Changed));
    assert_eq!(report.selectable, 0);
    assert!(scan.items.is_empty());
}

#[test]
fn new_name_only_folder_and_key_are_protected_even_after_a_complete_scan() {
    let a = app(true);
    let apps = from_ref(&a);
    let mut scan = Scan::default();
    let before = baseline(apps, &scan);
    let folder = candidate(&a, r"E:\Apps\Harbor Mail");
    scan.items = vec![folder, settings(&a)];
    let report = checked(&before, apps, &mut scan);
    assert!(scan.items.is_empty());
    assert_eq!((report.protected, report.selectable), (2, 0));
    assert_eq!(report.counts.only_after, 2);
}

#[test]
fn name_only_settings_require_the_same_target_and_revision() {
    let a = app(true);
    let apps = from_ref(&a);
    let original = settings(&a);
    let mut scan = Scan::default();
    scan.items.push(original.clone());
    let before = baseline(apps, &scan);
    let unchanged = checked(&before, apps, &mut scan);
    assert_eq!((unchanged.selectable, unchanged.counts.present), (1, 1));

    // A recreated settings key can have the same "prefs" identity.
    scan.items[0].stamp.revision += 1;
    let modified = checked(&before, apps, &mut scan);
    assert_eq!((modified.protected, modified.selectable), (1, 0));
    assert_eq!(
        modified.tag(&a.source, &original.detail()),
        Some(Change::Changed)
    );
    assert!(scan.items.is_empty());

    // Even an identical stamp must not authorize a weaker match at this address.
    let Target::Key(key) = original.target.clone() else {
        unreachable!()
    };
    let mut scan = Scan::default();
    scan.items.push(Candidate {
        target: Target::VerifiedKey(key),
        ..original.clone()
    });
    let verified_before = baseline(apps, &scan);
    scan.items[0] = original;
    let downgraded = checked(&verified_before, apps, &mut scan);
    assert_eq!((downgraded.protected, downgraded.selectable), (1, 0));
    assert!(scan.items.is_empty());
}

#[test]
fn a_replaced_shortcut_vetoes_its_menu_in_either_scan_order() {
    let a = app(true);
    let apps = from_ref(&a);
    let folder = std::path::PathBuf::from(r"E:\Programs\Harbor Mail");
    let mut menu = candidate(&a, "");
    menu.target = Target::VerifiedFolder(folder.clone(), Contents::Menu);
    let mut link = menu.clone();
    link.target = Target::Shortcut(folder.join("Harbor Mail.lnk"));
    assert!(menu.includes_link(&link));
    let mut scan = Scan::default();
    scan.items.extend([menu.clone(), link.clone()]);
    let before = baseline(apps, &scan);
    link.stamp.identity = "b".repeat(40);
    for reverse in [false, true] {
        scan.deep.findings.clear();
        scan.items = vec![menu.clone(), link.clone()];
        if reverse {
            scan.items.reverse();
        }
        let report = checked(&before, apps, &mut scan);
        assert_eq!((report.protected, report.selectable), (2, 0));
        assert!(scan.items.is_empty());
        assert!(
            scan.deep
                .findings
                .iter()
                .any(|f| f.protected && f.address == menu.detail())
        );
    }
}

#[test]
fn grouped_links_show_only_their_own_reason() {
    let a = app(true);
    let apps = from_ref(&a);
    let mut scan = Scan::default();
    let mut f = group(&a, "a.lnk", &["b.lnk"]);
    f.reason = "程序路径匹配\n含额外参数\n第 2 处　入口位置不符".into();
    f.reference = Some(deep::Reference {
        target: r"e:\apps\mail\mail.exe".into(),
        common: "程序路径匹配".into(),
        limits: vec!["含额外参数", "入口位置不符"],
    });
    scan.deep.findings.push(f);
    let first = baseline(apps, &scan);
    let report = checked(&first, apps, &mut scan);
    let rows = &report.subjects[0].items;
    assert!(rows[0].evidence.contains("含额外参数") && !rows[0].evidence.contains("入口位置不符"));
    assert!(rows[1].evidence.contains("入口位置不符") && !rows[1].evidence.contains("含额外参数"));
}

#[test]
fn missing_directory_requires_the_original_volume() {
    let a = app(true);
    let apps = from_ref(&a);
    let path = std::env::current_dir()
        .unwrap()
        .join("target")
        .join(format!("FoxFixture{}", crate::cleanup::new_id().unwrap()));
    std::fs::create_dir(&path).unwrap();
    let target = Target::Folder(path.clone());
    let stamp = target.inspect();
    std::fs::remove_dir(&path).unwrap();
    let mut scan = Scan::default();
    scan.items.push(Candidate {
        entry: a.clone(),
        target,
        stamp: stamp.unwrap(),
    });
    let before = baseline(apps, &scan);
    scan.items[0].stamp.identity.replace_range(..8, "xxxxxxxx");
    let different = baseline(apps, &scan);
    scan.items.clear();
    assert_eq!(checked(&before, apps, &mut scan).counts.missing, 1);
    assert_eq!(checked(&different, apps, &mut scan).counts.missing, 0);
}

#[test]
fn missing_is_confirmed_only_by_probing_the_original_typed_key() {
    let a = app(true);
    let apps = from_ref(&a);
    let (path, guard) = test_settings_key();
    let target = Target::Key(KeyPath {
        user: true,
        view: X64,
        registration: false,
        path,
    });
    let row = Candidate {
        entry: a.clone(),
        stamp: target.inspect().unwrap(),
        target,
    };
    let address = row.detail();
    let mut scan = Scan::default();
    scan.items.push(row);
    let before = baseline(apps, &scan);
    scan.items.clear();
    let existing = checked(&before, apps, &mut scan);
    assert_eq!(existing.tag(&a.source, &address), Some(Change::NotSeen));
    drop(guard);
    let gone = checked(&before, apps, &mut scan);
    assert_eq!(gone.tag(&a.source, &address), Some(Change::Missing));
    assert_eq!(gone.counts.missing, 1);
    // The same display text must not authorize an independent registry read.
    let mut finding = group(&a, &address, &[]);
    finding.kind = deep::Kind::Preferences;
    scan.deep.findings.push(finding);
    let display_only = baseline(apps, &scan);
    scan.deep.findings.clear();
    let not_seen = checked(&display_only, apps, &mut scan);
    assert_eq!(not_seen.tag(&a.source, &address), Some(Change::NotSeen));
    assert!(scan.items.is_empty());
}

#[test]
fn receipt_omits_sensitive_details_and_kept_paths_are_not_counted_as_choices() {
    let mut a = app(true);
    a.command = r#""E:\Apps\Harbor Mail\remove.exe" --secret-command"#.into();
    a.source.key = "secret-registration".into();
    let apps = from_ref(&a);
    let mut scan = Scan::default();
    let row = candidate(&a, r"E:\Private Folder\Harbor Mail");
    let mut keep = KeepList::default();
    keep.add(row.keep_path().unwrap());
    scan.items.push(row);
    scan.deep
        .findings
        .push(group(&a, "secret-link.lnk", &["another-link.lnk"]));
    let before = baseline(apps, &scan);
    let verified = HashSet::from([a.source.clone()]);
    let report = compare(&before, apps, &mut scan, &keep, HashMap::new(), &verified);
    assert_eq!((report.kept, report.selectable, report.readonly), (1, 0, 1));
    assert_eq!(report.counts.present, 3);
    let receipt = report.receipt();
    assert!(receipt.contains(&report.counts.summary()));
    for private in [
        "secret-command",
        "secret-registration",
        "Private Folder",
        ".lnk",
        "private-reference-data",
        &scan.items[0].stamp.identity,
    ] {
        assert!(!receipt.contains(private), "{private}");
    }
}

#[test]
fn cancelled_or_empty_capture_never_reaches_measurement() {
    let apps = [app(true)];
    let cancelled = AtomicBool::new(true);
    assert!(capture(&apps, &apps, &cancelled, || panic!("cancelled")).is_none());
    cancelled.store(false, Ordering::Relaxed);
    assert!(capture(&[], &apps, &cancelled, || panic!("empty")).is_none());
}

#[test]
#[ignore = "two full desktop scans with private volatile registrations only"]
fn capture_then_after_reports_the_absent_fixture_without_launching_a_program() {
    let (a, registration) = fake_uninstaller(false);
    let path = format!(r"Software\{}", a.name);
    let settings = TestKey::create(path.clone(), &[]);
    let apps = from_ref(&a);
    let before = capture(apps, apps, &AtomicBool::new(false), || {}).unwrap();
    assert!(before.recorded(&a));
    assert!(registry::unchanged(&a));
    drop(settings);
    drop(registration);
    let scan = after(&before, apps, apps, &KeepList::default());
    let report = scan.analysis.as_ref().unwrap();
    assert_eq!(
        report.tag(&a.source, &format!(r"HKCU\{path}  [64 位]")),
        Some(Change::Missing)
    );
    assert!(!report.receipt().contains("child_probe"));
    assert!(scan.items.is_empty());
}

// A complete pair of in-memory observations for the hidden review window.
pub(crate) fn example() -> Scan {
    let mut scan = crate::cleanup::sample_private_data();
    for row in &mut scan.items {
        row.entry.source.view = X64;
        row.stamp.identity = "a".repeat(40);
    }
    let a = scan.items[0].entry.clone();
    let apps = from_ref(&a);
    for row in &mut scan.deep.findings {
        row.source = a.source.clone();
    }
    let new = scan.deep.findings.pop().unwrap();
    let mut old = group(
        &a,
        r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run  [64 位]　·　Harbor Mail",
        &[],
    );
    old.kind = deep::Kind::Startup;
    old.reason = "程序路径相符，启动参数无法核实。".into();
    scan.deep.findings.push(old);
    let first = baseline(apps, &scan);
    scan.deep.findings.pop();
    scan.deep.findings.push(new);
    scan.items[0].stamp.revision += 1;
    let mut report = checked(&first, apps, &mut scan);
    report.time = "2026-12-20 10:21:08 → 2026-12-20 10:22:36".into();
    report.subjects[0].usage=uninstall::Delta{
        brief:"安装目录　186 MB → 12 MB，逻辑大小减少 174 MB".into(),
        detail:"安装目录　C:\\Program Files\\Harbor Mail\n安装位置与图标程序所在目录一致。\n卸载前　186 MB　→　卸载后　12 MB\n逻辑大小减少 174 MB。无法据此确认实际释放空间。".into(),
        replaced:false,
    };
    scan.analysis = Some(Arc::new(report));
    scan
}

#[test]
fn a_readonly_shortcut_cannot_switch_to_an_ordinary_move_after_uninstall() {
    let app = app(true);
    let apps = from_ref(&app);
    let path = r"E:\Menu\Harbor Mail.lnk";
    let mut initial = Scan::default();
    initial.deep.findings.push(group(&app, path, &[]));
    let before = baseline(apps, &initial);
    let mut c = candidate(&app, path);
    for target in [
        Target::Shortcut(path.into()),
        Target::UninstallLink(path.into()),
    ] {
        let mut after = Scan::default();
        c.target = target;
        after.items.push(c.clone());
        let report = checked(&before, apps, &mut after);
        assert_eq!(report.selectable, 0);
        assert!(after.items.is_empty());
        assert!(after.deep.findings[0].protected);
    }
}
