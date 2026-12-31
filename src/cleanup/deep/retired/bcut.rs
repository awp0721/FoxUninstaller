//! One machine-wide BCUT menu entry. The personal desktop link can refer
//! to a prior installation at the same address. Never accept it by name.
use super::*;
use crate::cleanup::deep::Reader;
use std::{fs, os::windows::fs::MetadataExt};
use windows_sys::Win32::System::Registry::KEY_WOW64_32KEY as X86;

pub(super) const KEY: &str = "必剪_is1";
const COMPANY: &str = "上海哔哩哔哩动画有限公司";
const HOME: &str = "BcutBilibili";
const EXE: &str = "BCUT.exe";
const ICON: &str = "BCUT_Deskpic.ico";
const REMOVE: &str = "unins000.exe";
const DATA: &str = "unins000.dat";
const LINK: &str = "必剪.lnk";

pub(super) fn pair(link: &Path, target: &Path) -> bool {
    let Some(drive) = target.parent().and_then(Path::parent) else {
        return false;
    };
    link.file_name().is_some_and(|s| s == LINK)
        && drive.to_str().is_some_and(
            |s| matches!(s.as_bytes(),[letter,b':',b'\\'] if letter.is_ascii_alphabetic()),
        )
        && target.as_os_str() == drive.join(HOME).join(EXE).as_os_str()
}

pub(super) fn scope(roots: &Roots, link: &Path, target: &Path) -> bool {
    if !pair(link, target) || !roots.valid_shortcut(link, false) {
        return false;
    }
    let mut menus = roots.shortcuts.iter().filter(|r| r.menu && !r.user);
    let id = rules::reference_path(link);
    menus.next().is_some_and(|r| same(&r.dir.join(LINK), link))
        && menus.next().is_none()
        && link.ancestors().last().is_some_and(files::fixed)
        && !roots
            .shortcuts
            .iter()
            .any(|r| (r.user || !r.menu) && rules::below(&rules::reference_path(&r.dir), &id))
}

pub(super) fn same_product(app: &Entry) -> bool {
    app.source.key.eq_ignore_ascii_case(KEY)
        || app.name.starts_with("必剪")
        || app.name.to_ascii_lowercase().starts_with("bcut")
}

// Build every path from the registration and fixed names. /SILENT is
// compared literally only. Neither an executable nor its arguments are run.
fn registered_home(app: &Entry) -> Option<PathBuf> {
    let registered = app.location.as_deref()?;
    let home = registered.parent()?.join(HOME);
    (!app.source.user
        && app.source.view == X86
        && app.source.key == KEY
        && app.name == "必剪"
        && app.publisher == COMPANY
        && rules::supports_force(app)
        && registered == home
        && pair(Path::new(LINK), &home.join(EXE))
        && app.version.split('.').count() == 4
        && app
            .version
            .split('.')
            .all(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
        && app.icon == home.join(ICON).to_str()?
        && app.command == format!("\"{}\" /SILENT", home.join(REMOVE).display()))
    .then_some(home)
}

fn registration(app: &Entry, home: &Path) -> Option<String> {
    let r = Reader::open(false, X86, &format!(r"{}\{}", registry::ROOT, KEY)).ok()?;
    let date = r.strict_string("InstallDate").ok()?;
    if date.len() != 8 || app.date.is_empty() || crate::catalog::display_date(&date) != app.date {
        return None;
    }
    for (key, expected) in [
        ("DisplayName", app.name.as_str()),
        ("Publisher", COMPANY),
        ("DisplayVersion", &app.version),
        ("DisplayIcon", &app.icon),
        ("InstallLocation", &format!("{}\\", home.display())),
        ("Inno Setup: App Path", home.to_str()?),
        ("Inno Setup: Icon Group", "(Default)"),
        ("Inno Setup: Setup Version", "5.5.1.ee2 (u)"),
        ("UninstallString", &app.command),
        ("QuietUninstallString", &app.command),
        ("UninstallDataFile", home.join(DATA).to_str()?),
    ] {
        if r.strict_string(key).ok()? != expected {
            return None;
        }
    }
    Some(date)
}

// Windows FILETIME ticks. These time limits can only veto an otherwise
// verified link. A later recreation or delay cannot strengthen attribution.
fn one_install(times: [u64; 6]) -> bool {
    const SECOND: u64 = 10_000_000;
    times[0] > 0
        && times.is_sorted()
        && times[5] - times[0] <= 300 * SECOND
        && times[5] - times[2] <= 2 * SECOND
}

pub(super) fn prove(
    probe: &Probe,
    app: &Entry,
    roots: &Roots,
    obs: &Observation,
    limit: &mut Option<&'static str>,
) -> Option<Proof> {
    let home = registered_home(app)?;
    let main = home.join(EXE);
    let remover = home.join(REMOVE);
    let icon = home.join(ICON);
    let data = home.join(DATA);
    if obs.owner != app.source
        || obs.direct.as_os_str() != main.as_os_str()
        || !scope(roots, &obs.path, &main)
        || !probe.launch_allowed(&main)
        || !probe.launch_allowed(&remover)
        || probe.guard.conflict(app, &rules::reference_path(&home))
        || probe
            .guard
            .entries
            .iter()
            .any(|other| other.source != app.source && same_product(other))
        || !verified::single_source(app)
        || !registry::unchanged(app)
    {
        return None;
    }
    let date = registration(app, &home)?;
    let (_root, id) = files::product_volume(&home).ok()?;
    let dir = files::inspect(&home).ok()?;
    if !id.starts_with(dir.identity.get(..8)?) {
        return None;
    }
    let mut pins = Vec::new();
    for path in [&main, &remover, &icon, &data, &obs.path] {
        let pin = files::product::pin_image(path)?;
        if pin.id == "missing" {
            return None;
        }
        pins.push(pin);
    }
    let link = fs::metadata(&obs.path).ok()?;
    if !one_install([
        fs::metadata(&remover).ok()?.creation_time(),
        fs::metadata(&main).ok()?.creation_time(),
        fs::metadata(&icon).ok()?.creation_time(),
        link.creation_time(),
        link.last_write_time(),
        fs::metadata(&data).ok()?.last_write_time(),
    ]) || local_date(link.creation_time())? != date
        || !files::bcut_installed(&obs.path, &main, &obs.stamp)
    {
        return None;
    }
    let info = files::product::read(&main)?;
    if info.name != "BCUT"
        || info.original != EXE
        || info.version != app.version
        || files::inspect(&home).ok()? != dir
        || !registry::unchanged(app)
        || registration(app, &home)? != date
    {
        return None;
    }
    if !files::signer::signed_by(&main, COMPANY) {
        *limit = Some(
            "必剪公共菜单入口的目标文件标识、版本和安装时间相符，但离线验证未能完整确认发布者签名及证书链，继续保留。",
        );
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
        basis: "必剪公共菜单的无参数入口与本机安装登记、创建时间、图标、主程序版本和发布者签名一致，文件标识与卷标识均已核实。仍需确认原登记和整个安装目录已消失。",
    };
    (proof.clear(probe.guard) && proof.unshared(&probe.system_programs)).then_some(proof)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::catalog::fixture;

    #[test]
    fn accepts_only_the_direct_common_menu_without_overlapping_roots() {
        let menu = Path::new(r"C:\Test\Programs");
        let desktop = Path::new(r"C:\Test\Desktop");
        let main = Path::new(r"D:\BcutBilibili\BCUT.exe");
        let mut roots = Roots::default();
        for (dir, user) in [(menu, false), (desktop, true)] {
            roots.shortcuts.push(rules::ShortcutRoot {
                dir: dir.into(),
                menu: !user,
                user,
            });
        }
        let link = menu.join(LINK);
        assert!(scope(&roots, &link, main));
        assert!(!scope(&roots, &desktop.join(LINK), main));
        assert!(!scope(&roots, &menu.join("Other").join(LINK), main));
        assert!(!scope(
            &roots,
            &link,
            Path::new(r"D:\BcutBilibili\unins000.exe")
        ));
        assert!(!scope(
            &roots,
            &link,
            Path::new(r"D:\App\BcutBilibili\BCUT.exe")
        ));
        roots.shortcuts[1].dir = menu.into();
        assert!(!scope(&roots, &link, main));
    }

    #[test]
    fn a_different_registration_or_switch_cannot_supply_a_path() {
        let home = Path::new(r"D:\BcutBilibili");
        let mut app = fixture("必剪", COMPANY, "3.11.4.100", None, false);
        app.source.key = KEY.into();
        app.source.view = X86;
        app.location = Some(PathBuf::from(r"D:\BcutBilibili\"));
        app.icon = home.join(ICON).display().to_string();
        app.command = format!("\"{}\" /SILENT", home.join(REMOVE).display());
        assert_eq!(registered_home(&app).as_deref(), Some(home));
        app.command.push_str(" /OTHER");
        assert!(registered_home(&app).is_none());
        app.source.key = "Other".into();
        assert!(same_product(&app));
        app.name = "Other".into();
        assert!(!same_product(&app));
        app.source.key = KEY.into();
        assert!(same_product(&app));
    }

    #[test]
    fn timing_disagreements_veto_a_link() {
        assert!(one_install([1, 2, 3, 4, 5, 6]));
        assert!(!one_install([1, 2, 4, 3, 5, 6]));
        assert!(!one_install([1, 2, 3, 4, 5, 20_000_004]));
        assert!(!one_install([
            1,
            2,
            3_000_000_000,
            3_000_000_001,
            3_000_000_002,
            3_000_000_003
        ]));
    }
}
