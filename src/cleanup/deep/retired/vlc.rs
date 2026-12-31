//! Only the skin launcher in VideoLAN's common menu. The similarly named
//! reset shortcut changes settings and is never accepted by this rule.
use super::*;
use crate::cleanup::{
    deep::{Reader, inventory::COMMON},
    lookup::shortcut::git,
};
use std::os::windows::fs::MetadataExt;
use windows_sys::Win32::System::Registry::KEY_WOW64_64KEY as X64;

const KEY: &str = "VLC media player";
const PRODUCT: &str = r"Software\VideoLAN\VLC";
const COMPANY: &str = "VideoLAN";

pub(super) fn pair(link: &Path, target: &Path) -> bool {
    git::vlc_pair(link, target)
}

pub(super) fn scope(roots: &Roots, link: &Path, target: &Path) -> bool {
    if !pair(link, target) || !roots.valid_shortcut(link, false) {
        return false;
    }
    let mut menus = roots.shortcuts.iter().filter(|s| s.menu && !s.user);
    let id = rules::reference_path(link);
    menus
        .next()
        .is_some_and(|r| r.dir.join(git::VLC).as_os_str() == link.as_os_str())
        && menus.next().is_none()
        && link.ancestors().last().is_some_and(files::fixed)
        && !roots
            .shortcuts
            .iter()
            .any(|r| (r.user || !r.menu) && rules::below(&rules::reference_path(&r.dir), &id))
}

pub(super) fn same_product(app: &Entry) -> bool {
    app.source.key.eq_ignore_ascii_case(KEY) || app.name.to_ascii_lowercase().starts_with("vlc")
}

fn no_other_product(installed: bool) -> bool {
    COMMON.into_iter().all(|(user, view)| {
        (installed && !user && view == X64)
            || Reader::open(user, view, PRODUCT)
                .is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound)
    })
}

pub(super) fn gone() -> bool {
    registration_missing(KEY) && no_other_product(false)
}

fn registered(app: &Entry, home: &Path) -> bool {
    !app.source.user
        && app.source.view == X64
        && app.source.key == KEY
        && app.name == KEY
        && app.publisher == COMPANY
        && rules::supports_force(app)
        && app.location.as_deref() == Some(home)
        && app.version.split('.').count() == 3
        && app
            .version
            .split('.')
            .all(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
        && app.icon == home.join("vlc.exe").display().to_string()
        && app.command == format!("\"{}\"", home.join("uninstall.exe").display())
}

fn matching_keys(app: &Entry, home: &Path) -> Option<()> {
    let record = Reader::open(false, X64, &format!(r"{}\{}", registry::ROOT, KEY)).ok()?;
    for (name, expected) in [
        ("DisplayName", KEY),
        ("Publisher", COMPANY),
        ("DisplayVersion", &app.version),
        ("InstallLocation", home.to_str()?),
        ("DisplayIcon", &app.icon),
        ("UninstallString", &app.command),
    ] {
        if record.strict_string(name).ok()? != expected {
            return None;
        }
    }
    let product = Reader::open(false, X64, PRODUCT).ok()?;
    (product.strict_string("").ok()? == app.icon
        && product.strict_string("Version").ok()? == app.version
        && product.strict_string("InstallDir").ok()? == home.to_str()?
        && no_other_product(true))
    .then_some(())
}

// The entry must have been created in the same installation as its independent
// uninstaller. Time proximity is only a veto on top of the other evidence.
fn contemporaneous(times: [u64; 4]) -> bool {
    let min = times.iter().copied().min().unwrap_or(0);
    min != 0 && times.iter().all(|t| t - min <= 10 * 10_000_000)
}

pub(super) fn prove(probe: &Probe, app: &Entry, roots: &Roots, obs: &Observation) -> Option<Proof> {
    let home = app.location.as_deref()?;
    let main = home.join("vlc.exe");
    let remover = home.join("uninstall.exe");
    if !registered(app, home)
        || obs.owner != app.source
        || obs.direct.as_os_str() != main.as_os_str()
        || !scope(roots, &obs.path, &main)
        || !probe.launch_allowed(&main)
        || !probe.launch_allowed(&remover)
        || probe.guard.conflict(app, &rules::reference_path(home))
        || !verified::single_source(app)
        || !registry::unchanged(app)
    {
        return None;
    }
    matching_keys(app, home)?;
    let (_root, id) = files::product_volume(home).ok()?;
    let dir = files::inspect(home).ok()?;
    if !id.starts_with(dir.identity.get(..8)?) {
        return None;
    }
    let core = home.join("libvlccore.dll");
    let engine = home.join("libvlc.dll");
    let mut pins = Vec::new();
    for path in [&main, &remover, &core, &engine, &obs.path] {
        let pin = files::product::pin_image(path)?;
        if pin.id == "missing" {
            return None;
        }
        pins.push(pin);
    }
    let link = std::fs::metadata(&obs.path).ok()?;
    let uninstall = std::fs::metadata(&remover).ok()?;
    if !contemporaneous([
        link.creation_time(),
        link.last_write_time(),
        uninstall.creation_time(),
        uninstall.last_write_time(),
    ]) || !files::vlc_installed(&obs.path, &main, &obs.stamp)
    {
        return None;
    }
    let version = format!("{},0", app.version.replace('.', ","));
    for path in [&main, &core, &engine] {
        let info = files::product::read(path)?;
        if info.name != KEY
            || info.company != COMPANY
            || info.version != version
            || info.description != KEY
            || path == &main && info.original != "vlc.exe"
        {
            return None;
        }
    }
    matching_keys(app, home)?;
    if files::inspect(home).ok()? != dir {
        return None;
    }
    Some(Proof {
        seen: obs.clone(),
        entry: app.clone(),
        main,
        remover: Some(remover),
        alternate: None,
        home: dir,
        root_volume: Some(id),
        basis: "皮肤入口仅含固定的皮肤模式参数。已核实同菜单主入口和发行说明、两处登记、程序和两个核心库的版本与发布者、安装时间及原文件标识。卸载后还需确认两处登记及原安装目录均已消失。",
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::catalog::fixture;

    #[test]
    fn only_the_exact_common_skin_entry_can_be_observed() {
        let root = Path::new(r"C:\Example\Programs");
        let link = root.join(git::VLC);
        let target = Path::new(r"D:\VLC\vlc.exe");
        let mut roots = Roots::default();
        roots.shortcuts.push(rules::ShortcutRoot {
            dir: root.into(),
            menu: true,
            user: false,
        });
        assert!(scope(&roots, &link, target));
        assert!(!scope(&roots, &root.join("Other").join(git::VLC), target));
        assert!(!scope(
            &roots,
            &link.with_file_name("VLC media player - reset preferences and cache files.lnk"),
            target
        ));
        assert!(!scope(&roots, &link, Path::new(r"D:\Other\VLC\vlc.exe")));
        roots.shortcuts.push(rules::ShortcutRoot {
            dir: root.into(),
            menu: true,
            user: true,
        });
        assert!(!scope(&roots, &link, target));
    }

    #[test]
    fn registration_and_dates_must_belong_to_one_vlc_install() {
        let home = Path::new(r"D:\VLC");
        let mut app = fixture(KEY, COMPANY, "3.0.21", None, false);
        app.source.view = X64;
        app.location = Some(home.into());
        app.icon = home.join("vlc.exe").display().to_string();
        app.command = format!("\"{}\"", home.join("uninstall.exe").display());
        assert!(registered(&app, home));
        assert!(same_product(&app));
        app.command.push_str(" /S");
        assert!(!registered(&app, home));
        app.source.key = "Another".into();
        app.name = "VLC media player nightly".into();
        assert!(same_product(&app));
        assert!(contemporaneous([3, 4, 7, 8]));
        assert!(!contemporaneous([0, 3, 4, 5]));
        assert!(!contemporaneous([1, 2, 3, 100_000_002]));
    }
}
