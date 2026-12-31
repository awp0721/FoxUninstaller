//! Two non-advertised shortcuts from cmake-4.3.0-windows-x86_64.msi.
//! The Shortcut, Component, File and Directory tables bind both links to
//! CM_SHORTCUT. The codes below are in Installer's packed registry format.
//! No package, installer session, shell resolver or executable is invoked.
use super::*;
use crate::cleanup::deep::Reader;
use std::{
    fs::File,
    io::{ErrorKind, Read},
};
use windows_sys::Win32::System::Registry::{KEY_WOW64_32KEY as X86, KEY_WOW64_64KEY as X64};

const GUID: &str = "{1893B7E0-A69B-4F1B-A376-11F039CE07C2}";
const PRODUCT: &str = "0E7B3981B96AB1F43A67110F93EC702C";
const PACKAGE: &str = "4D5A61D69EB634B46BA2004065C22FDD";
const UPGRADE: &str = "27D1DFF81F7B2E11E85E0032B8AC9419";
const SHORTCUT: &str = "84BBF4A5DE1313D5C938E0B3ED0DCB47";
const CLASSES: &str = r"Software\Classes\Installer";
const INSTALLER: &str = r"Software\Microsoft\Windows\CurrentVersion\Installer";
const USER: &str = r"Software\Microsoft\Installer";
const MARKER: &str = r"Software\Kitware\CMake";
const SYSTEM: &str = "S-1-5-18";

// File fingerprints pin this particular build. A version string, a matching
// filename, or a publisher string on its own cannot identify these payloads.
struct Payload {
    component: &'static str,
    relative: &'static str,
    size: usize,
    digest: &'static str,
}
const CLI: Payload = Payload {
    component: "7E1195E4BB58D28509845EF1D060B043",
    relative: r"bin\cmake.exe",
    size: 13_090_888,
    digest: "sha256:60ec38ccdf116e9e18368640f5336b41e824be841d14afa9a2a8d19a4624ce7d",
};
const GUI: Payload = Payload {
    component: "F015FC56DA0AEE9528F5F1FD7443775D",
    relative: r"bin\cmake-gui.exe",
    size: 33_454_160,
    digest: "sha256:60e7c51bc913bfaf552d5b6ffb65dcbcd7955a1f035ea8c523c0c9c431b42475",
};
const DOC: Payload = Payload {
    component: "8098B1595ECD6E15C8DE8409CF8C4EE5",
    relative: r"doc\cmake\html\index.html",
    size: 14_136,
    digest: "sha256:214268f263d210dc4cedf942350ba966de2f6b75129c0d8430f05f1bdaebcc64",
};

fn expected_home(path: &Path) -> Option<PathBuf> {
    let root = path.ancestors().last()?;
    matches!(root.to_str()?.as_bytes(), [letter, b':', b'\\'] if letter.is_ascii_alphabetic())
        .then(|| root.join(r"Program Files\CMake"))
}

pub(super) fn home(path: &Path, direct: &Path) -> Option<PathBuf> {
    let home = expected_home(direct)?;
    let group = path.parent()?;
    if !group.file_name()?.eq_ignore_ascii_case("CMake")
        || !group
            .parent()?
            .file_name()?
            .eq_ignore_ascii_case("Programs")
        || !same(path, &lookup::path_from(path.to_str()?)?)
    {
        return None;
    }
    let label = path.file_name()?;
    [
        ("CMake (cmake-gui).lnk", GUI.relative),
        ("CMake Documentation.lnk", DOC.relative),
    ]
    .into_iter()
    .any(|(name, file)| label.eq_ignore_ascii_case(name) && same(direct, &home.join(file)))
    .then_some(home)
}

pub(super) fn pair(path: &Path, direct: &Path) -> bool {
    home(path, direct).is_some()
}

fn exact_entry(app: &Entry, home: &Path) -> bool {
    !app.source.user
        && app.source.view == X64
        && app.source.key == GUID
        && app.installer
        && !app.component
        && app.name == "CMake"
        && app.publisher == "Kitware"
        && app.version == "4.3.0"
        && app.command == format!("MsiExec.exe /X{GUID}")
        && app
            .location
            .as_deref()
            .is_some_and(|p| same(p, home) || same(p, &home.join("")))
}

fn exact_file(home: &Path, payload: &Payload) -> Option<()> {
    // pin_image rejects redirects, hard links and offline files, and keeps all
    // parents and the file locked against replacement throughout this read.
    let path = home.join(payload.relative);
    let pin = files::product::pin_image(&path)?;
    if pin.id == "missing" {
        return None;
    }
    let file = File::open(path).ok()?;
    if file.metadata().ok()?.len() != payload.size as u64 {
        return None;
    }
    let mut bytes = Vec::new();
    bytes.try_reserve_exact(payload.size).ok()?;
    file.take(payload.size as u64 + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    (bytes.len() == payload.size && crate::local::sha256(&bytes).ok()? == payload.digest)
        .then_some(())
}

fn missing(user: bool, path: &str) -> bool {
    Reader::open(user, X64, path).is_err_and(|e| e.kind() == ErrorKind::NotFound)
}

fn machine(path: &str) -> Option<Reader> {
    Reader::open(false, X64, path).ok()
}

fn only(key: &Reader, value: &str, expected: &str) -> Option<()> {
    (key.name(0, false).ok()?.is_none()
        && key.name(0, true).ok()?.as_deref() == Some(value)
        && key.name(1, true).ok()?.is_none()
        && key.strict_string(value).ok()? == expected)
        .then_some(())
}

fn data(sid: &str) -> String {
    format!(r"{INSTALLER}\UserData\{sid}")
}

fn no_registration(view: u32, sid: &str) -> bool {
    let root = data(sid);
    let absent = |path: &str| {
        Reader::open(false, view, path).is_err_and(|e| e.kind() == ErrorKind::NotFound)
    };
    absent(&format!(r"{root}\Products\{PRODUCT}"))
        && [SHORTCUT, CLI.component, GUI.component, DOC.component]
            .iter()
            .all(|id| absent(&format!(r"{root}\Components\{id}")))
}

// A component can be registered in more than one context. A partial
// inventory or an inaccessible SID is not evidence of exclusivity.
fn other_contexts_clear() -> Option<()> {
    if !missing(true, &format!(r"{USER}\Products\{PRODUCT}"))
        || !missing(true, &format!(r"{USER}\UpgradeCodes\{UPGRADE}"))
        || !Reader::open(false, X86, &format!(r"{INSTALLER}\UpgradeCodes\{UPGRADE}"))
            .is_err_and(|e| e.kind() == ErrorKind::NotFound)
    {
        return None;
    }
    check_users(X64)?;
    check_users(X86)
}

fn check_users(view: u32) -> Option<()> {
    let users = match Reader::open(false, view, &format!(r"{INSTALLER}\UserData")) {
        Ok(users) => users,
        Err(e) if view == X86 && e.kind() == ErrorKind::NotFound => return Some(()),
        Err(_) => return None,
    };
    for i in 0..256 {
        let Some(sid) = users.name(i, false).ok()? else {
            return Some(());
        };
        if (view != X64 || sid != SYSTEM)
            && (!sid.starts_with("S-1-") || !no_registration(view, &sid))
        {
            return None;
        }
    }
    None
}

fn registration(home: &Path) -> Option<()> {
    let package = machine(&format!(r"{CLASSES}\Products\{PRODUCT}"))?;
    if package.strict_string("PackageCode").ok()? != PACKAGE
        || package.strict_string("ProductName").ok()? != "CMake"
        || package.number("Version").ok()?? != 0x0403_0000
        || package.number("Language").ok()?? != 1033
        || package.number("Assignment").ok()?? != 1
        || package.raw("Transforms").ok()?.is_some()
        || package
            .child("SourceList")
            .ok()?
            .strict_string("PackageName")
            .ok()?
            != "cmake-4.3.0-windows-x86_64.msi"
        || !missing(false, &format!(r"{CLASSES}\Products\{PRODUCT}\Patches"))
    {
        return None;
    }
    for base in [CLASSES, INSTALLER] {
        only(
            &machine(&format!(r"{base}\UpgradeCodes\{UPGRADE}"))?,
            PRODUCT,
            "",
        )?;
    }
    let root = data(SYSTEM);
    let product = machine(&format!(r"{root}\Products\{PRODUCT}"))?;
    only(&product.child("Patches").ok()?, "AllPatches", "")?;
    let info = product.child("InstallProperties").ok()?;
    if info.strict_string("DisplayName").ok()? != "CMake"
        || info.strict_string("DisplayVersion").ok()? != "4.3.0"
        || info.strict_string("Publisher").ok()? != "Kitware"
        || info.strict_string("InstallLocation").ok()? != format!(r"{}\", home.to_str()?)
        || info.number("WindowsInstaller").ok()?? != 1
        || Reader::open(true, X64, MARKER)
            .ok()?
            .number("installed")
            .ok()??
            != 1
    {
        return None;
    }
    let components = machine(&format!(r"{root}\Components"))?;
    only(
        &components.child(SHORTCUT).ok()?,
        PRODUCT,
        r"21:\Software\Kitware\CMake\installed",
    )?;
    for f in [&CLI, &GUI, &DOC] {
        only(
            &components.child(f.component).ok()?,
            PRODUCT,
            home.join(f.relative).to_str()?,
        )?;
    }
    Some(())
}

fn uncontested(home: &Path, app: Option<&Entry>) -> bool {
    let current = registry::enumerate();
    if current.skipped != 0 {
        return false;
    }
    let guard = Guard::new(current.items.iter().map(|i| &i.data));
    clear(&guard, home, app)
}

fn clear(guard: &Guard, home: &Path, app: Option<&Entry>) -> bool {
    let path = rules::reference_path(home);
    if let Some(app) = app {
        guard.entries.contains(&app)
            && !guard.shared_name(app, "CMake")
            && !guard.conflict(app, &path)
    } else {
        !guard.claimed(&path)
            && !guard.entries.iter().any(|other| {
                other.source.key.eq_ignore_ascii_case(GUID)
                    || rules::aliases(other)
                        .iter()
                        .any(|a| rules::compact(a) == "cmake")
            })
    }
}

pub(super) fn prove(app: &Entry, roots: &Roots, obs: &Observation) -> Option<PathBuf> {
    let home = home(&obs.path, &obs.direct)?;
    let menu = obs.path.parent()?;
    let base = home.parent()?;
    if obs.owner != app.source
        || !exact_entry(app, &home)
        || !roots.program_files.iter().any(|p| same(p, base))
        || !roots
            .shortcuts
            .iter()
            .any(|r| r.menu && !r.user && same(&r.dir.join("CMake"), menu))
        || roots.shortcuts.iter().any(|r| {
            r.user && rules::below(&rules::reference_path(&r.dir), &rules::reference_path(menu))
        })
        || !files::fixed(home.ancestors().last()?)
        || !files::fixed(menu.ancestors().last()?)
        || !verified::single_source(app)
        || !uncontested(&home, Some(app))
    {
        return None;
    }
    other_contexts_clear()?;
    registration(&home)?;
    files::inspect(&home).ok()?;
    for f in [&CLI, &GUI, &DOC] {
        exact_file(&home, f)?;
    }
    Some(home)
}

pub(super) fn gone(home: &Path) -> bool {
    expected_home(home).is_some_and(|dir| same(&dir, home))
        && home.ancestors().last().is_some_and(files::fixed)
        && verified::source_clear(false, X64, GUID)
        && missing(false, &format!(r"{}\{GUID}", registry::ROOT))
        && missing(false, &format!(r"{CLASSES}\Products\{PRODUCT}"))
        && [CLASSES, INSTALLER]
            .iter()
            .all(|base| missing(false, &format!(r"{base}\UpgradeCodes\{UPGRADE}")))
        && no_registration(X64, SYSTEM)
        && other_contexts_clear().is_some()
        && match Reader::open(true, X64, MARKER) {
            Ok(key) => matches!(key.raw("installed"), Ok(None)),
            Err(e) => e.kind() == ErrorKind::NotFound,
        }
        && uncontested(home, None)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn another_install_or_a_reused_directory_blocks_retirement() {
        let dir = Path::new(r"C:\Program Files\CMake");
        let mut app = crate::catalog::fixture("CMake", "Kitware", "4.3.0", None, false);
        app.source.key = GUID.into();
        app.location = Some(dir.into());
        assert!(clear(&Guard::new([&app].into_iter()), dir, Some(&app)));
        assert!(!clear(&Guard::new([&app].into_iter()), dir, None));
        let newer = crate::catalog::fixture("CMake 4.3.1 (x64)", "Kitware", "4.3.1", None, true);
        let mut rival = crate::catalog::fixture("Other", "Other", "1", None, false);
        rival.location = Some(dir.join("bin"));
        for other in [&newer, &rival] {
            assert!(!clear(
                &Guard::new([&app, other].into_iter()),
                dir,
                Some(&app)
            ));
            assert!(!clear(&Guard::new([other].into_iter()), dir, None));
        }
    }

    #[test]
    fn exact_program_and_document_are_not_interchangeable() {
        let dir = Path::new(r"C:\Program Files\CMake");
        let menu = Path::new(r"C:\Shared\Programs\CMake");
        let gui = menu.join("CMake (cmake-gui).lnk");
        let doc = menu.join("CMake Documentation.lnk");
        assert_eq!(home(&gui, &dir.join(GUI.relative)).as_deref(), Some(dir));
        assert_eq!(home(&doc, &dir.join(DOC.relative)).as_deref(), Some(dir));
        assert!(!pair(&gui, &dir.join(DOC.relative)));
        assert!(!pair(&doc, &dir.join(GUI.relative)));
        assert!(!pair(&gui, &dir.join(CLI.relative)));
        assert!(!pair(
            &menu.join("Uninstall CMake.lnk"),
            &dir.join(GUI.relative)
        ));
        assert!(!pair(
            &menu.join(r"Other\CMake Documentation.lnk"),
            &dir.join(DOC.relative)
        ));
        assert!(!pair(
            Path::new(r"C:\Desktop\CMake\CMake Documentation.lnk"),
            &dir.join(DOC.relative)
        ));
        for other in [
            r"C:\Portable\Program Files\CMake\bin\cmake-gui.exe",
            r"C:\Program Files\CMake\bin\.\cmake-gui.exe",
            r"C:\Program Files\CMake\bin\cmake-gui.exe:stream",
            r"C:\Program Files (x86)\CMake\bin\cmake-gui.exe",
            r"\\host\Program Files\CMake\bin\cmake-gui.exe",
            r"Program Files\CMake\bin\cmake-gui.exe",
        ] {
            assert!(!pair(&gui, Path::new(other)));
        }
    }

    #[test]
    fn require_the_machine_product_build_and_removal_command() {
        let dir = Path::new(r"C:\Program Files\CMake");
        let mut app = crate::catalog::fixture("CMake", "Kitware", "4.3.0", None, false);
        app.source.view = X64;
        app.source.key = GUID.into();
        app.command = format!("MsiExec.exe /X{GUID}");
        app.location = Some(PathBuf::from(r"C:\Program Files\CMake\"));
        app.installer = true;
        assert!(exact_entry(&app, dir));
        assert!(!exact_entry(&app, Path::new(r"D:\Program Files\CMake")));
        for change in [
            |a: &mut Entry| a.installer = false,
            |a: &mut Entry| a.component = true,
            |a: &mut Entry| a.source.user = true,
            |a: &mut Entry| a.source.view = 0,
            |a: &mut Entry| a.source.key.clear(),
            |a: &mut Entry| a.command.push_str(" /qn"),
            |a: &mut Entry| a.publisher.clear(),
            |a: &mut Entry| a.version = "4.3.1".into(),
        ] {
            let mut other = app.clone();
            change(&mut other);
            assert!(!exact_entry(&other, dir));
        }
    }
}
