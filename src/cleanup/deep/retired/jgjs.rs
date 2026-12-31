//! This installer records separate hashes for its desktop, menu and removal
//! links and the private uninstaller. None of the registry values supplies
//! an arbitrary path to open, and the publisher field is not used as proof.
use super::*;
use crate::cleanup::deep::Reader;
use std::{fs::File, io::Read};
use windows_sys::Win32::System::Registry::KEY_WOW64_64KEY as X64;

const TITLE: &str = "極光加速 Rust (x64)";
const KEY: &str = "JGJS-Rust.";
const HOME: &str = "jgjs-rust";
const EXE: &str = "jgjs.exe";
const REMOVE: &str = "Uninstall-JGJS-Rust.exe";
const LINKS: [(bool, &str, &str, &str); 3] = [
    (false, "极光加速.lnk", EXE, "DesktopShortcutSHA256"),
    (true, r"极光加速\极光加速.lnk", EXE, "MenuShortcutSHA256"),
    (
        true,
        r"极光加速\卸载.lnk",
        REMOVE,
        "UninstallShortcutSHA256",
    ),
];

fn exact_home(dir: &Path) -> bool {
    dir.parent().is_some_and(|drive| {
        drive.to_str().is_some_and(
            |s| matches!(s.as_bytes(),[letter,b':',b'\\'] if letter.is_ascii_alphabetic()),
        ) && dir.as_os_str() == drive.join(HOME).as_os_str()
    })
}

pub(super) fn pair(link: &Path, target: &Path) -> bool {
    let Some(home) = target.parent() else {
        return false;
    };
    exact_home(home)
        && LINKS.iter().any(|&(_, name, file, _)| {
            link.ends_with(name) && target.as_os_str() == home.join(file).as_os_str()
        })
}

fn location(roots: &Roots, menu: bool, name: &str) -> Option<PathBuf> {
    let mut matching = roots.shortcuts.iter().filter(|r| r.menu == menu && r.user);
    let file = matching.next()?.dir.join(name);
    let id = rules::reference_path(&file);
    if matching.next().is_some()
        || !roots.valid_shortcut(&file, true)
        || !file.ancestors().last().is_some_and(files::fixed)
        || roots
            .shortcuts
            .iter()
            .any(|r| r.menu != menu && rules::below(&rules::reference_path(&r.dir), &id))
    {
        return None;
    }
    Some(file)
}

pub(super) fn scope(roots: &Roots, link: &Path, target: &Path) -> bool {
    pair(link, target)
        && LINKS.iter().any(|&(menu, name, file, _)| {
            target.file_name().is_some_and(|f| f == file)
                && location(roots, menu, name).is_some_and(|p| same(&p, link))
        })
}

fn product_key(name: &str) -> bool {
    name.get(..KEY.len())
        .is_some_and(|s| s.eq_ignore_ascii_case(KEY))
}

pub(super) fn same_product(app: &Entry) -> bool {
    product_key(&app.source.key)
        || ["極光加速", "极光加速", "JGJS-Rust", "jgjs"]
            .iter()
            .any(|s| app.name.starts_with(s))
}

pub(super) fn registration_clear(guard: &Guard) -> bool {
    !guard.entries.iter().any(|app| same_product(app))
}

// The key suffix can change on reinstall. Even keys without a DisplayName
// must veto recovery or isolation. Inspect names only, never follow a child.
fn no_product_keys(mut next: impl FnMut(u32) -> std::io::Result<Option<String>>) -> bool {
    for i in 0..50_000 {
        match next(i) {
            Ok(None) => return true,
            Ok(Some(name)) if !product_key(&name) => {}
            _ => return false,
        }
    }
    false
}

pub(super) fn registration_missing() -> bool {
    super::super::inventory::COMMON
        .into_iter()
        .all(
            |(user, view)| match Reader::open(user, view, registry::ROOT) {
                Ok(root) => no_product_keys(|i| root.name(i, false)),
                Err(e) => e.kind() == std::io::ErrorKind::NotFound,
            },
        )
}

fn lower_hex(s: &str, size: usize) -> bool {
    s.len() == size && s.bytes().all(|b| matches!(b,b'0'..=b'9'|b'a'..=b'f'))
}

fn identity(app: &Entry, home: &Path) -> bool {
    app.source.user
        && app.source.view == X64
        && app.name == TITLE
        && app
            .source
            .key
            .strip_prefix(KEY)
            .is_some_and(|part| lower_hex(part, 32))
        && rules::supports_force(app)
        && exact_home(home)
        && app.version.split('.').count() == 3
        && app
            .version
            .split('.')
            .all(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
        && app.icon == home.join("app.ico").display().to_string()
        && app.command == format!("\"{}\"", home.join(REMOVE).display())
}

fn hashes(app: &Entry, home: &Path) -> Option<[String; 4]> {
    let reader = Reader::open(
        true,
        X64,
        &format!(r"{}\{}", registry::ROOT, app.source.key),
    )
    .ok()?;
    for (key, expected) in [
        ("DisplayName", app.name.as_str()),
        ("DisplayIcon", &app.icon),
        ("DisplayVersion", &app.version),
        ("InstallLocation", home.to_str()?),
        ("UninstallString", &app.command),
        ("QuietUninstallString", &format!("{} /S", app.command)),
    ] {
        if reader.strict_string(key).ok()? != expected {
            return None;
        }
    }
    let hash = |key: &str| {
        let v = reader.strict_string(key).ok()?;
        lower_hex(&v, 64).then(|| format!("sha256:{v}"))
    };
    Some([
        hash(LINKS[0].3)?,
        hash(LINKS[1].3)?,
        hash(LINKS[2].3)?,
        hash("UninstallerSHA256")?,
    ])
}

// The executable and parents remain open against writes and renames while
// this second, bounded file handle reads the bytes, as in the MSI check.
fn executable_matches(remover: &Path, expected: &str) -> Option<()> {
    const LIMIT: u64 = 4 * 1024 * 1024;
    let file = File::open(remover).ok()?;
    let size = file.metadata().ok()?.len();
    if !(1..=LIMIT).contains(&size) {
        return None;
    }
    let mut buf = Vec::new();
    buf.try_reserve_exact(size as usize).ok()?;
    file.take(size + 1).read_to_end(&mut buf).ok()?;
    (buf.len() == size as usize && crate::local::sha256(&buf).ok()? == expected).then_some(())
}

fn matched(stamp: &Stamp, target: &Path, expected: &str, file: &Path) -> bool {
    stamp.identity.get(40..) == Some(expected) && same(target, file)
}

pub(super) fn prove(probe: &Probe, app: &Entry, roots: &Roots, obs: &Observation) -> Option<Proof> {
    let home = app.location.as_deref()?;
    if !identity(app, home)
        || !scope(roots, &obs.path, &obs.direct)
        || obs.owner != app.source
        || probe
            .guard
            .entries
            .iter()
            .any(|other| other.source != app.source && same_product(other))
        || probe.guard.conflict(app, &rules::reference_path(home))
        || !verified::single_source(app)
        || !registry::unchanged(app)
    {
        return None;
    }
    let main = home.join(EXE);
    let remover = home.join(REMOVE);
    let plan = command::plan(app).ok()?;
    if !same(&plan.file, &remover)
        || !plan.args.is_empty()
        || !probe.launch_allowed(&main)
        || !probe.launch_allowed(&remover)
    {
        return None;
    }
    let (_root, id) = files::product_volume(home).ok()?;
    let dir = files::inspect(home).ok()?;
    if !id.starts_with(dir.identity.get(..8)?) {
        return None;
    }
    let expected = hashes(app, home)?;
    let a = files::product::pin_image(&main)?;
    let b = files::product::pin_image(&remover)?;
    if a.id == "missing" || b.id == "missing" {
        return None;
    }
    executable_matches(&remover, &expected[3])?;
    let info = files::product::read(&main)?;
    let uninstall = files::product::read(&remover)?;
    let build = info
        .version
        .strip_prefix(&format!("{}+rust-merge.", app.version))?;
    if info.name != "Milo Windows Client"
        || info.description != "jgjs"
        || info.company != "jgjs"
        || info.original != EXE
        || build.is_empty()
        || !build.bytes().all(|b| b.is_ascii_digit())
        || uninstall.name != "極光加速"
        || uninstall.description != "極光加速 离线安装程序"
        || uninstall.version != app.version
    {
        return None;
    }
    for (i, &(menu, name, file, _)) in LINKS.iter().enumerate() {
        let link = location(roots, menu, name)?;
        let (stamp, target) = files::shortcut(&link).ok()?;
        if probe.guard.conflict(app, &rules::reference_path(&link))
            || !matched(&stamp, &target, &expected[i], &home.join(file))
            || same(&obs.path, &link) && (stamp != obs.stamp || target != obs.direct)
        {
            return None;
        }
    }
    if files::inspect(home).ok()? != dir
        || !registry::unchanged(app)
        || hashes(app, home)? != expected
    {
        return None;
    }
    let proof = Proof {
        seen: obs.clone(),
        entry: app.clone(),
        main,
        remover: Some(remover),
        alternate: None,
        home: dir,
        root_volume: Some(id),
        basis: "当前账户的桌面、菜单和卸载入口及卸载器共四份 SHA-256 与安装器登记逐一相符，主程序版本和三个无参数目标一致。仍需确认原登记和整个安装目录已消失。",
    };
    (proof.clear(probe.guard) && proof.unshared(&probe.system_programs)).then_some(proof)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::catalog::fixture;

    #[test]
    fn the_installer_layout_and_all_registered_identifiers_are_required() {
        let home = Path::new(r"D:\jgjs-rust");
        let mut app = fixture(TITLE, "", "7.0.8", None, true);
        app.source.key = format!("{}{}", KEY, "a".repeat(32));
        app.source.view = X64;
        app.icon = home.join("app.ico").display().to_string();
        app.command = format!("\"{}\"", home.join(REMOVE).display());
        assert!(identity(&app, home));
        assert!(!identity(&app, Path::new(r"D:\Apps\jgjs-rust")));
        assert!(!registration_clear(&Guard::new([&app].into_iter())));
        app.source.key = "Another key".into();
        app.location = Some(PathBuf::from(r"E:\Other"));
        assert!(!identity(&app, home));
        assert!(!registration_clear(&Guard::new([&app].into_iter())));
        app.name = "Other".into();
        assert!(registration_clear(&Guard::new([&app].into_iter())));
        app.source.key = format!("{}{}", KEY, "b".repeat(32));
        assert!(!registration_clear(&Guard::new([&app].into_iter())));
    }

    #[test]
    fn a_partial_reinstallation_or_incomplete_key_listing_blocks_the_move() {
        let keys = |names: &[&str]| {
            no_product_keys(|i| Ok(names.get(i as usize).map(|name| name.to_string())))
        };
        assert!(keys(&["Example", "Other-JGJS-Rust.test"]));
        assert!(!keys(&["Example", "jgjs-rust.NewKey", "Other"]));
        assert!(!keys(&["JGJS-Rust."]));
        assert!(!no_product_keys(|_| Err(
            std::io::ErrorKind::PermissionDenied.into()
        )));
        assert!(!no_product_keys(|_| Ok(Some(String::new()))));
    }

    #[test]
    fn per_link_digest_cannot_be_used_for_a_different_target_or_menu() {
        let dir = Path::new(r"D:\jgjs-rust");
        let digest = format!("sha256:{}", "a".repeat(64));
        let stamp = Stamp {
            identity: format!("{}{digest}", "0".repeat(40)),
            revision: 0,
        };
        let target = dir.join(EXE);
        assert!(matched(&stamp, &target, &digest, &target));
        assert!(!matched(&stamp, &target, &digest, &dir.join(REMOVE)));
        assert!(!matched(
            &stamp,
            &target,
            &digest.replace('a', "b"),
            &target
        ));
        assert!(!lower_hex(&"a".repeat(63), 64));
        assert!(!lower_hex(&"A".repeat(64), 64));
        let desk = Path::new(r"C:\Test\Desktop");
        let menu = Path::new(r"C:\Test\Programs");
        let mut roots = Roots::default();
        for (root, is_menu) in [(desk, false), (menu, true)] {
            roots.shortcuts.push(rules::ShortcutRoot {
                dir: root.into(),
                menu: is_menu,
                user: true,
            });
        }
        assert!(scope(&roots, &desk.join(LINKS[0].1), &target));
        assert!(scope(&roots, &menu.join(LINKS[1].1), &target));
        assert!(scope(&roots, &menu.join(LINKS[2].1), &dir.join(REMOVE)));
        assert!(!scope(&roots, &menu.join(LINKS[2].1), &target));
        assert!(!scope(&roots, &menu.join("极光加速.lnk"), &target));
        roots.shortcuts[1].user = false;
        assert!(!scope(&roots, &menu.join(LINKS[1].1), &target));
    }
}
