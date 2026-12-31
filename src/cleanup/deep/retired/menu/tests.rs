use super::*;
use crate::{
    catalog::fixture,
    cleanup::{self, Record, Vault, lookup::shortcut::tests::link},
};
use std::fs;
use windows_sys::Win32::System::Registry::KEY_WOW64_64KEY;

fn menu_roots(base: &Path) -> (Roots, PathBuf) {
    let data = base.join("ProgramData");
    let common = data.join(r"Microsoft\Windows\Start Menu\Programs");
    let user = base.join("Current");
    let roots = Roots {
        program_data: Some(data),
        folders: vec![(common.clone(), false)],
        startup: vec![
            rules::reference_path(&user.join("Startup")),
            rules::reference_path(&common.join("Startup")),
        ],
        shortcuts: vec![
            rules::ShortcutRoot {
                dir: common.clone(),
                user: false,
                menu: true,
            },
            rules::ShortcutRoot {
                dir: user,
                user: true,
                menu: true,
            },
        ],
        ..Default::default()
    };
    (roots, common)
}

#[test]
fn public_menu_requires_the_exact_known_product_and_common_root() {
    let (mut roots, common) = menu_roots(&std::env::current_dir().unwrap().join("target"));
    for product in [
        "WinRAR",
        "7-Zip-Zstandard",
        "FileZilla FTP Client",
        "USB Gaming Headset",
    ] {
        let dir = common.join(product);
        assert!(roots.valid_public_menu(&dir));
        assert!(!private_menu(&roots, &dir));
        assert!(!roots.valid_public_menu(&common.join("Other").join(product)));
    }
    assert!(!roots.valid_public_menu(&common.join("FileZilla")));
    assert!(!roots.valid_public_menu(&common.join("Startup")));
    roots.shortcuts[1].dir = common.clone();
    assert!(!roots.valid_public_menu(&common.join("WinRAR")));
    roots.shortcuts[1].dir = common.with_file_name("Other");
    roots.program_data = Some(common.with_file_name("Other"));
    assert!(!roots.valid_public_menu(&common.join("WinRAR")));
}

#[test]
fn reinstallation_and_unrelated_references_veto_the_public_menu() {
    let (_, common) = menu_roots(&std::env::current_dir().unwrap().join("target"));
    let dir = common.join("FileZilla FTP Client");
    let mut other = fixture("Other App", "Vendor", "1", None, true);
    let clear = |entry: &Entry| unclaimed(&dir, &Guard::new(std::iter::once(entry)));
    assert!(clear(&other));
    other.location = Some(dir.join("Extension"));
    assert!(!clear(&other));
    other.location = None;
    other.source.key = "filezilla client".into();
    assert!(!clear(&other));
    other.source.key = "Other".into();
    other.name = "FileZilla 5.0".into();
    assert!(!clear(&other));
}

struct Temp(PathBuf);
impl Temp {
    fn new() -> Self {
        let p = std::env::current_dir()
            .unwrap()
            .join("target")
            .join(format!("FoxMenuFixture{}", cleanup::new_id().unwrap()));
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
                .starts_with("FoxMenuFixture")
        );
        fs::remove_dir_all(&self.0).unwrap();
    }
}

#[test]
fn public_menu_needs_every_original_member_then_the_same_empty_directory() {
    let temp = Temp::new();
    let (roots, common) = menu_roots(&temp.0);
    let dir = common.join("FileZilla FTP Client");
    let home = temp.0.join("FileZilla FTP Client");
    fs::create_dir_all(&dir).unwrap();
    fs::create_dir(&home).unwrap();
    let main = home.join("filezilla.exe");
    let remover = home.join("uninstall.exe");
    let primary = dir.join("FileZilla.lnk");
    let path = dir.join("Uninstall.lnk");
    for (shortcut, exe) in [(&primary, &main), (&path, &remover)] {
        fs::write(exe, b"test").unwrap();
        fs::write(shortcut, link(exe.to_str().unwrap(), "", true)).unwrap();
    }
    let mut entry = fixture("FileZilla 3.62.2", "Tim Kosse", "3.62.2", None, false);
    entry.source.key = temp.0.file_name().unwrap().to_str().unwrap().to_owned();
    entry.source.view = KEY_WOW64_64KEY;
    let product = Proof {
        seen: Observation {
            owner: entry.source.clone(),
            path: path.clone(),
            direct: remover.clone(),
            stamp: files::shortcut(&path).unwrap().0,
        },
        main,
        remover: Some(remover),
        alternate: None,
        root_volume: None,
        home: files::inspect(&home).unwrap(),
        entry: entry.clone(),
        basis: "test",
    };
    let main_item = Candidate {
        entry,
        target: Target::Shortcut(primary.clone()),
        stamp: files::shortcut(&primary).unwrap().0,
    };
    let items = std::slice::from_ref(&main_item);
    let mut proofs = Proofs::default();
    assert!(Original::inventory(&dir, &product, &proofs, items, true).is_none());
    proofs.links.insert(rules::lower(&path), product.clone());
    assert!(Original::inventory(&dir, &product, &proofs, &[], true).is_none());
    assert!(Original::inventory(&dir, &product, &proofs, items, false).is_none());
    let original = Original::inventory(&dir, &product, &proofs, items, true).unwrap();
    assert!(!original.unshared(&HashSet::from([rules::reference_path(
        &home.join("other.exe")
    )])));
    let child = dir.join("unrelated.txt");
    fs::write(&child, b"keep").unwrap();
    assert!(Original::inventory(&dir, &product, &proofs, items, true).is_none());
    let guard = Guard::default();
    assert!(original.empty(&guard).is_none());
    for file in [
        &path,
        &primary,
        &product.main,
        product.remover.as_ref().unwrap(),
    ] {
        fs::remove_file(file).unwrap();
    }
    fs::remove_dir(&home).unwrap();
    assert!(original.empty(&guard).is_none());
    fs::remove_file(&child).unwrap();
    let c = original.empty(&guard).unwrap();
    assert!(c.public_menu_folder() && c.all_users() && c.retired());
    fs::create_dir(&home).unwrap();
    assert!(original.empty(&guard).is_none());
    fs::rename(&dir, common.join("Previous")).unwrap();
    fs::create_dir(&dir).unwrap();
    fs::remove_dir(&home).unwrap();
    assert!(original.empty(&guard).is_none());
    assert!(roots.valid_public_menu(&dir));
}

#[test]
fn a_single_panel_menu_needs_the_bound_control_panel_and_no_unseen_siblings() {
    let temp = Temp::new();
    let (roots, common) = menu_roots(&temp.0);
    let dir = common.join("USB Gaming Headset");
    fs::create_dir_all(&dir).unwrap();
    let path = dir.join("XIBERIA Audio Center.lnk");
    // Only write inert .lnk bytes in the temporary test menu. Never open the target.
    let home = temp
        .0
        .ancestors()
        .last()
        .unwrap()
        .join("USB Gaming Headset");
    let main = home.join(r"CPL\XIBERIA Audio Center_x64.exe");
    fs::write(&path, link(main.to_str().unwrap(), "", true)).unwrap();
    let (stamp, direct) = files::shortcut(&path).unwrap();
    let mut entry = fixture(
        "USB Gaming Headset 版本 1.0.5",
        "Example",
        "1.0.5",
        None,
        false,
    );
    entry.source.key = rules::HEADSET_KEY.into();
    let p = Proof {
        seen: Observation {
            owner: entry.source.clone(),
            path: path.clone(),
            direct,
            stamp,
        },
        entry,
        main,
        remover: Some(home.join("unins000.exe")),
        alternate: None,
        home: files::inspect(&dir).unwrap(),
        root_volume: None,
        basis: "test",
    };
    let mut proofs = Proofs::default();
    let inventory = |proofs: &Proofs| Original::inventory(&dir, &p, proofs, &[], true);
    assert!(roots.valid_public_menu(&dir));
    assert!(inventory(&proofs).is_none());
    proofs.links.insert(rules::lower(&path), p.clone());
    let saved = inventory(&proofs).unwrap();
    assert!(saved.basis().contains("驱动登记"));
    assert!(!unclaimed(&dir, &Guard::new([&p.entry].into_iter())));
    assert!(Original::inventory(&dir, &p, &proofs, &[], false).is_none());
    proofs
        .links
        .get_mut(&rules::lower(&path))
        .unwrap()
        .seen
        .stamp
        .revision += 1;
    assert!(inventory(&proofs).is_none());
    proofs.links.insert(rules::lower(&path), p.clone());
    fs::copy(&path, dir.join("Other.lnk")).unwrap();
    assert!(inventory(&proofs).is_none());
}

#[test]
fn public_empty_folder_journal_rejects_wrong_scope_and_new_content() {
    let temp = Temp::new();
    let (roots, common) = menu_roots(&temp.0);
    let dir = common.join("WinRAR");
    fs::create_dir_all(&dir).unwrap();
    let policy = Contents::VacatedPublic;
    let inspect = || files::private::inspect_as(&dir, policy, |_, _| false).unwrap();
    let mut r = Record {
        id: cleanup::new_id().unwrap(),
        name: "test".into(),
        date: crate::local::timestamp(),
        target: Target::VerifiedFolder(dir.clone(), Contents::Vacated),
        stamp: inspect(),
    };
    let vault = Vault::open(&temp.0.join("Journal").join("Recovery"), true).unwrap();
    assert!(vault.save(&r, &roots).is_err());
    r.target = Target::VerifiedFolder(dir.clone(), policy);
    let child = dir.join("keep.txt");
    fs::write(&child, b"stay").unwrap();
    assert!(files::private::change_as(&dir, &r.id, &r.stamp, false, false, policy).is_err());
    assert_eq!(fs::read(&child).unwrap(), b"stay");
    fs::remove_file(child).unwrap();
    r.stamp = inspect();
    vault.save(&r, &roots).unwrap();
    assert_eq!(vault.list(&roots).unwrap(), (vec![r.clone()], 0));
    let change =
        |undo, purge| files::private::change_as(&dir, &r.id, &r.stamp, undo, purge, policy);
    change(false, false).unwrap();
    let new = dir.with_file_name(&r.id).join("new.txt");
    fs::write(&new, b"keep").unwrap();
    assert!(change(true, false).is_err());
    assert!(change(true, true).is_err());
    assert_eq!(fs::read(&new).unwrap(), b"keep");
    fs::remove_file(new).unwrap();
    fs::create_dir(&dir).unwrap();
    assert!(change(true, false).is_err());
    fs::remove_dir(&dir).unwrap();
    change(true, false).unwrap();
    assert_eq!(inspect().identity, r.stamp.identity);
}
