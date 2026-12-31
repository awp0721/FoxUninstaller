//! An Inno package and its control panel have different version numbers.
//! The same installer GUID independently names the machine Run value. That
//! value and the audio driver are read-only vetoes, never cleanup targets.
use super::*;
use crate::cleanup::{
    deep::{Reader, inventory::COMMON},
    keys::RUN,
};
use std::{
    fs::{self, File},
    io::{ErrorKind, Read},
    os::windows::fs::MetadataExt,
};
use windows_sys::Win32::System::Registry::{KEY_WOW64_64KEY as X64, REG_EXPAND_SZ, REG_SZ};

const HOME: &str = "USB Gaming Headset";
const TITLE: &str = "USB Gaming Headset 版本 1.0.5";
const PUBLISHER: &str = "C-Media Electronics, Inc.";
const PANEL: &str = r"CPL\XIBERIA Audio Center_x64.exe";
const LINK: &str = "XIBERIA Audio Center.lnk";
const REMOVE: &str = "unins000.exe";
const ICON: &str = "SetupIcon.ico";
const DRIVER: &str = "XIBERIA_GAMING_HEADSET";
const IMAGE: &str = r"\SystemRoot\System32\drivers\XIBERIA_GAMING_HEADSET.sys";

// Do not infer a working directory from the Run command, icon or a link.
pub(in crate::cleanup) fn home(target: &Path) -> Option<&Path> {
    let drive = target.ancestors().last()?;
    if !matches!(drive.to_str()?.as_bytes(),[letter,b':',b'\\'] if letter.is_ascii_alphabetic()) {
        return None;
    }
    let dir = target.parent()?.parent()?;
    (drive.join(HOME).as_os_str() == dir.as_os_str()
        && dir.join(PANEL).as_os_str() == target.as_os_str())
    .then_some(dir)
}

pub(super) fn pair(link: &Path, target: &Path) -> bool {
    link.file_name().is_some_and(|n| n == LINK) && home(target).is_some()
}

fn location(roots: &Roots, menu: bool) -> Option<PathBuf> {
    let mut common = roots.shortcuts.iter().filter(|r| !r.user && r.menu == menu);
    let dir = &common.next()?.dir;
    let link = if menu {
        let folder = dir.join(HOME);
        if !roots.valid_public_menu(&folder) {
            return None;
        }
        folder.join(LINK)
    } else {
        dir.join(LINK)
    };
    let id = rules::reference_path(&link);
    (common.next().is_none()
        && roots.valid_shortcut(&link, false)
        && link.ancestors().last().is_some_and(files::fixed)
        && !roots.shortcuts.iter().any(|r| {
            (r.user || r.menu != menu) && rules::below(&rules::reference_path(&r.dir), &id)
        }))
    .then_some(link)
}

pub(super) fn scope(roots: &Roots, link: &Path, target: &Path) -> bool {
    pair(link, target)
        && [true, false].into_iter().any(|menu| {
            location(roots, menu).is_some_and(|path| path.as_os_str() == link.as_os_str())
        })
}

pub(super) fn same_product(app: &Entry) -> bool {
    let name = app.name.to_ascii_lowercase();
    app.source.key.eq_ignore_ascii_case(rules::HEADSET_KEY)
        || rules::HEADSET_KEY
            .strip_suffix("_is1")
            .is_some_and(|guid| app.source.key.eq_ignore_ascii_case(guid))
        || ["usb gaming headset", "xiberia"]
            .iter()
            .any(|s| name.starts_with(s))
}

fn registered(app: &Entry, dir: &Path) -> bool {
    !app.source.user
        && app.source.view == X64
        && app.source.key == rules::HEADSET_KEY
        && rules::supports_force(app)
        && app.name == TITLE
        && app.publisher == PUBLISHER
        && app.version == "1.0.5"
        && app.location.as_deref() == Some(dir)
        && app.icon == dir.join(ICON).display().to_string()
        && app.command == format!("\"{}\"", dir.join(REMOVE).display())
}

// Unrecognized types, present-but-empty values and unreadable keys cannot
// be used as evidence of absence. The command is only compared as text.
fn setting_matches(
    value: std::io::Result<Option<(u32, Vec<u8>)>>,
    expected: Option<(u32, &str)>,
) -> bool {
    match (value, expected) {
        (Ok(None), None) => true,
        (Ok(Some((kind, raw))), Some((wanted, text))) => {
            kind == wanted
                && raw
                    .into_iter()
                    .eq(crate::wide(text).into_iter().flat_map(u16::to_le_bytes))
        }
        _ => false,
    }
}

fn run_matches(guid: &str, installed: Option<&Path>) -> bool {
    COMMON.into_iter().all(|(user, view)| {
        let expected = installed
            .filter(|_| !user && view == X64)
            .map(|main| format!("\"{}\" /h /d /i", main.display()));
        match Reader::open(user, view, RUN) {
            Ok(r) => setting_matches(r.raw(guid), expected.as_deref().map(|s| (REG_SZ, s))),
            Err(e) => expected.is_none() && e.kind() == ErrorKind::NotFound,
        }
    })
}

// Resolve the active control set explicitly. An installed driver may still
// be serving other users even after the application has disappeared.
fn driver_matches(installed: bool) -> bool {
    let Some(current @ 1..=999) = Reader::open(false, X64, r"SYSTEM\Select")
        .and_then(|r| r.number("Current"))
        .ok()
        .flatten()
    else {
        return false;
    };
    let Ok(services) = Reader::open(
        false,
        X64,
        &format!(r"SYSTEM\ControlSet{current:03}\Services"),
    ) else {
        return false;
    };
    match services.child(DRIVER) {
        Ok(driver) => {
            installed
                && matches!(driver.number("Type"), Ok(Some(1)))
                && setting_matches(driver.raw("ImagePath"), Some((REG_EXPAND_SZ, IMAGE)))
        }
        Err(e) => !installed && e.kind() == ErrorKind::NotFound,
    }
}

pub(super) fn gone() -> bool {
    rules::HEADSET_KEY.strip_suffix("_is1").is_some_and(|guid| {
        registration_missing(rules::HEADSET_KEY)
            && registration_missing(guid)
            && run_matches(guid, None)
            && driver_matches(false)
    })
}

fn registration(app: &Entry, dir: &Path) -> Option<String> {
    let guid = rules::HEADSET_KEY.strip_suffix("_is1")?;
    if !verified::single_source(app)
        || !registration_missing(guid)
        || !registry::unchanged(app)
        || !run_matches(guid, Some(&dir.join(PANEL)))
        || !driver_matches(true)
    {
        return None;
    }
    let r = Reader::open(
        false,
        X64,
        &format!(r"{}\{}", registry::ROOT, rules::HEADSET_KEY),
    )
    .ok()?;
    let date = r.strict_string("InstallDate").ok()?;
    if date.len() != 8 || app.date.is_empty() || crate::catalog::display_date(&date) != app.date {
        return None;
    }
    for (key, expected) in [
        ("DisplayName", TITLE),
        ("DisplayVersion", "1.0.5"),
        ("Publisher", PUBLISHER),
        ("DisplayIcon", &app.icon),
        ("InstallLocation", &format!("{}\\", dir.display())),
        ("Inno Setup: App Path", dir.to_str()?),
        ("Inno Setup: Icon Group", HOME),
        ("Inno Setup: Setup Version", "6.2.2"),
        ("UninstallString", &app.command),
        ("QuietUninstallString", &format!("{} /SILENT", app.command)),
    ] {
        if r.strict_string(key).ok()? != expected {
            return None;
        }
    }
    Some(date)
}

// Only compare this particular bundle. Both images and all parents remain
// locked against writes and replacement during these bounded reads.
fn payload(path: &Path, size: usize, digest: &str) -> Option<()> {
    let file = File::open(path).ok()?;
    if file.metadata().ok()?.len() != size as u64 {
        return None;
    }
    let mut bytes = Vec::new();
    bytes.try_reserve_exact(size).ok()?;
    file.take(size as u64 + 1).read_to_end(&mut bytes).ok()?;
    (bytes.len() == size && crate::local::sha256(&bytes).ok()? == digest).then_some(())
}

fn one_install(times: [u64; 9]) -> bool {
    const SECOND: u64 = 10_000_000;
    times[0] > 0
        && times.is_sorted()
        && times[8] - times[0] <= 300 * SECOND
        && times[8] - times[3] <= 2 * SECOND
}

pub(super) fn prove(probe: &Probe, app: &Entry, roots: &Roots, obs: &Observation) -> Option<Proof> {
    let dir = home(&obs.direct)?;
    if obs.owner != app.source
        || !registered(app, dir)
        || !scope(roots, &obs.path, &obs.direct)
        || !probe.launch_allowed(&obs.direct)
        || !probe.launch_allowed(&dir.join(REMOVE))
        || probe
            .guard
            .entries
            .iter()
            .any(|other| other.source != app.source && same_product(other))
        || probe.guard.conflict(app, &rules::reference_path(dir))
    {
        return None;
    }
    let menu = location(roots, true)?;
    let desk = location(roots, false)?;
    let main = dir.join(PANEL);
    let remover = dir.join(REMOVE);
    let icon = dir.join(ICON);
    let data = dir.join("unins000.dat");
    let date = registration(app, dir)?;
    let (_root, id) = files::product_volume(dir).ok()?;
    let home = files::inspect(dir).ok()?;
    if !id.starts_with(home.identity.get(..8)?) {
        return None;
    }
    let mut pins = Vec::new();
    for path in [&menu, &desk, &main, &remover, &icon, &data] {
        if probe.guard.conflict(app, &rules::reference_path(path)) {
            return None;
        }
        let pin = files::product::pin_image(path)?;
        if pin.id == "missing" {
            return None;
        }
        pins.push(pin);
    }
    let (a, t) = files::shortcut(&menu).ok()?;
    let (b, u) = files::shortcut(&desk).ok()?;
    if t != main
        || u != main
        || !duplicates::copies(&a, &b)
        || &obs.stamp != if obs.path == menu { &a } else { &b }
        || !files::xiberia_installed(&menu, &main, &a)
    {
        return None;
    }
    let desk_meta = fs::metadata(desk).ok()?;
    let menu_meta = fs::metadata(menu).ok()?;
    let data_meta = fs::metadata(data).ok()?;
    if !one_install([
        data_meta.creation_time(),
        fs::metadata(&remover).ok()?.creation_time(),
        fs::metadata(&main).ok()?.creation_time(),
        fs::metadata(&icon).ok()?.creation_time(),
        desk_meta.creation_time(),
        desk_meta.last_write_time(),
        menu_meta.creation_time(),
        menu_meta.last_write_time(),
        data_meta.last_write_time(),
    ]) || local_date(menu_meta.creation_time())? != date
    {
        return None;
    }
    let panel = files::product::read(&main)?;
    if panel.name != "XIBERIA Audio Center"
        || panel.description != panel.name
        || panel.original != "XIBERIA Audio Center.exe"
        || panel.version != "1.0.4.0"
    {
        return None;
    }
    payload(
        &main,
        6_579_304,
        "sha256:04405598f9734b1c1f4f9b1ea0a3ddbfade9f5fcabab090184da29f18866d2b7",
    )?;
    payload(
        &remover,
        3_172_795,
        "sha256:a96976bc3ad7a3577e68825cae318867598578871715b0cbf3f99133f8606df8",
    )?;
    if registration(app, dir)? != date || files::inspect(dir).ok()? != home {
        return None;
    }
    Some(Proof {
        seen: obs.clone(),
        entry: app.clone(),
        main,
        remover: Some(remover),
        alternate: None,
        home,
        root_volume: Some(id),
        basis: "公共桌面与菜单的两个无参数入口摘要相同。安装器和启动登记使用同一产品标识，已核对控制面板与卸载器摘要、文件标识和安装时间。卸载后须原目录、登记、启动值及耳机驱动登记均已消失。仅处理入口。",
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::catalog::fixture;

    #[test]
    fn package_and_control_panel_need_the_exact_registered_pair() {
        let dir = Path::new(r"D:\USB Gaming Headset");
        let target = dir.join(PANEL);
        assert_eq!(home(&target), Some(dir));
        assert!(pair(Path::new(LINK), &target));
        assert!(!pair(Path::new(LINK), &dir.join(REMOVE)));
        assert!(!pair(Path::new("Other.lnk"), &target));
        assert!(home(&Path::new(r"D:\Apps\USB Gaming Headset").join(PANEL)).is_none());
        assert!(home(&dir.join("..").join(HOME).join(PANEL)).is_none());
        let mut app = fixture(TITLE, PUBLISHER, "1.0.5", None, false);
        app.source.key = rules::HEADSET_KEY.into();
        app.source.view = X64;
        app.location = Some(dir.join(""));
        app.icon = dir.join(ICON).display().to_string();
        app.command = format!("\"{}\"", dir.join(REMOVE).display());
        assert!(registered(&app, dir));
        app.source.user = true;
        assert!(!registered(&app, dir));
        app.source.user = false;
        app.version = "1.0.4.0".into();
        assert!(!registered(&app, dir));
        app.source.key = "Other".into();
        app.name = "Xiberia 2".into();
        assert!(same_product(&app));
        app.name = "Other".into();
        assert!(!same_product(&app));
        app.source.key = rules::HEADSET_KEY.trim_end_matches("_is1").into();
        assert!(same_product(&app));
    }

    #[test]
    fn a_matching_filename_on_a_personal_or_ambiguous_desktop_is_not_enough() {
        let base = std::env::current_dir().unwrap().join("target");
        let public = base.join("Desktop");
        let user = base.join("Personal");
        let menu = base.join("Programs");
        let mut roots = Roots::default();
        roots
            .startup
            .push(rules::reference_path(&menu.join("Startup")));
        for (dir, user, menu) in [
            (&public, false, false),
            (&user, true, false),
            (&menu, false, true),
        ] {
            roots.shortcuts.push(rules::ShortcutRoot {
                dir: dir.clone(),
                user,
                menu,
            });
        }
        let target = Path::new(r"D:\USB Gaming Headset").join(PANEL);
        assert!(scope(&roots, &public.join(LINK), &target));
        assert!(!scope(&roots, &user.join(LINK), &target));
        assert!(!scope(&roots, &menu.join(LINK), &target));
        roots.shortcuts[1].dir = public.clone();
        assert!(!scope(&roots, &public.join(LINK), &target));
    }

    #[test]
    fn a_changed_run_switch_wrong_type_or_incomplete_read_never_matches() {
        let bytes = |text: &str| {
            crate::wide(text)
                .into_iter()
                .flat_map(u16::to_le_bytes)
                .collect::<Vec<_>>()
        };
        let run = "\"example.exe\" /h /d /i";
        let expected = Some((REG_SZ, run));
        assert!(setting_matches(Ok(Some((REG_SZ, bytes(run)))), expected));
        assert!(!setting_matches(
            Ok(Some((REG_EXPAND_SZ, bytes(run)))),
            expected
        ));
        assert!(!setting_matches(
            Ok(Some((REG_SZ, bytes(&format!("{run} /q"))))),
            expected
        ));
        assert!(!setting_matches(Ok(Some((REG_SZ, bytes("")))), None));
        assert!(!setting_matches(
            Err(ErrorKind::PermissionDenied.into()),
            None
        ));
        assert!(setting_matches(Ok(None), None));
        assert!(!setting_matches(Ok(None), Some((REG_EXPAND_SZ, IMAGE))));
    }

    #[test]
    fn stale_or_recreated_copies_veto_the_installation_timeline() {
        let mut times = [1, 2, 3, 4, 5, 6, 7, 8, 9];
        assert!(one_install(times));
        times[5] = 12;
        assert!(!one_install(times));
        times[5] = 6;
        times[8] = 20_000_005;
        assert!(!one_install(times));
    }
}
