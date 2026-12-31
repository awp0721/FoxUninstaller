use super::*;
use crate::{
    catalog::fixture,
    cleanup::{self, TestKey, keys::Reader, rules::Guard, test_settings_key},
    wide,
};
use windows_sys::Win32::System::{
    Registry::*, Services::*, SystemServices::SERVICE_INTERACTIVE_PROCESS,
};

fn unit(driver: bool) -> Unit {
    let base = rules::known(&FOLDERID_ProgramFiles)
        .unwrap()
        .join("Harbor Mail");
    if driver {
        Unit {
            name: "HarborMailDriver".into(),
            image: base.join("HarborMailDrv.sys"),
        }
    } else {
        Unit {
            name: "HarborMailService".into(),
            image: base.join("HarborMailSvc.exe"),
        }
    }
}

fn entry() -> Entry {
    let mut app = fixture("Harbor Mail", "Harbor LLC", "", None, false);
    let path = unit(false).image.parent().unwrap().to_path_buf();
    app.icon = path.join("HarborMail.exe").display().to_string();
    app.location = Some(path);
    app
}

fn config(unit: &Unit) -> scm::Config {
    scm::Config {
        kind: unit.kind(),
        start: SERVICE_DEMAND_START,
        error: SERVICE_ERROR_NORMAL,
        image: if unit.driver() {
            format!(r"\??\{}", unit.image.display())
        } else {
            format!(r#""{}""#, unit.image.display())
        },
        display: if unit.driver() {
            "Harbor Mail Driver".into()
        } else {
            "Harbor Mail Service".into()
        },
        account: if unit.driver() {
            String::new()
        } else {
            "LocalSystem".into()
        },
        grouped: false,
        dependencies: false,
    }
}

fn marker() -> Stamp {
    Stamp {
        identity: crate::local::sha256(b"test").unwrap(),
        revision: 0,
    }
}

#[test]
fn match_requires_a_machine_product_and_specific_program_files_path() {
    let app = entry();
    let guard = Guard::new([&app].into_iter());
    for mut u in [unit(false), unit(true)] {
        assert!(u.valid() && u.owned_by(&app, &guard));
        let mut other = app.clone();
        other.source.key = "Another".into();
        assert!(!u.owned_by(&app, &Guard::new([&app, &other].into_iter())));
        let alias = if u.driver() {
            "Harbor Mail Drv"
        } else {
            "Harbor Mail Svc"
        };
        let other = fixture(alias, "Other", "", None, false);
        assert!(!u.owned_by(&app, &Guard::new([&app, &other].into_iter())));
        for (name, publisher, user) in [
            ("Harbor Mail", "Harbor LLC", true),
            ("Harbor Mail", "Microsoft Corporation", false),
            ("Unrelated", "Harbor LLC", false),
            ("Harbor Mail", "", false),
        ] {
            let mut e = app.clone();
            e.name = name.into();
            e.publisher = publisher.into();
            e.source.user = user;
            assert!(!u.owned_by(&e, &guard));
        }
        for name in [
            "Harbor",
            "HarborMailPlus",
            r"Other\HarborMail",
            "Windows",
            "HarborMailFilter",
            "HarborMail Security",
        ] {
            assert!(
                !Unit {
                    name: name.into(),
                    ..u.clone()
                }
                .valid()
            );
        }
        for image in [
            r"C:\Windows\System32\drivers\HarborMailDrv.sys",
            r"C:\Temp\Harbor Mail\HarborMailDrv.sys",
            r"\\server\apps\Harbor Mail\HarborMail.exe",
            r"C:\Program Files\Common Files\Harbor Mail\HarborMailSvc.exe",
            r"C:\Program Files\Other\HarborMailSvc.exe",
            r"C:\Program Files\Harbor Mail\Unrelated.exe",
            r"C:\Program Files\Harbor Mail\HarborMail.dll",
            r"C:\Program Files\Harbor Mail\..\HarborMailSvc.exe",
        ] {
            u.image = image.into();
            assert!(!u.valid(), "{image}");
        }
    }
}

#[test]
fn only_simple_manual_services_and_non_boot_kernel_drivers_pass() {
    for u in [unit(false), unit(true)] {
        let check = |c: &scm::Config| c.check(&u, SERVICE_DEMAND_START).is_ok();
        assert!(check(&config(&u)));
        for start in [
            SERVICE_BOOT_START,
            SERVICE_SYSTEM_START,
            SERVICE_AUTO_START,
            SERVICE_DISABLED,
        ] {
            assert!(!check(&scm::Config {
                start,
                ..config(&u)
            }));
        }
        for kind in [
            SERVICE_FILE_SYSTEM_DRIVER,
            SERVICE_WIN32_SHARE_PROCESS,
            SERVICE_RECOGNIZER_DRIVER,
            SERVICE_WIN32_OWN_PROCESS | SERVICE_INTERACTIVE_PROCESS,
        ] {
            assert!(!check(&scm::Config { kind, ..config(&u) }));
        }
        for c in [
            scm::Config {
                dependencies: true,
                ..config(&u)
            },
            scm::Config {
                grouped: true,
                ..config(&u)
            },
            scm::Config {
                error: SERVICE_ERROR_SEVERE,
                ..config(&u)
            },
            scm::Config {
                display: "Another Product".into(),
                ..config(&u)
            },
            scm::Config {
                account: "custom".into(),
                ..config(&u)
            },
            scm::Config {
                image: format!("{} --run", config(&u).image),
                ..config(&u)
            },
            scm::Config {
                image: r"%ProgramFiles%\Harbor Mail\HarborMailSvc.exe".into(),
                ..config(&u)
            },
        ] {
            assert!(!check(&c));
        }
        if !u.driver() {
            assert!(!check(&scm::Config {
                image: u.image.display().to_string(),
                ..config(&u)
            }));
        }
    }
}

fn set_number(path: &str, name: &str, value: u32) {
    assert!(path.starts_with(r"Software\FoxFixture"));
    assert_eq!(
        unsafe {
            RegSetKeyValueW(
                HKEY_CURRENT_USER,
                wide(path).as_ptr(),
                wide(name).as_ptr(),
                REG_DWORD,
                value.to_le_bytes().as_ptr().cast(),
                4,
            )
        },
        0
    );
}

fn create(path: &str, c: &scm::Config) -> TestKey {
    let mut values = vec![
        ("ImagePath", c.image.clone()),
        ("DisplayName", c.display.clone()),
    ];
    if !c.account.is_empty() {
        values.push(("ObjectName", c.account.clone()));
    }
    let key = TestKey::create(path.to_owned(), &values);
    for (name, n) in [
        ("Type", c.kind),
        ("Start", c.start),
        ("ErrorControl", c.error),
    ] {
        set_number(path, name, n);
    }
    key
}

#[test]
fn only_exclusive_service_images_become_candidates_and_folder_stays_protected() {
    let (base, _owner) = test_settings_key();
    let (svc, drv) = (unit(false), unit(true));
    let _s = create(&format!(r"{base}\{}", svc.name), &config(&svc));
    let _d = create(&format!(r"{base}\{}", drv.name), &config(&drv));
    let root = Reader::open(true, KEY_WOW64_64KEY, &base).unwrap();
    let app = entry();
    let guard = Guard::new([&app].into_iter());
    let apps = [&app];
    for gate in 0..6 {
        let mut p = Probe::new(&apps, &guard, true);
        let folder = rules::reference_path(app.location.as_deref().unwrap());
        p.protected.insert(folder.clone(), None);
        assert!(p.services(&root));
        assert!(p.protected[&folder].is_some());
        assert_eq!(p.report.findings.len(), 2);
        assert_eq!(p.service_images.len(), 2);
        if gate == 1 {
            p.service_inventory_incomplete = true
        }
        if gate == 2 {
            p.system_unknown = true
        }
        if gate == 3 {
            p.report.truncated = true
        }
        if gate == 4 {
            p.reference(Kind::Service, "other service".into(), &svc.image);
            p.reference(Kind::SharedDll, "shared".into(), &drv.image);
        }
        let mut items = Vec::new();
        p.promote(&mut items, gate == 5, |u| {
            assert!(u.valid());
            let key = root.child(&u.name).unwrap();
            registration::check(&key, u, &config(u))
        });
        if gate == 0 {
            assert!(p.report.findings.is_empty());
            assert_eq!(items.len(), 2);
            let mut keep = cleanup::KeepList::default();
            for item in &items {
                assert!(item.service() && item.deep_match() && !item.kept(&keep));
                keep.add(item.keep_path().unwrap());
                assert!(item.kept(&keep));
            }
        } else {
            assert!(items.is_empty() && p.report.findings.iter().all(|row| row.protected));
        }
    }
}

#[test]
fn manual_disabled_round_trip_on_volatile_keys_refuses_replaced_or_extended_config() {
    let (base, _owner) = test_settings_key();
    for u in [unit(false), unit(true)] {
        let path = format!(r"{base}\{}", u.name);
        let _fixture = create(&path, &config(&u));
        let key = Reader::open(true, KEY_WOW64_64KEY, &path).unwrap();
        let inspect = |start| {
            registration::check(
                &key,
                &u,
                &scm::Config {
                    start,
                    ..config(&u)
                },
            )
        };
        let stamp = inspect(SERVICE_DEMAND_START).unwrap();
        let apply = |restore| {
            switch(&stamp, restore, &mut false, inspect, |n| {
                set_number(&path, "Start", n);
                Ok(())
            })
        };
        apply(false).unwrap();
        assert_eq!(key.number("Start").unwrap(), Some(SERVICE_DISABLED));
        assert!(apply(false).is_err());
        set_number(&path, "ErrorControl", 0);
        assert!(apply(true).is_err());
        assert_eq!(key.number("Start").unwrap(), Some(SERVICE_DISABLED));
        set_number(&path, "ErrorControl", SERVICE_ERROR_NORMAL);
        apply(true).unwrap();
        assert_eq!(stamp, inspect(SERVICE_DEMAND_START).unwrap());
        assert_eq!(key.text("ImagePath").unwrap().unwrap(), config(&u).image);
        for extra in [
            "Parameters",
            "Enum",
            "StartOverride",
            "Instances",
            "TriggerInfo",
        ] {
            let _extra = TestKey::create(format!(r"{path}\{extra}"), &[]);
            assert!(apply(false).is_err());
        }
        set_number(&path, "LaunchProtected", 1);
        assert!(apply(false).is_err());
        assert_eq!(key.number("Start").unwrap(), Some(SERVICE_DEMAND_START));
    }
}

#[test]
fn malformed_and_case_insensitive_device_filter_lists_are_protected() {
    let list = |names: &str| {
        (
            REG_MULTI_SZ,
            names
                .encode_utf16()
                .flat_map(u16::to_le_bytes)
                .collect::<Vec<u8>>(),
        )
    };
    assert!(registration::filter_list(&list("Other\0Driver\0\0"), "HarborMailDrv").is_ok());
    for data in [
        list("Other\0HARBORMAILDRV\0\0"),
        list("Other\0\0Unexpected\0\0"),
        list("Other\0"),
        (REG_BINARY, vec![0; 4]),
        (REG_MULTI_SZ, vec![0; 5]),
    ] {
        assert!(registration::filter_list(&data, "HarborMailDrv").is_err());
    }
}

#[test]
fn changed_snapshot_or_unconfirmed_write_never_authorizes_another_change() {
    use std::cell::Cell;
    let called = Cell::new(false);
    let changed = || Stamp {
        identity: crate::local::sha256(b"new").unwrap(),
        revision: 0,
    };
    let mut uncertain = false;
    for restore in [false, true] {
        let other = |_: u32| Ok(changed());
        assert!(
            switch(&marker(), restore, &mut uncertain, other, |_| {
                called.set(true);
                Ok(())
            })
            .is_err()
        );
        assert!(!called.get() && !uncertain);
    }
    let read = |_| {
        if called.get() {
            Err(UNKNOWN)
        } else {
            Ok(marker())
        }
    };
    assert!(
        switch(&marker(), false, &mut uncertain, read, |_| {
            called.set(true);
            Ok(())
        })
        .is_err()
    );
    assert!(uncertain);
}

#[test]
#[ignore = "Read-only aggregate of SCM queries and device filter coverage; never opens write handles"]
fn desktop_service_coverage() {
    let root = registration::control_set().unwrap();
    let services = root.child("Services").unwrap();
    let mut totals = [0usize; 2];
    let mut stopped = [0usize; 2];
    let mut independent = [0usize; 2];
    let mut inaccessible = 0;
    for i in 0..16384 {
        let Some(name) = services.name(i, false).unwrap() else {
            break;
        };
        let Ok(handle) = scm::Service::open(&name, false) else {
            inaccessible += 1;
            continue;
        };
        let Ok(c) = handle.config() else { continue };
        let d = match c.kind {
            SERVICE_WIN32_OWN_PROCESS => 0,
            SERVICE_KERNEL_DRIVER => 1,
            _ => continue,
        };
        totals[d] += 1;
        let u = Unit {
            name,
            image: if d == 1 { "example.sys" } else { "example.exe" }.into(),
        };
        if c.start == SERVICE_DEMAND_START && handle.stopped(&u).is_ok() {
            stopped[d] += 1;
            if handle.independent(&u).is_ok() {
                independent[d] += 1
            }
        }
    }
    let no_filter = registration::check_filters(&root, "FoxFixtureNoSuchDriver").is_ok();
    let apps = [entry()];
    let guard = Guard::new(apps.iter());
    let entries = [&apps[0]];
    let mut probe = Probe::new(&entries, &guard, true);
    let complete = probe.system_references();
    println!(
        "SCM read-only [own process, kernel driver]: queried {totals:?}, manual stopped {stopped:?}, passed dependency queries {independent:?}, inaccessible {inaccessible}, device filter inventory {no_filter}, system scan {complete}, incomplete direct image inventory {}, unreadable references {}",
        probe.service_inventory_incomplete, probe.report.unreadable
    );
    assert!(totals[0] > 0 && totals[1] > 0);
}
