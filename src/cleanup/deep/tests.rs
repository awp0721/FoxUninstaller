use super::*;

use crate::{
    catalog::fixture,
    cleanup::{self, Stamp, TestKey, test_settings_key},
    wide,
};
use windows_sys::Win32::System::Registry::*;

fn example() -> Entry {
    let mut e = fixture("Harbor Mail", "Harbor LLC", "2.0", None, true);
    e.location = Some(r"D:\Apps\Harbor Mail".into());
    e.icon = r#""D:\Apps\Harbor Mail\Mail.exe",0"#.into();
    e
}

fn folder(e: &Entry) -> Candidate {
    Candidate {
        entry: e.clone(),
        target: Target::Folder(e.location.clone().unwrap()),
        stamp: Stamp {
            identity: String::new(),
            revision: 0,
        },
    }
}

#[test]
fn path_boundaries_aliases_and_arguments_do_not_claim_neighboring_products() {
    use matches::binary;
    let app = example();
    let task = binary(r#""%LOCALAPPDATA%\Example\Agent.exe""#, Kind::Task).unwrap();
    assert_eq!(
        task,
        Path::new(&std::env::var("LOCALAPPDATA").unwrap()).join(r"Example\Agent.exe")
    );
    assert!(binary(r"%PRIVATE_SETTING%\tool.exe", Kind::Task).is_none());
    let other = fixture("Harbor Mail Plus", "Harbor LLC", "", None, true);
    let index = matches::Index::new(&[&app, &other]);
    let valid = binary(
        r#""d:\Apps\Harbor Mail\Mail.exe" -profile "D:\Other\thing.exe""#,
        Kind::Startup,
    )
    .unwrap();
    assert_eq!(
        index
            .find(&rules::reference_path(&valid), Kind::Startup)
            .unwrap()
            .0,
        0
    );
    for name in [
        r"D:\Apps\Harbor Mail Plus\Mail.exe",
        r"D:\Apps\Harbor\Mail.exe",
        r#"D:\Unrelated\tool.exe --path "D:\Apps\Harbor Mail\Mail.exe""#,
        r"D:\Apps\Harbor Mail\..\Elsewhere\Other.exe",
        r"D:\Apps\Harbor Mail\Other.exe:stream",
        r"\\server\share\Harbor Mail\Mail.exe",
        r"cmd.exe /c D:\Apps\Harbor Mail\Mail.exe",
        r"D:\Apps\Harbor Mail\.FoxUndo-etc\file.exe",
    ] {
        let matched = binary(name, Kind::Startup)
            .and_then(|p| index.find(&rules::reference_path(&p), Kind::Startup));
        assert!(matched.is_none(), "{name}");
    }
    let sys = binary(r"\SystemRoot\System32\drivers\HarborMail.sys", Kind::Driver).unwrap();
    assert!(sys.ends_with(r"System32\drivers\HarborMail.sys"));
    assert!(
        index
            .find(&rules::reference_path(&sys), Kind::Driver)
            .unwrap()
            .1
            .contains("归属未确认")
    );
    let mut same = app.clone();
    same.source.user = false;
    assert!(
        matches::Index::new(&[&app, &same])
            .find(&rules::reference_path(&valid), Kind::Startup)
            .is_none()
    );
}

#[test]
fn only_an_exclusive_direct_run_value_can_leave_the_read_only_list() {
    let (base, _guard) = test_settings_key();
    let key = format!(r"{base}\MockRun");
    let mut app = example();
    app.location = Some(r"C:\Apps\Harbor Mail".into());
    app.icon = r"C:\Apps\Harbor Mail\HarborMail.exe".into();
    let direct = format!(r#""{}""#, app.icon);
    let _key = TestKey::create(
        key.clone(),
        &[
            ("Harbor Mail", format!("{direct} --autostart")),
            ("Another", direct.clone()),
            ("Harbor Mail Plus", direct.clone()),
            (
                "Harbor Mail Startup",
                format!("{direct} --profile secret-value"),
            ),
            (
                "Harbor Mail Update",
                r#""C:\Apps\Harbor Mail\Others.exe""#.into(),
            ),
            ("Harbor Mail Logon", app.icon.clone()),
        ],
    );
    let root = Reader::open(true, KEY_WOW64_64KEY, &key).unwrap();
    let apps = [&app];
    let guard = Guard::new(apps.into_iter());
    for full in [true, false] {
        let mut probe = Probe::new(&apps, &guard, full);
        let mut items = Vec::new();
        probe.run_values(&root, true, KEY_WOW64_64KEY, &mut items, true);
        assert_eq!(items.len(), 1);
        assert!(items[0].autostart() && !items[0].all_users());
        assert!(items[0].detail().ends_with("Harbor Mail"));
        assert!(!format!("{:?}", probe.report).contains("secret-value"));
        assert!(!format!("{:?}", items).contains("--autostart"));
        if full {
            let refs = probe
                .report
                .findings
                .iter()
                .find(|r| r.additional.len() == 3)
                .unwrap();
            assert!(refs.reason.contains("组合参数"));
            assert!(refs.reason.contains("引号"));
            assert!(!refs.protected);
        }
        let mut keep = cleanup::KeepList::default();
        keep.add(items[0].keep_path().unwrap());
        assert!(items[0].kept(&keep));
        let mut protected = Probe::new(&apps, &guard, full);
        protected.reference(Kind::Service, "service".into(), Path::new(&app.icon));
        items.clear();
        protected.run_values(&root, true, KEY_WOW64_64KEY, &mut items, true);
        assert!(items.is_empty());
        if full {
            assert!(
                protected
                    .report
                    .findings
                    .iter()
                    .any(|f| f.kind == Kind::Startup && f.protected)
            );
        }
    }
    let mut other = fixture("Calendar", "", "", None, false);
    other.location = app.location.clone();
    let shared = Guard::new([&app, &other].into_iter());
    for (guard, user, allow) in [
        (&shared, true, true),
        (&guard, false, true),
        (&guard, true, false),
    ] {
        let mut items = vec![];
        Probe::new(&apps, guard, true).run_values(&root, user, KEY_WOW64_64KEY, &mut items, allow);
        assert!(items.is_empty());
    }
    for command in [
        r#""C:\Apps\Tools\cmd.exe" /c Other"#,
        r"C:\Apps\Tools\powershell.exe",
        r#""C:\Apps\Harbor Mail\HarborMail.exe" --startup --other"#,
        r#""C:\Apps\Harbor Mail\HarborMail.exe" "C:\Other.exe""#,
        r"\\server\apps\HarborMail.exe",
        r"relative.exe",
        r"C:\Windows\System32\explorer.exe",
    ] {
        assert!(verified::run_program(command).is_none(), "{command}");
    }
}

#[test]
fn volatile_startup_com_and_open_verbs_are_grouped_without_command_arguments() {
    // These simulate schemas in a private volatile key, never a real startup,
    // shell or COM registration.
    let (base, _guard) = test_settings_key();
    let _run = TestKey::create(
        format!(r"{base}\ExampleRun"),
        &[
            (
                "Mail",
                r#""D:\Apps\Harbor Mail\Mail.exe" /token secret-value"#.into(),
            ),
            (
                "Another",
                r#"D:\Unrelated\other.exe --open "D:\Apps\Harbor Mail\Mail.exe""#.into(),
            ),
            ("Similar", r#""D:\Apps\Harbor Mail Plus\Mail.exe""#.into()),
        ],
    );
    let _left = TestKey::create(
        format!(r"{base}\{{Left}}\InprocServer32"),
        &[("", r"D:\Apps\Harbor Mail\ext.dll".into())],
    );
    let _right = TestKey::create(
        format!(r"{base}\{{Right}}\InprocServer32"),
        &[("", r"d:\apps\harbor mail\EXT.dll".into())],
    );
    let _duplicate = TestKey::create(
        format!(r"{base}\{{Third}}\InprocServer32"),
        &[("", r"D:\Apps\Harbor Mail\ext.dll".into())],
    );
    let _verb = TestKey::create(
        format!(r"{base}\MailHandler\shell\open\command"),
        &[("", r#""D:\Apps\Harbor Mail\Mail.exe" "%1""#.into())],
    );
    let app = example();
    let apps = [&app];
    let guard = Guard::new(apps.into_iter());
    let mut probe = Probe::new(&apps, &guard, true);
    let root = Reader::open(true, KEY_WOW64_64KEY, &base).unwrap();
    probe.startup(&root.child("ExampleRun").unwrap(), "TestRun");
    probe.com(&root, true, KEY_WOW64_64KEY);
    probe.associations(&root, true, KEY_WOW64_64KEY, "Fixture");
    assert_eq!(probe.report.findings.len(), 3, "{:?}", probe.report);
    let com = probe
        .report
        .findings
        .iter()
        .find(|f| f.kind == Kind::Com)
        .unwrap();
    assert_eq!(com.additional.len(), 2);
    assert!(probe.checked_classes.is_empty());
    // Short rechecks do not build rows, but both kinds must veto the
    // containing folder even when multiple registrations share the path.
    let mut short = Probe::new(&apps, &guard, false);
    let path = rules::reference_path(app.location.as_ref().unwrap());
    short.protected.insert(path.clone(), None);
    short.com(&root, true, KEY_WOW64_64KEY);
    assert_eq!(short.protected[&path], Some(Kind::Com));
    assert_eq!(short.checked_classes.len(), 2);
    short.associations(&root, true, KEY_WOW64_64KEY, "Fixture");
    assert_eq!(short.protected[&path], Some(Kind::Association));
    assert!(short.report.findings.is_empty());
    assert!(!format!("{:?}", probe.report).contains("secret-value"));
    assert!(
        probe
            .report
            .findings
            .iter()
            .any(|f| f.kind == Kind::Association)
    );
    let startup = probe
        .report
        .findings
        .iter()
        .find(|f| f.kind == Kind::Startup)
        .unwrap();
    assert!(startup.address.ends_with("Mail"));
    let mut scan = cleanup::Scan {
        deep: probe.report,
        ..Default::default()
    };
    assert!(scan.items.is_empty());
    let mut receipt = crate::receipts::Receipt::for_scan(cleanup::Mode::After, &[app]).unwrap();
    receipt.scan(&scan, &Default::default(), &[0, 1, 2], false);
    assert_eq!(receipt.lines.len(), 1);
    assert!(receipt.lines[0].link.is_none());
    assert!(receipt.lines[0].detail.contains("COM"));
    assert!(!receipt.lines[0].detail.contains("Left"));
    scan.deep.truncated = true;
    assert!(scan.deep.warning().contains("不完整"));
}

#[test]
fn simulated_service_driver_and_service_dll_veto_folders_even_at_write_boundary() {
    let (base, _guard) = test_settings_key();
    let _service = TestKey::create(
        format!(r"{base}\FakeService"),
        &[(
            "ImagePath",
            r#""D:\Apps\Harbor Mail\bin\svc.exe" --silent"#.into(),
        )],
    );
    let _module = TestKey::create(
        format!(r"{base}\Host\Parameters"),
        &[("ServiceDll", r"D:\Apps\Harbor Mail\module.dll".into())],
    );
    let driver = format!(r"{base}\FakeDriver");
    let _driver = TestKey::create(
        driver.clone(),
        &[("ImagePath", r"\??\D:\Apps\Harbor Mail\example.sys".into())],
    );
    assert_eq!(
        unsafe {
            RegSetKeyValueW(
                HKEY_CURRENT_USER,
                wide(&driver).as_ptr(),
                wide("Type").as_ptr(),
                REG_DWORD,
                1u32.to_le_bytes().as_ptr().cast(),
                4,
            )
        },
        0
    );
    let root = Reader::open(true, KEY_WOW64_64KEY, &base).unwrap();
    let app = example();
    let mut neighbor = fixture("Other App", "", "", None, false);
    neighbor.location = Some(
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("src")
            .join("cleanup")
            .join("deep"),
    );
    let apps = [&app];
    let guard = Guard::new(apps.into_iter());
    for full in [true, false] {
        let mut probe = Probe::new(&apps, &guard, full);
        let mut candidates = vec![folder(&app), folder(&neighbor)];
        for e in [&app, &neighbor] {
            probe
                .protected
                .insert(rules::reference_path(e.location.as_ref().unwrap()), None);
        }
        assert!(probe.services(&root));
        if full {
            assert_eq!(probe.report.findings.len(), 3, "{:?}", probe.report);
            assert!(probe.report.findings.iter().all(|f| f.protected));
            assert!(probe.report.findings.iter().any(|f| f.kind == Kind::Driver));
        }
        probe.protect(&mut candidates, false, &Roots::default());
        assert_eq!(candidates, [folder(&neighbor)]);
        assert!(
            probe
                .report
                .findings
                .iter()
                .any(|f| f.kind == Kind::Folder && f.protected)
        );
    }
}

#[test]
fn candidate_parent_stays_protected_when_catalog_or_system_scan_incomplete() {
    let app = example();
    let apps = [&app];
    let guard = Guard::new(apps.into_iter());
    let mut probe = Probe::new(&apps, &guard, false);
    for (stale, incomplete) in [(true, false), (false, true)] {
        let mut items = vec![folder(&app)];
        probe.system_unknown = incomplete;
        probe.protect(&mut items, stale, &Roots::default());
        assert!(items.is_empty());
        if incomplete {
            assert!(!probe.launch_allowed(Path::new(r"D:\Apps\Harbor Mail\Mail.exe")));
        }
    }
    probe.report.checked = MAX_CHECKS;
    assert!(!probe.budget() && probe.report.truncated);
}

#[test]
fn an_extra_product_spelling_is_display_only_and_shared_subkeys_block_the_parent() {
    let (base, _guard) = test_settings_key();
    let name = base.strip_prefix("Software\\").unwrap();
    let mut app = fixture(
        &name.replacen("FoxFixture", "Fox Fixture", 1),
        "",
        "",
        None,
        true,
    );
    let other = fixture("Neighbor Product", "", "", None, true);
    let guard = Guard::new(std::iter::once(&other));
    let apps = [&app];
    let mut probe = Probe::new(&apps, &guard, true);
    probe.extra_locations(&Roots::default(), &[]);
    assert_eq!(probe.report.findings.len(), 1);
    assert_eq!(probe.report.findings[0].kind, Kind::Preferences);
    app.name = name.into();
    let entries = [app.clone()];
    let initial = cleanup::discover(&entries, cleanup::Mode::After, &Roots::default(), &[]);
    assert_eq!(initial.items.len(), 1);
    let _settings = TestKey::create(format!(r"{base}\Settings"), &[]);
    let _neighbor = TestKey::create(
        format!(r"{base}\Settings\Neighbor Product"),
        &[("Personal", "untouched".into())],
    );
    let after = cleanup::discover(&entries, cleanup::Mode::After, &Roots::default(), &[other]);
    assert!(after.items.is_empty());
    assert!(after.deep.findings[0].protected);
    assert_eq!(
        Reader::open(true, KEY_WOW64_64KEY, &base)
            .unwrap()
            .child("Settings")
            .unwrap()
            .child("Neighbor Product")
            .unwrap()
            .text("Personal")
            .unwrap()
            .as_deref(),
        Some("untouched")
    );
}

#[test]
fn large_inventories_only_extend_the_deadline_on_progress_and_never_after_timeout() {
    let app = example();
    let apps = [&app];
    let guard = Guard::new(apps.into_iter());
    let mut probe = Probe::new(&apps, &guard, true);
    let start = probe.deadline;
    for (prior, extra) in [
        (24_998, 0),
        (24_999, 10),
        (49_999, 20),
        (74_999, 30),
        (99_999, 30),
        (124_999, 30),
    ] {
        probe.report.checked = prior;
        assert!(probe.budget());
        assert_eq!(
            probe.deadline,
            start + std::time::Duration::from_secs(extra)
        );
    }
    probe.report.checked = MAX_CHECKS;
    assert!(!probe.budget());
    let mut timed_out = Probe::new(&apps, &guard, true);
    timed_out.report.checked = 24_999;
    timed_out.deadline = std::time::Instant::now();
    assert!(!timed_out.budget() && timed_out.report.truncated);
    assert_eq!(timed_out.report.checked, 24_999);
}
