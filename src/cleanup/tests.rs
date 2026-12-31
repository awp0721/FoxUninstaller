//! Only GUID-named fixtures created here may be changed by these tests.
use super::*;
use crate::{catalog::fixture, wide};
use std::{
    fs,
    path::Path,
    ptr::{null, null_mut},
};
use windows_sys::Win32::System::Registry::*;

mod directories;
mod links;
mod verified;

fn isolate_in(
    chosen: Vec<Candidate>,
    mode: Mode,
    entries: &[Entry],
    roots: &Roots,
    vault: &Vault,
    keep: &KeepList,
    before: &[Entry],
) -> io::Result<Report> {
    isolate_checked(chosen, mode, entries, (roots, vault), keep, before, None)
}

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

pub(crate) fn sample_deep_scan() -> Scan {
    let mut scan = sample_scan();
    let row = &mut scan.items[0];
    row.entry.icon = r"C:\Program Files\Harbor Mail\HarborMail.exe".into();
    row.entry.location = Some(r"C:\Program Files\Harbor Mail".into());
    row.target = Target::VerifiedKey(KeyPath {
        user: true,
        view: KEY_WOW64_64KEY,
        registration: false,
        path: format!(r"{}\HarborMail.exe", rules::APP_PATHS),
    });
    scan.shared[0].1.path = r"C:\ProgramData\Harbor\Shared".into();
    scan
}

pub(crate) fn sample_private_data() -> Scan {
    let mut scan = sample_deep_scan();
    scan.shared.clear();
    let mut entry = scan.items[0].entry.clone();
    entry.source.user = false;
    entry.publisher = "Harbor LLC".into();
    entry.version = "3.1.0".into();
    scan.items = [
        Target::VerifiedFolder(r"C:\Users\Example\AppData\Local\HarborMail".into(), Contents::Cache),
        Target::Shortcut(r"C:\ProgramData\Microsoft\Windows\Start Menu\Programs\Harbor\HarborMail\3.1.0\Harbor Mail.lnk".into()),
        Target::VerifiedKey(KeyPath { user: true, view: KEY_WOW64_64KEY, registration: false,
            path: r"Software\Harbor\HarborMail".into() }),
    ].into_iter().map(|target| Candidate {
        entry: entry.clone(), target, stamp: Stamp { identity: String::new(), revision: 0 },
    }).collect();
    for (kind, address, reason, protected) in [
        (
            deep::Kind::Folder,
            r"C:\ProgramData\Harbor",
            "其他软件也在使用这个目录，已保护。",
            true,
        ),
        (
            deep::Kind::Preferences,
            r"HKCU\Software\Harbor LLC\Harbor Mail",
            "下级键中发现另一款软件的程序路径，已保护整个注册表键。",
            true,
        ),
        (
            deep::Kind::Folder,
            r"C:\Users\Example\AppData\Roaming\HarborMail",
            "仅名称相符，未能从产品设置核实缓存或日志路径。",
            false,
        ),
    ] {
        scan.deep.findings.push(deep::Finding {
            reference: None,
            source: entry.source.clone(),
            app: entry.name.clone(),
            kind,
            address: address.into(),
            additional: vec![],
            reason: reason.into(),
            protected,
        });
    }
    scan
}

pub(crate) fn sample_startup() -> (Scan, Record) {
    let mut scan = sample_deep_scan();
    let entry = scan.items[0].entry.clone();
    let targets = [
        Target::Run(keys::RunValue{user:true,view:KEY_WOW64_64KEY,name:"Harbor Mail".into()}),
        Target::Task(r"\Harbor Mail Update".into()),
        Target::StartupLink(r"C:\Users\Example\AppData\Roaming\Microsoft\Windows\Start Menu\Programs\Startup\Harbor Mail.lnk".into()),
    ];
    scan.items = targets
        .into_iter()
        .map(|target| Candidate {
            entry: entry.clone(),
            target,
            stamp: Stamp {
                identity: crate::local::sha256(b"fixture").unwrap(),
                revision: 0,
            },
        })
        .collect();
    for (kind, address, why) in [
        (
            deep::Kind::Task,
            r"\Harbor LLC\Shared maintenance　·　操作 1",
            "存在多项操作，保留原任务。",
        ),
        (
            deep::Kind::Startup,
            r"HKCU\Software\Microsoft\Windows\CurrentVersion\RunOnce  [64 位]　·　Harbor Setup",
            "一次性启动项可能用于完成安装，已保留。",
        ),
    ] {
        scan.deep.findings.push(deep::Finding {
            reference: None,
            source: entry.source.clone(),
            app: entry.name.clone(),
            kind,
            address: address.into(),
            additional: vec![],
            reason: why.into(),
            protected: false,
        });
    }
    let record = Record {
        id: new_id().unwrap(),
        name: entry.name,
        date: "2026-03-18 11:00:00".into(),
        target: scan.items[1].target.clone(),
        stamp: scan.items[1].stamp.clone(),
    };
    (scan, record)
}

pub(crate) fn sample_services() -> (Scan, Vec<Record>) {
    let root = rules::known(&windows_sys::Win32::UI::Shell::FOLDERID_ProgramFiles)
        .unwrap()
        .join("Harbor Mail");
    let mut entry = fixture("Harbor Mail", "Harbor LLC", "", None, false);
    entry.icon = root.join("HarborMail.exe").display().to_string();
    entry.location = Some(root.clone());
    let mut scan = Scan::default();
    let mut records = Vec::new();
    for (name, file) in [
        ("HarborMailService", "HarborMailSvc.exe"),
        ("HarborMailDriver", "HarborMailDrv.sys"),
    ] {
        let target = Target::Service(deep::services::Unit {
            name: name.into(),
            image: root.join(file),
        });
        let stamp = Stamp {
            identity: crate::local::sha256(name.as_bytes()).unwrap(),
            revision: 0,
        };
        records.push(Record {
            id: new_id().unwrap(),
            name: entry.name.clone(),
            date: "2026-03-18 11:00:00".into(),
            target: target.clone(),
            stamp: stamp.clone(),
        });
        scan.items.push(Candidate {
            entry: entry.clone(),
            target,
            stamp,
        });
    }
    for (kind, name, reason) in [
        (
            deep::Kind::Service,
            "HarborShared",
            "其他服务仍依赖此项，已保护。",
        ),
        (
            deep::Kind::Driver,
            "HarborFilter",
            "设备过滤器引用此驱动，已保护。",
        ),
        (deep::Kind::Service, "HarborSync", "服务正在运行，已保护。"),
        (
            deep::Kind::Driver,
            "HarborBoot",
            "系统启动所需的驱动，已保护。",
        ),
    ] {
        scan.deep.findings.push(deep::Finding {
            reference: None,
            source: entry.source.clone(),
            app: entry.name.clone(),
            kind,
            address: format!(r"HKLM\SYSTEM\CurrentControlSet\Services\{name}　·　ImagePath"),
            additional: vec![],
            reason: reason.into(),
            protected: true,
        });
    }
    (scan, records)
}

pub(crate) fn sample_components() -> (Scan, Vec<Record>) {
    use deep::components::{Slot, tests::example};
    let mut scan = Scan::default();
    let mut records = Vec::new();
    for (slot, product) in [
        (Slot::Inproc, "Harbor Studio"),
        (Slot::Application, "Harbor Mail"),
        (Slot::Shared, "Harbor Notes"),
    ] {
        let mut b = example(slot);
        if !b.user {
            b.file = b
                .file
                .parent()
                .unwrap()
                .parent()
                .unwrap()
                .join(product)
                .join(format!("{}.dll", product.replace(' ', "")));
        }
        let mut entry = fixture(product, "Harbor LLC", "", None, b.user);
        entry.location = b.file.parent().map(Path::to_owned);
        let target = Target::Binding(b);
        let stamp = Stamp {
            identity: crate::local::sha256(product.as_bytes()).unwrap(),
            revision: 0,
        };
        records.push(Record {
            id: new_id().unwrap(),
            name: product.into(),
            date: "2026-03-18 11:00:00".into(),
            target: target.clone(),
            stamp: stamp.clone(),
        });
        scan.items.push(Candidate {
            entry,
            target,
            stamp,
        });
    }
    for (app, kind, path, reason) in [
        (
            "Harbor Studio",
            deep::Kind::Com,
            r"HKLM\Software\Classes\CLSID\{FD9EAF40-32F3-4011-8225-555C9260BF09}\LocalServer32",
            "其他组件仍引用这个类，已保护。",
        ),
        (
            "Harbor Mail",
            deep::Kind::Association,
            r"HKCU\Software\Classes\HarborMail.File\shell\open\command",
            "当前默认打开方式仍在使用此命令，已保护。",
        ),
        (
            "Harbor Notes",
            deep::Kind::SharedDll,
            r"HKLM\Software\Microsoft\Windows\CurrentVersion\SharedDLLs　·　C:\Program Files\Harbor Notes\Format.dll",
            "引用计数为 1，无法核实最后一个引用的归属。",
        ),
    ] {
        scan.deep.findings.push(deep::Finding {
            reference: None,
            source: fixture(app, "", "", None, true).source,
            app: app.into(),
            kind,
            address: path.into(),
            additional: vec![],
            reason: reason.into(),
            protected: true,
        });
    }
    (scan, records)
}

pub(crate) fn sample_program_settings() -> (Scan, Vec<Record>) {
    use deep::components::{Slot, tests::example};
    let mut scan = Scan::default();
    let mut records = Vec::new();
    let file = example(Slot::Local).file;
    let mut entry = fixture("Harbor Mail", "Harbor LLC", "", None, false);
    entry.source.view = KEY_WOW64_64KEY;
    entry.location = file.parent().map(Path::to_owned);
    entry.icon = file.display().to_string();
    for slot in [Slot::Layers, Slot::Display] {
        let mut b = example(slot);
        b.file = file.clone();
        b.user = slot == Slot::Display;
        let target = Target::Binding(b);
        let stamp = Stamp {
            identity: crate::local::sha256(target.address().as_bytes()).unwrap(),
            revision: 0,
        };
        records.push(Record {
            id: new_id().unwrap(),
            name: entry.name.clone(),
            date: "2026-03-18 11:00:00".into(),
            target: target.clone(),
            stamp: stamp.clone(),
        });
        scan.items.push(Candidate {
            entry: entry.clone(),
            target,
            stamp,
        });
    }
    for (slot, app, reason) in [
        (
            Slot::Layers,
            "Harbor Studio",
            "兼容性设置涉及权限、未知选项或异常数据，整条保留。",
        ),
        (
            Slot::Display,
            "Harbor Notes",
            "显示名或发布者不符、字段不完整或含其他设置，已保护。",
        ),
        (
            Slot::Display,
            "Harbor Reader",
            "缺少可核实的程序显示名，仅有发布者不能确认归属。",
        ),
        (
            Slot::Layers,
            "Harbor Chat",
            "原文件仍存在，或无法确认文件确实缺失。",
        ),
    ] {
        let mut b = example(slot);
        b.file = file
            .parent()
            .unwrap()
            .parent()
            .unwrap()
            .join(app)
            .join(format!("{}.exe", app.replace(' ', "")));
        scan.deep.findings.push(deep::Finding {
            reference: None,
            source: fixture(app, "", "", None, true).source,
            app: app.into(),
            kind: if slot == Slot::Layers {
                deep::Kind::Compatibility
            } else {
                deep::Kind::MuiCache
            },
            address: b.address(),
            additional: vec![],
            reason: reason.into(),
            protected: true,
        });
    }
    (scan, records)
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
                ..Roots::default()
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
    pub(super) fn create(path: String, values: &[(&str, String)]) -> Self {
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
fn publisher_registry_residue_round_trip_preserves_nested_values_and_other_products() {
    // Everything, including the renamed backup, stays below one volatile HKCU fixture.
    let temp = Temp::new();
    let (vendor_key, _vendor) = test_settings_key();
    let mut app = temp.app();
    app.publisher = vendor_key.strip_prefix("Software\\").unwrap().to_owned();
    let product = format!(r"{vendor_key}\{}", app.name);
    let nested = format!(r"{product}\Settings");
    let sibling = format!(r"{product} Plus");
    let _prefs = TestKey::create(product.clone(), &[]);
    let _nested = TestKey::create(nested.clone(), &[]);
    let _neighbor = TestKey::create(sibling.clone(), &[]);
    crate::local::write(&nested, "Payload", b"keep my settings").unwrap();
    crate::local::write(&sibling, "Payload", b"neighbor").unwrap();
    let read = |path: &str| crate::local::read(path, "Payload", 64).unwrap();
    let entries = std::slice::from_ref(&app);
    assert!(registry::absent(&app.source));
    let vault = temp.vault();
    for purge in [false, true] {
        let result = scan(entries, Mode::After, entries);
        assert_eq!(result.items.len(), 1);
        assert_eq!(
            result.items[0].detail(),
            format!(r"HKCU\{product}  [64 位]")
        );
        let report = isolate_in(
            result.items,
            Mode::After,
            entries,
            &temp.roots,
            &vault,
            &KeepList::default(),
            entries,
        )
        .unwrap();
        assert_eq!(report.successes, 1, "{:?}", report.rows);
        assert_eq!(read(&nested), None);
        let (mut entries, skipped) = vault.list(&temp.roots).unwrap();
        assert_eq!((entries.len(), skipped), (1, 0));
        let item = entries.pop().unwrap();
        let moved = format!(r"{vendor_key}\{}\Settings", item.id());
        assert_eq!(
            read(&moved).as_deref(),
            Some(b"keep my settings".as_slice())
        );
        item.finish(&vault, &temp.roots, purge).unwrap();
        assert_eq!(read(&moved), None);
        assert_eq!(
            read(&nested).as_deref(),
            (!purge).then_some(b"keep my settings".as_slice())
        );
        assert_eq!(read(&sibling).as_deref(), Some(b"neighbor".as_slice()));
    }
    assert!(scan(entries, Mode::After, entries).items.is_empty());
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
    assert!(
        isolate(
            preview.items,
            Mode::Preview,
            &KeepList::default(),
            &[],
            None
        )
        .is_err()
    );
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
fn stale_name_match_cannot_move_another_products_data_or_registry_path() {
    let temp = Temp::new();
    let _ = temp.data();
    let app = temp.app();
    let name = format!(
        "FoxNeighbor{}",
        new_id().unwrap().trim_start_matches(PREFIX)
    );
    let mut other = fixture(&name, "", "", None, true);
    let other_path = temp.root.join("ProductB");
    other.location = Some(other_path.clone());
    let prefs = format!(r"Software\{}", app.name);
    let _settings = TestKey::create(
        prefs.clone(),
        &[("InstallDir", other_path.display().to_string())],
    );
    let entries = std::slice::from_ref(&app);
    let initial = discover(entries, Mode::After, &temp.roots, &[]);
    assert_eq!(initial.items.len(), 2);
    let nested = temp.folder().join(&name);
    fs::create_dir(&nested).unwrap();
    let document = nested.join("data.txt");
    fs::write(&document, b"neighbor").unwrap();
    let before = [app.clone(), other];
    let current = discover(entries, Mode::After, &temp.roots, &before);
    assert!(current.items.is_empty());
    assert_eq!(current.deep.findings.len(), 2);
    assert!(current.deep.findings.iter().all(|f| f.protected));
    let result = isolate_in(
        initial.items,
        Mode::After,
        entries,
        &temp.roots,
        &temp.vault(),
        &KeepList::default(),
        &before,
    )
    .unwrap();
    assert_eq!(result.successes, 0);
    assert_eq!(fs::read(&document).unwrap(), b"neighbor");
    assert_eq!(
        keys::Reader::open(true, KEY_WOW64_64KEY, &prefs)
            .unwrap()
            .text("InstallDir")
            .unwrap(),
        Some(other_path.display().to_string())
    );
    assert!(temp.vault().list(&temp.roots).unwrap().0.is_empty());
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
        .filter(|c| matches!(c.target, Target::Folder(_) | Target::VerifiedFolder(..)))
        .count();
    assert!(scan.items.iter().all(|c| !c.target.registration()));
    let mut actionable = std::collections::BTreeMap::new();
    for item in scan.items.iter().filter(|c| c.deep_match()) {
        *actionable.entry(item.target.label()).or_insert(0) += 1;
    }
    println!("Deep matches for review: {actionable:?}");
    let automatic = scan.items.iter().filter(|c| c.autostart()).count();
    let services = scan.items.iter().filter(|c| c.service()).count();
    let bindings = scan.items.iter().filter(|c| c.binding()).count();
    let settings = scan.items.iter().filter(|c| c.program_setting()).count();
    println!("Program settings for review: {settings}");
    let links = scan
        .items
        .iter()
        .filter(|c| matches!(c.target, Target::Shortcut(_) | Target::UninstallLink(_)))
        .count();
    let mut groups = std::collections::BTreeMap::new();
    let mut blocked = std::collections::BTreeMap::new();
    let mut clues = std::collections::BTreeMap::new();
    let actions: HashSet<_> = scan
        .items
        .iter()
        .map(|c| c.detail().to_lowercase())
        .collect();
    let mut protected = 0;
    let mut pending_groups = 0;
    let mut pending_links = 0;
    for item in &scan.deep.findings {
        *groups.entry(item.kind.label()).or_insert(0) += 1;
        let confirmed = std::iter::once(&item.address)
            .chain(&item.additional)
            .filter(|address| scan.deep.links.proofs.reason(address).is_some())
            .count();
        if confirmed > 0 {
            assert!(
                !item.protected && matches!(item.kind, deep::Kind::Shortcut | deep::Kind::Folder)
            );
            pending_groups += 1;
            pending_links += confirmed;
        }
        if item.protected {
            *blocked.entry(item.kind.label()).or_insert(0) += 1;
        } else {
            let (groups, sources) = clues.entry(item.kind.label()).or_insert((0, 0));
            *groups += 1;
            *sources += 1 + item.additional.len();
        }
        protected += usize::from(item.protected);
        for address in std::iter::once(&item.address).chain(&item.additional) {
            assert!(!actions.contains(&address.to_lowercase()));
        }
    }
    println!("Read-only clues (groups, sources): {clues:?}");
    println!(
        "Awaiting post-uninstall verification: {pending_groups} groups, {pending_links} locations."
    );
    println!("Protected subset by kind: {blocked:?}");
    println!(
        "Deep scan: {} checks, {} tasks, {} findings, {protected} protected, {} unreadable, truncated {}. {groups:?}",
        scan.deep.checked,
        scan.deep.tasks,
        scan.deep.findings.len(),
        scan.deep.unreadable,
        scan.deep.truncated
    );
    println!(
        "Desktop scan: {} visible, {} with candidates, {} directories, {} registry keys, {links} shortcuts, {automatic} autostarts, {services} services/drivers, {bindings} component values, {} shared, {} skipped. Duration {:?}.",
        entries.len(),
        apps.len(),
        folders,
        scan.items.len() - folders - links - automatic - services - bindings,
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

#[test]
fn install_paths_receipts_reopen_without_confusing_a_key_and_two_values() {
    let t = Temp::new();
    let hash = crate::local::sha256(b"reviewed test evidence").unwrap();
    let path = format!(r"Software\{}", t.name);
    let raw = format!(
        "{path}\t{}\t{hash}\t{hash}",
        t.folder().join("MailClient.exe").display()
    );
    let mut rows = Vec::new();
    for user in [false, true] {
        let target = Target::Install(Box::new(
            deep::settings::Install::decode(user, KEY_WOW64_64KEY, &raw).unwrap(),
        ));
        let row = Record {
            id: new_id().unwrap(),
            name: t.name.clone(),
            date: "2026-12-31 12:15:12".into(),
            target,
            stamp: Stamp {
                identity: hash.clone(),
                revision: 17,
            },
        };
        assert_eq!(row.detail().contains("Path + Path64"), user);
        t.vault().save(&row, &t.roots).unwrap();
        rows.push(row);
    }
    let vault = t.vault();
    let (reopened, skipped) = vault.list(&t.roots).unwrap();
    assert_eq!((reopened.len(), skipped), (2, 0));
    assert!(rows.iter().all(|r| reopened.contains(r)));
    for row in rows {
        vault.verify(&row, &t.roots).unwrap();
        let mut changed = row.clone();
        changed.stamp.revision += 1;
        assert!(vault.verify(&changed, &t.roots).is_err());
        vault.forget(&row, &t.roots).unwrap();
    }
    assert!(vault.list(&t.roots).unwrap().0.is_empty());
}

#[test]
fn app_path_receipt_checks_the_program_even_if_the_name_is_unchanged() {
    // Real file and journal, but no actual shell registration.
    let t = Temp::new();
    let folder = t.folder();
    fs::create_dir(&folder).unwrap();
    let path = folder.join("HarborMail.exe");
    let key = KeyPath {
        user: true,
        view: KEY_WOW64_64KEY,
        registration: false,
        path: format!(r"{}\HarborMail.exe", rules::APP_PATHS),
    };
    let values = keys::Values::from([("".into(), path.display().to_string())]);
    let pin = |expected: Option<&str>| deep::verified::pin_alias(&key, &values, expected);
    let missing = pin(None).unwrap().id;
    assert_eq!(missing, "missing");
    fs::write(&path, b"not an executable").unwrap();
    assert!(pin(Some(&missing)).is_none());
    let locked = pin(None).unwrap();
    let image = locked.id.clone();
    assert!(digest(&image));
    let moved = folder.join("Previous.bin");
    assert!(fs::rename(&path, &moved).is_err());
    drop(locked);
    let hash = crate::local::sha256(b"reviewed registry values").unwrap();
    let vault = t.vault();
    for identity in [
        hash.clone(),
        format!("{hash}|missing"),
        format!("{hash}|{image}"),
    ] {
        let row = Record {
            id: new_id().unwrap(),
            name: t.name.clone(),
            date: "2026-12-31 12:15:12".into(),
            target: Target::VerifiedKey(key.clone()),
            stamp: Stamp {
                identity,
                revision: 17,
            },
        };
        vault.save(&row, &t.roots).unwrap();
        let (rows, skipped) = vault.list(&t.roots).unwrap();
        assert_eq!((rows.as_slice(), skipped), (std::slice::from_ref(&row), 0));
        vault.verify(&row, &t.roots).unwrap();
        vault.forget(&row, &t.roots).unwrap();
    }
    assert!(pin(Some(&image)).is_some());
    fs::rename(&path, &moved).unwrap();
    assert!(pin(Some(&image)).is_none());
    fs::write(&path, b"not an executable").unwrap();
    assert!(pin(Some(&image)).is_none());
    assert!(pin(Some(&missing)).is_none());
    assert!(keys::alias_parts(&format!("{hash}|missing|{image}")).is_none());
    assert!(keys::alias_parts(&format!("{hash}|")).is_none());
    assert!(keys::alias_parts(&format!("prefs|{image}")).is_none());
}
