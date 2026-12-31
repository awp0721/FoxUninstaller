//! Synthetic, volatile HKCU keys only. No real classes, handlers or DLL counts.
use super::*;
use crate::cleanup::{TestKey, deep::components::tests::example, new_id, test_settings_key};

fn sz(s: &str) -> Vec<u8> {
    wide(s).into_iter().flat_map(u16::to_le_bytes).collect()
}

struct Fixture {
    b: Binding,
    path: KeyPath,
    archive: String,
    _owner: TestKey,
}
impl Fixture {
    fn new(slot: Slot) -> Self {
        let (base, owner) = test_settings_key();
        let b = example(slot);
        let prefix = format!(r"{base}\Mock");
        let path = KeyPath {
            user: true,
            view: KEY_WOW64_64KEY,
            registration: false,
            path: format!(r"{prefix}\{}", b.path().path),
        };
        let root = format!(r"{prefix}\{}", b.base());
        let archive = format!(r"{base}\Backups");
        // Hold the volatile root for the test. Children are removed by its guard.
        let create = |path: &str| {
            assert!(path.starts_with(r"Software\FoxFixture"));
            let mut key = null_mut();
            result(unsafe {
                RegCreateKeyExW(
                    HKEY_CURRENT_USER,
                    wide(path).as_ptr(),
                    0,
                    null(),
                    REG_OPTION_VOLATILE,
                    KEY_ALL_ACCESS | KEY_WOW64_64KEY,
                    null(),
                    &mut key,
                    null_mut(),
                )
            })
            .unwrap();
            Key(key)
        };
        let key = create(&path.path);
        let _backup = create(&archive);
        let dir = create(&root);
        let file = b.file.to_str().unwrap();
        match slot {
            Slot::Inproc | Slot::Local => {
                dir.set("", REG_SZ, &sz("Harbor Mail Class")).unwrap();
                if slot == Slot::Inproc {
                    key.set("", REG_SZ, &sz(file)).unwrap();
                    key.set("ThreadingModel", REG_SZ, &sz("Both")).unwrap();
                } else {
                    key.set("", REG_SZ, &sz(&format!(r#""{file}""#))).unwrap()
                }
            }
            Slot::Application | Slot::ProgId => {
                dir.set("FriendlyAppName", REG_SZ, &sz("Harbor Mail"))
                    .unwrap();
                key.set("", REG_SZ, &sz(&format!(r#""{file}" "%1""#)))
                    .unwrap();
            }
            Slot::Layers => {
                key.set(file, REG_SZ, &sz("~ WIN7RTM HIGHDPIAWARE"))
                    .unwrap();
                key.set(r"E:\Other\Other.exe", REG_SZ, &sz("~ RUNASADMIN"))
                    .unwrap();
            }
            Slot::Display => {
                key.set(&b.company_field(), REG_SZ, &sz("Harbor LLC"))
                    .unwrap();
                key.set(&b.title_field(), REG_SZ, &sz("Harbor Mail"))
                    .unwrap();
                key.set(r"E:\Other\Other.exe.FriendlyAppName", REG_SZ, &sz("Other"))
                    .unwrap();
            }
            Slot::Shared => {
                key.set(file, REG_DWORD, &0u32.to_le_bytes()).unwrap();
                key.set(r"E:\Other\Other.dll", REG_DWORD, &8u32.to_le_bytes())
                    .unwrap();
            }
        }
        Self {
            b,
            path,
            archive,
            _owner: owner,
        }
    }

    fn key(&self) -> Key {
        Key::open(&self.path, KEY_READ | KEY_WRITE).unwrap()
    }
    fn root(&self) -> String {
        let levels = match self.b.slot {
            Slot::Inproc | Slot::Local => 2,
            Slot::Application | Slot::ProgId => 4,
            Slot::Layers | Slot::Display | Slot::Shared => 0,
        };
        let mut path = self.path.clone();
        for _ in 0..levels {
            path = parent(&path).unwrap()
        }
        assert!(path.user && path.path.starts_with(r"Software\FoxFixture"));
        path.path
    }
    fn scan(&self) -> (Vec<crate::cleanup::Candidate>, crate::cleanup::deep::Report) {
        let root = Reader::open(true, self.path.view, &self.root()).unwrap();
        crate::cleanup::deep::components::tests::inventory(&self.b, &root, |binding| {
            binding.inspect_at(&self.path)
        })
    }
    fn backup(&self) -> Key {
        Key::open(
            &KeyPath {
                path: self.archive.clone(),
                ..self.path.clone()
            },
            KEY_READ | KEY_WRITE,
        )
        .unwrap()
    }
    fn apply(&self, id: &str, stamp: &Stamp, op: Change) -> io::Result<()> {
        assert!(self.path.user && self.path.path.starts_with(r"Software\FoxFixture"));
        self.b.transfer(&self.path, &self.archive, id, stamp, op)
    }
}

#[test]
fn single_value_round_trips_and_purge_never_touches_a_replacement() {
    for slot in [
        Slot::Local,
        Slot::Inproc,
        Slot::Application,
        Slot::ProgId,
        Slot::Shared,
        Slot::Layers,
        Slot::Display,
    ] {
        let f = Fixture::new(slot);
        let id = new_id().unwrap();
        let (items, report) = f.scan();
        assert_eq!(items.len(), 1, "{slot:?} {report:?}");
        assert!(items[0].binding() && report.findings.is_empty());
        let stamp = items[0].stamp.clone();
        let (ref name, _) = f.b.value().unwrap();
        let raw = f.b.original(&f.key()).unwrap();
        f.apply(&id, &stamp, Change::Isolate).unwrap();
        assert!(f.key().value(name).unwrap().is_none());
        let (ty, saved) = f.backup().bounded_value(&id, LIMIT).unwrap().unwrap();
        assert_eq!(ty, REG_BINARY);
        if raw.len() > 4 {
            assert!(!saved.windows(raw.len()).any(|bytes| bytes == raw))
        }
        if slot == Slot::Inproc {
            assert_eq!(
                optional_string(&f.key(), "ThreadingModel")
                    .unwrap()
                    .unwrap(),
                "Both"
            );
        }
        f.key().set(name, REG_SZ, &sz("other software")).unwrap();
        assert_eq!(
            f.apply(&id, &stamp, Change::Restore).unwrap_err().kind(),
            io::ErrorKind::AlreadyExists
        );
        f.key().remove(name).unwrap();
        f.apply(&id, &stamp, Change::Restore).unwrap();
        assert_eq!(f.b.original(&f.key()).unwrap(), raw);
        assert!(f.backup().value(&id).unwrap().is_none());
        f.apply(&id, &stamp, Change::Isolate).unwrap();
        f.key().set(name, REG_SZ, &sz("other software")).unwrap();
        f.apply(&id, &stamp, Change::Purge).unwrap();
        assert_eq!(
            optional_string(&f.key(), name).unwrap().unwrap(),
            "other software"
        );
        if slot == Slot::Layers {
            assert_eq!(
                optional_string(&f.key(), r"E:\Other\Other.exe")
                    .unwrap()
                    .as_deref(),
                Some("~ RUNASADMIN")
            );
        }
        if slot == Slot::Display {
            assert_eq!(
                optional_string(&f.key(), r"E:\Other\Other.exe.FriendlyAppName")
                    .unwrap()
                    .as_deref(),
                Some("Other")
            );
        }
        if slot == Slot::Shared {
            assert_eq!(
                f.key().value(r"E:\Other\Other.dll").unwrap().unwrap(),
                (REG_DWORD, 8u32.to_le_bytes().to_vec())
            );
        }
    }
}

#[test]
fn ambiguous_names_for_one_file_never_select_the_plain_value() {
    for slot in [Slot::Layers, Slot::Display] {
        let f = Fixture::new(slot);
        let file = f.b.file.display();
        let alias = if slot == Slot::Layers {
            format!(r#""{file}" --extra"#)
        } else {
            format!(r#""{file}".FriendlyAppName"#)
        };
        f.key().set(&alias, REG_SZ, &sz("other")).unwrap();
        let (items, report) = f.scan();
        assert!(items.is_empty() && report.findings[0].protected);
        assert!(!format!("{report:?}").contains("--extra"));
    }
}

#[test]
fn compatibility_rejects_privilege_flags_custom_data_and_changes_after_review() {
    let f = Fixture::new(Slot::Layers);
    let key = f.key();
    let name = f.b.file.to_str().unwrap();
    let id = new_id().unwrap();
    let stamp = f.b.inspect_at(&f.path).unwrap();
    for setting in [
        "~ RUNASADMIN",
        "~ HIGHDPIAWARE RUNASINVOKER",
        "RUNASHIGHEST",
        "~ WIN7RTM CUSTOM",
        "~ WIN7RTM WIN8RTM",
        "DPIUNAWARE HIGHDPIAWARE",
        "~ WIN7RTM\tDISABLEDWM",
        "WIN7RTM ",
        "",
        "~",
    ] {
        key.set(name, REG_SZ, &sz(setting)).unwrap();
        let (items, report) = f.scan();
        assert!(
            items.is_empty() && report.findings[0].protected,
            "{setting}"
        );
        assert!(f.apply(&id, &stamp, Change::Isolate).is_err());
        assert_eq!(
            optional_string(&key, name).unwrap().as_deref(),
            Some(setting)
        );
    }
    for (ty, raw) in [
        (REG_EXPAND_SZ, sz("WIN7RTM")),
        (REG_BINARY, sz("WIN7RTM")),
        (REG_SZ, sz("WIN7RTM\0WIN8RTM")),
        (REG_SZ, vec![0xff]),
    ] {
        key.set(name, ty, &raw).unwrap();
        assert!(f.scan().0.is_empty());
    }
    key.set(name, REG_SZ, &sz("~ WIN8RTM")).unwrap();
    assert_eq!(f.scan().0.len(), 1);
    assert!(f.apply(&id, &stamp, Change::Isolate).is_err());
    assert!(f.backup().value(&id).unwrap().is_none());
    assert_eq!(
        optional_string(&key, name).unwrap().as_deref(),
        Some("~ WIN8RTM")
    );
}

#[test]
fn display_pair_conflicts_cannot_partially_write_or_overwrite() {
    let f = Fixture::new(Slot::Display);
    let (title, company) = (f.b.title_field(), f.b.company_field());
    let key = f.key();
    let id = new_id().unwrap();
    let stamp = f.b.inspect_at(&f.path).unwrap();
    for (field, ty, data) in [
        (&company, REG_SZ, "Different LLC"),
        (&company, REG_EXPAND_SZ, "Harbor LLC"),
        (&title, REG_SZ, "Harbor Mail Plus"),
        (&title, REG_SZ, "@shell32.dll,-1"),
        (&title, REG_DWORD, "Harbor Mail"),
    ] {
        let old = key.value(field).unwrap().unwrap().1;
        key.set(field, ty, &sz(data)).unwrap();
        assert!(f.scan().0.is_empty());
        assert!(f.apply(&id, &stamp, Change::Isolate).is_err());
        assert!(key.value(&company).unwrap().is_some() && key.value(&title).unwrap().is_some());
        assert!(f.backup().value(&id).unwrap().is_none());
        key.set(field, REG_SZ, &old).unwrap();
    }
    let extra = format!("{}.OtherField", f.b.file.display());
    key.set(&extra, REG_BINARY, b"unrecognized").unwrap();
    assert!(f.scan().0.is_empty());
    key.remove(&extra).unwrap();
    key.remove(&title).unwrap();
    assert!(f.scan().0.is_empty(), "company alone is ambiguous");
    key.set(&title, REG_SZ, &sz("Harbor Mail")).unwrap();
    f.apply(&id, &stamp, Change::Isolate).unwrap();
    assert!(key.value(&title).unwrap().is_none() && key.value(&company).unwrap().is_none());
    key.set(&company, REG_SZ, &sz("New owner")).unwrap();
    assert_eq!(
        f.apply(&id, &stamp, Change::Restore).unwrap_err().kind(),
        io::ErrorKind::AlreadyExists
    );
    assert!(key.value(&title).unwrap().is_none());
    assert_eq!(
        optional_string(&key, &company).unwrap().as_deref(),
        Some("New owner")
    );
    key.remove(&company).unwrap();
    f.apply(&id, &stamp, Change::Restore).unwrap();
    assert_eq!(
        optional_string(&key, &company).unwrap().as_deref(),
        Some("Harbor LLC")
    );
    assert_eq!(
        optional_string(&key, &title).unwrap().as_deref(),
        Some("Harbor Mail")
    );
}

#[test]
fn standalone_cache_title_cannot_adopt_a_later_publisher() {
    let mut f = Fixture::new(Slot::Display);
    let company = f.b.company_field();
    let key = f.key();
    key.remove(&company).unwrap();
    f.b.name.clear();
    let (items, _) = f.scan();
    assert_eq!(items.len(), 1);
    let stamp = &items[0].stamp;
    let id = new_id().unwrap();
    key.set(&company, REG_SZ, &sz("New owner")).unwrap();
    assert!(f.apply(&id, stamp, Change::Isolate).is_err());
    key.remove(&company).unwrap();
    f.apply(&id, stamp, Change::Isolate).unwrap();
    key.set(&company, REG_SZ, &sz("New owner")).unwrap();
    assert!(f.apply(&id, stamp, Change::Restore).is_err());
    f.apply(&id, stamp, Change::Purge).unwrap();
    assert!(key.value(&f.b.title_field()).unwrap().is_none());
    assert_eq!(
        optional_string(&key, &company).unwrap().as_deref(),
        Some("New owner")
    );
}

#[test]
fn direct_extension_commands_and_secondary_server_paths_are_protection_only() {
    for (slot, sub, name) in [
        (Slot::ProgId, r".other\shell\open\command", ""),
        (
            Slot::Local,
            r"{DD31DD28-7301-435D-B9E2-CB674E836400}\LocalServer32",
            "ServerExecutable",
        ),
    ] {
        let f = Fixture::new(slot);
        let value = if name.is_empty() {
            format!(r#""{}" "%1""#, f.b.file.display())
        } else {
            f.b.file.display().to_string()
        };
        let _conflict = TestKey::create(format!(r"{}\{sub}", f.root()), &[(name, value)]);
        let (items, report) = f.scan();
        assert!(items.is_empty());
        assert_eq!(report.findings.len(), 1);
        assert!(report.findings[0].protected);
        assert_eq!(report.findings[0].additional.len(), 1);
    }
}

#[test]
fn counters_are_strictly_dword_zero_and_changed_counts_abort_isolation() {
    let f = Fixture::new(Slot::Shared);
    let id = new_id().unwrap();
    let stamp = f.b.inspect_at(&f.path).unwrap();
    let (ref name, _) = f.b.value().unwrap();
    for (ty, count) in [
        (REG_DWORD, 1u32),
        (REG_DWORD, 2),
        (REG_DWORD, u32::MAX),
        (REG_BINARY, 0),
        (REG_SZ, 0),
    ] {
        f.key().set(name, ty, &count.to_le_bytes()).unwrap();
        let (items, report) = f.scan();
        assert!(items.is_empty() && report.findings[0].protected);
        if ty == REG_DWORD {
            assert!(
                report.findings[0]
                    .reason
                    .contains(&format!("计数为 {count}"))
            );
        }
        assert!(f.b.inspect_at(&f.path).is_err());
        assert!(f.apply(&id, &stamp, Change::Isolate).is_err());
        assert_eq!(
            f.key().value(name).unwrap().unwrap(),
            (ty, count.to_le_bytes().to_vec())
        );
        assert!(f.backup().value(&id).unwrap().is_none());
    }
}

#[test]
fn changed_class_shape_or_metadata_and_complex_verbs_never_pass() {
    let f = Fixture::new(Slot::Inproc);
    let id = new_id().unwrap();
    let stamp = f.b.inspect_at(&f.path).unwrap();
    let clsid = parent(&f.path).unwrap();
    let root = Key::open(&clsid, KEY_READ | KEY_WRITE).unwrap();
    for field in ["AppID", "LocalService", "TreatAs"] {
        root.set(field, REG_SZ, &sz("other")).unwrap();
        assert!(f.apply(&id, &stamp, Change::Isolate).is_err());
        root.remove(field).unwrap();
    }
    for branch in [
        "ProgID",
        "TypeLib",
        "LocalServer32",
        "InprocHandler32",
        "Implemented Categories",
    ] {
        let _key = TestKey::create(format!(r"{}\{branch}", clsid.path), &[]);
        assert!(f.b.inspect_at(&f.path).is_err());
    }
    f.apply(&id, &stamp, Change::Isolate).unwrap();
    f.key()
        .set("ThreadingModel", REG_SZ, &sz("Apartment"))
        .unwrap();
    assert!(f.apply(&id, &stamp, Change::Restore).is_err());
    assert!(f.key().value("").unwrap().is_none());
    f.backup().set(&id, REG_BINARY, b"invalid").unwrap();
    assert!(f.apply(&id, &stamp, Change::Purge).is_err());
    assert!(f.apply(&id, &stamp, Change::Restore).is_err());
    let app = Fixture::new(Slot::Application);
    let key = app.key();
    let clean = app.b.original(&key).unwrap();
    for text in [
        r#"cmd /c "%1""#,
        r#""E:\Other\Other.exe" "%1""#,
        &format!(r#""{}" --other "%1""#, app.b.file.display()),
    ] {
        key.set("", REG_SZ, &sz(text)).unwrap();
        assert!(app.b.inspect_at(&app.path).is_err());
    }
    key.set("", REG_SZ, &clean).unwrap();
    let open = parent(&app.path).unwrap();
    let shell = parent(&open).unwrap();
    for (path, field) in [
        (&app.path, "DelegateExecute"),
        (&open, "ExplorerCommandHandler"),
        (&parent(&shell).unwrap(), "URL Protocol"),
    ] {
        let k = Key::open(path, KEY_READ | KEY_WRITE).unwrap();
        k.set(field, REG_SZ, &sz("")).unwrap();
        assert!(app.b.inspect_at(&app.path).is_err());
        k.remove(field).unwrap();
    }
    assert!(app.b.inspect_at(&app.path).is_ok());
}
