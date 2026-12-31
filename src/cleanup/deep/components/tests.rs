use super::*;
use crate::{
    catalog::fixture,
    cleanup::{self, TestKey, rules::Guard, test_settings_key},
};

pub(in crate::cleanup) fn example(slot: Slot) -> Binding {
    let (user, name, leaf) = match slot {
        Slot::Inproc => (
            false,
            "{8D0011AB-55C8-4A13-82F3-844CA5DBF012}",
            "HarborMail.dll",
        ),
        Slot::Local => (
            false,
            "{FD9EAF40-32F3-4011-8225-555C9260BF09}",
            "HarborMail.exe",
        ),
        Slot::Application => (true, "HarborMail.exe", "HarborMail.exe"),
        Slot::ProgId => (true, "HarborMail.File", "HarborMail.exe"),
        Slot::Shared => (false, "", "HarborMail.dll"),
        Slot::Layers => (true, "", "HarborMail.exe"),
        Slot::Display => (true, "Harbor LLC", "HarborMail.exe"),
    };
    let dir = if user {
        rules::local().unwrap().join("Programs")
    } else {
        rules::known(&FOLDERID_ProgramFiles).unwrap()
    };
    Binding::new(slot, user, X64, name, dir.join("Harbor Mail").join(leaf))
}
const SLOTS: [Slot; 5] = [
    Slot::Local,
    Slot::Inproc,
    Slot::Shared,
    Slot::Application,
    Slot::ProgId,
];

fn app(b: &Binding) -> Entry {
    let mut e = fixture("Harbor Mail", "Harbor LLC", "", None, b.user);
    e.source.view = b.view;
    let folder = b.file.parent().unwrap();
    e.icon = folder.join("HarborMail.exe").display().to_string();
    e.location = Some(folder.to_owned());
    e
}

// Feed only a private mock hive into the same enumerators and eligibility
// checks as a real scan. The caller checks the value at its fixture path.
pub(in crate::cleanup) fn inventory(
    b: &Binding,
    root: &Reader,
    inspect: impl Fn(&Binding) -> std::io::Result<Stamp>,
) -> (Vec<Candidate>, super::super::Report) {
    let app = app(b);
    let apps = [&app];
    let guard = Guard::new(apps.into_iter());
    let mut probe = Probe::new(&apps, &guard, true);
    match b.slot {
        Slot::Layers => probe.layer_values(root, b.user, b.view),
        Slot::Display => probe.display_values(root),
        Slot::Shared => assert!(probe.shared_values(root, b.view)),
        Slot::Local | Slot::Inproc => probe.com(root, b.user, b.view),
        Slot::Application => {
            probe.associations(root, b.user, b.view, r"Software\Classes\Applications")
        }
        Slot::ProgId => probe.associations(root, b.user, b.view, CLASSES),
    }
    let mut items = Vec::new();
    probe.promote_components(&mut items, false, |found| {
        assert_eq!(found.path(), b.path());
        assert_eq!(found.file, b.file);
        inspect(found).map_err(|_| INCOMPLETE)
    });
    (items, probe.report)
}

#[test]
fn only_private_missing_product_registrations_can_be_promoted() {
    for slot in SLOTS.into_iter().chain([Slot::Layers, Slot::Display]) {
        let b = example(slot);
        assert!(b.valid());
        let app = app(&b);
        let apps = [&app];
        let guard = Guard::new(apps.into_iter());
        assert_eq!(Binding::decode(b.user, b.view, &b.encode()).unwrap(), b);
        assert!(Binding::decode(b.user, 0, &b.encode()).is_none());
        for gate in 0..9 {
            let mut probe = Probe::new(&apps, &guard, true);
            probe.note_binding(b.clone(), (gate == 1).then(|| "protected".into()));
            match gate {
                2 => probe.reference(Kind::Service, "service".into(), &b.file),
                3 => probe.reference(b.kind(), "second registration".into(), &b.file),
                4 => probe.classes_incomplete = true,
                5 => probe.system_unknown = true,
                6 => probe.report.truncated = true,
                7 => probe.service_inventory_incomplete = true,
                _ => {}
            }
            let mut items = vec![];
            probe.promote_components(&mut items, gate == 8, |_| {
                Ok(Stamp {
                    identity: crate::local::sha256(b"mock").unwrap(),
                    revision: 0,
                })
            });
            if gate == 0 {
                assert_eq!(items.len(), 1, "{:?}", probe.report);
                assert!(probe.report.findings.is_empty());
                assert!(items[0].binding() && items[0].deep_match());
                let mut keep = cleanup::KeepList::default();
                keep.add(items[0].keep_path().unwrap());
                assert!(items[0].kept(&keep));
            } else {
                assert!(items.is_empty());
                assert!(probe.report.findings.iter().all(|f| f.protected));
            }
        }
        let mut other = fixture("Other Product", "Another", "", None, false);
        other.location = app.location.clone();
        assert!(!b.owned_by(&app, &Guard::new([&app, &other].into_iter())));
        let mut msi = app.clone();
        msi.installer = true;
        assert!(!b.owned_by(&msi, &guard));
        let mut wrong = app.clone();
        wrong.source.user = !wrong.source.user;
        assert!(!b.owned_by(&wrong, &guard));
        for raw in [
            r"\\computer\apps\HarborMail.exe",
            r"C:\Windows\System32\HarborMail.dll",
            r"C:\Program Files\Common Files\Harbor Mail\HarborMail.dll",
            r"C:\Program Files\Harbor Mail\Other.dll",
        ] {
            assert!(
                !Binding {
                    file: raw.into(),
                    ..b.clone()
                }
                .valid()
            );
        }
    }
}

#[test]
fn paired_program_settings_require_two_independent_positive_checks() {
    let layer = example(Slot::Layers);
    let display = example(Slot::Display);
    let app = app(&layer);
    let apps = [&app];
    let guard = Guard::new(apps.into_iter());
    for gate in 0..7 {
        let mut p = Probe::new(&apps, &guard, true);
        p.note_binding(display.clone(), None);
        p.note_binding(layer.clone(), None);
        match gate {
            1 => p.settings_incomplete = true,
            2 => p.reference(Kind::Com, "other".into(), &layer.file),
            3 => p.reference(Kind::Association, "open".into(), &layer.file),
            4 => p.note_binding(
                Binding {
                    user: false,
                    ..layer.clone()
                },
                None,
            ),
            _ => {}
        }
        let mut items = vec![];
        p.promote_components(&mut items, false, |b| {
            if (gate == 5 && b.slot == Slot::Display) || (gate == 6 && b.slot == Slot::Layers) {
                return Err(INCOMPLETE);
            }
            Ok(Stamp {
                identity: crate::local::sha256(b"mock").unwrap(),
                revision: 0,
            })
        });
        if gate == 0 {
            assert_eq!(items.len(), 2);
            assert!(p.report.findings.is_empty());
            let mut keep = cleanup::KeepList::default();
            keep.add(items[0].keep_path().unwrap());
            assert!(items[0].kept(&keep) && !items[1].kept(&keep));
        } else {
            assert!(items.is_empty(), "gate {gate}");
            assert!(p.report.findings.iter().all(|r| r.protected));
        }
    }
}

#[test]
fn settings_follow_installed_scope_and_reject_a_new_owner_before_restore() {
    let mut layer = example(Slot::Layers);
    layer.user = false;
    assert!(
        !layer.valid(),
        "a machine layer cannot target another user's profile"
    );
    layer.file = example(Slot::Local).file;
    let mut owner = app(&layer);
    let guard = Guard::new([&owner].into_iter());
    assert!(layer.valid() && layer.owned_by(&owner, &guard));
    let cache = Binding {
        file: layer.file.clone(),
        ..example(Slot::Display)
    };
    assert!(cache.valid() && cache.owned_by(&owner, &guard));
    assert!(
        !Binding {
            user: false,
            ..cache.clone()
        }
        .valid()
    );
    assert!(
        !Binding {
            view: X86,
            ..cache.clone()
        }
        .valid()
    );
    assert!(
        !Binding {
            view: X86,
            ..layer.clone()
        }
        .owned_by(&owner, &guard)
    );
    let mut other = fixture("Other Product", "New Owner", "", None, false);
    other.location = owner.location.clone();
    for b in [&cache, &layer] {
        assert!(b.can_restore_settings(&owner.name, std::iter::empty()));
        assert!(b.can_restore_settings(&owner.name, [&owner].into_iter()));
        assert!(!b.can_restore_settings(&owner.name, [&other].into_iter()));
        assert!(!b.can_restore_settings(&owner.name, [&owner, &other].into_iter()));
    }
    owner.command = "msiexec.exe /x something".into();
    assert!(!layer.owned_by(&owner, &Guard::default()));
}

#[test]
fn parent_folders_stay_protected_on_full_and_short_checks() {
    for slot in SLOTS {
        let b = example(slot);
        let app = app(&b);
        let apps = [&app];
        let guard = Guard::new(apps.into_iter());
        let folder = rules::reference_path(b.file.parent().unwrap());
        for full in [true, false] {
            let mut probe = Probe::new(&apps, &guard, full);
            probe.protected.insert(folder.clone(), None);
            probe.note_binding(b.clone(), None);
            assert_eq!(probe.protected[&folder], Some(b.kind()));
            assert!(probe.report.findings.iter().all(|f| f.protected));
            let mut items = vec![Candidate {
                entry: app.clone(),
                target: Target::Folder(b.file.parent().unwrap().into()),
                stamp: Stamp {
                    identity: String::new(),
                    revision: 0,
                },
            }];
            probe.protect(&mut items, false, &Default::default());
            assert!(items.is_empty());
        }
    }
}

#[test]
fn a_separately_selectable_launcher_still_counts_as_another_reference() {
    let b = example(Slot::Application);
    let app = app(&b);
    let apps = [&app];
    let guard = Guard::new(apps.into_iter());
    let mut probe = Probe::new(&apps, &guard, true);
    probe.note_binding(b, None);
    let mut items = vec![Candidate {
        entry: app.clone(),
        target: Target::Task(r"\Harbor Mail".into()),
        stamp: Stamp {
            identity: String::new(),
            revision: 0,
        },
    }];
    probe.promote_components(&mut items, false, |_| {
        panic!("a second reference must veto the command")
    });
    assert_eq!(items.len(), 1);
    assert!(probe.report.findings[0].protected);
}

#[test]
fn reject_extensions_system_classes_default_choices_and_open_with_references() {
    for (slot, name) in [
        (Slot::ProgId, ".txt"),
        (Slot::ProgId, "txtfile"),
        (Slot::ProgId, r"HarborMail.File\shell"),
        (Slot::Application, "Other.exe"),
        (Slot::Inproc, "{bad}"),
        (Slot::Local, "{00000000-0000-0000-C000-000000000046}"),
    ] {
        assert!(
            !Binding {
                name: name.into(),
                ..example(slot)
            }
            .valid()
        );
    }
    let (base, _guard) = test_settings_key();
    let key = Reader::open(true, X64, &base).unwrap();
    let b = example(Slot::Application);
    assert!(references::extension(&b, &key).is_ok());
    for (branch, name, data) in [
        ("UserChoice", "ProgId", r"Applications\HarborMail.exe"),
        ("OpenWithProgids", "HarborMail.exe", ""),
        ("OpenWithList", "a", "HarborMail.exe"),
    ] {
        let _value = TestKey::create(format!(r"{base}\{branch}"), &[(name, data.into())]);
        assert!(references::extension(&b, &key).is_err());
    }
    let _ext = TestKey::create(format!(r"{base}\.mail"), &[("", "harbormail.file".into())]);
    assert!(references::extension(&example(Slot::ProgId), &key.child(".mail").unwrap()).is_err());
}

#[test]
#[ignore = "Aggregate local reference coverage only. No changes to classes or file associations."]
fn desktop_binding_coverage() {
    let guard = Guard::default();
    let mut settings = Probe::new(&[], &guard, true);
    settings.program_settings();
    println!(
        "Program settings inventory: {} checks, {} read failures, incomplete {}",
        settings.report.checked, settings.report.unreadable, settings.settings_incomplete
    );
    let mut probe = Probe::new(&[], &guard, true);
    probe.classes();
    println!(
        "Class inventory: {} checks, {} read failures, truncated {}",
        probe.report.checked, probe.report.unreadable, probe.report.truncated
    );
    for slot in [Slot::Inproc, Slot::Application, Slot::Shared, Slot::Layers] {
        let b = example(slot);
        let started = std::time::Instant::now();
        let review = b.unreferenced();
        println!(
            "Reference probe {slot:?}: {review:?}, {:?}",
            started.elapsed()
        );
    }
}
