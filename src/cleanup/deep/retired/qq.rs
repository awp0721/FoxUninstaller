//! One QQ NT launcher on the machine-wide Start menu. The installed launcher
//! and the auto-updated runtime have different versions. Require the installer
//! and the updater to agree about the same root. Never execute or follow a
//! command, DLL or path from either manifest.
use super::*;
use crate::cleanup::deep::{Reader, inventory};
use std::{fs, io::Read, os::windows::fs::MetadataExt};
use windows_sys::Win32::System::Registry::{KEY_WOW64_32KEY as X86, KEY_WOW64_64KEY as X64};

const CLIENT: &str = r"SOFTWARE\Tencent\QQNT";
const PUBLISHER: &str = "腾讯科技(深圳)有限公司";
const LINK: &str = r"腾讯软件\QQ\QQ.lnk";
const MAIN: &str = "QQ.exe";
const EXTRA: &str = "QQEX.exe";
const REMOVER: &str = "Uninstall.exe";
const CONFIG: &str = r"versions\config.json";

pub(super) fn pair(link: &Path, target: &Path) -> bool {
    let Some(root) = target.parent().and_then(Path::parent) else {
        return false;
    };
    link.ends_with(LINK)
        && root.to_str().is_some_and(
            |s| matches!(s.as_bytes(),[letter,b':',b'\\'] if letter.is_ascii_uppercase()),
        )
        && target.as_os_str() == root.join("qq").join(MAIN).as_os_str()
}

pub(super) fn scope(roots: &Roots, link: &Path, target: &Path) -> bool {
    if !pair(link, target) || !roots.valid_shortcut(link, false) {
        return false;
    }
    let id = rules::reference_path(link);
    let mut menus = roots.shortcuts.iter().filter(|r| r.menu && !r.user);
    menus
        .next()
        .is_some_and(|r| r.dir.join(LINK).as_os_str() == link.as_os_str())
        && menus.next().is_none()
        && !roots
            .shortcuts
            .iter()
            .any(|r| (r.user || !r.menu) && rules::below(&rules::reference_path(&r.dir), &id))
}

pub(super) fn same_product(app: &Entry) -> bool {
    let aliases = rules::aliases(app);
    ["qq", "qqnt", "腾讯qq"].iter().any(|s| {
        app.source.key.eq_ignore_ascii_case(s) || aliases.iter().any(|a| a.eq_ignore_ascii_case(s))
    })
}

fn missing(user: bool, view: u32) -> bool {
    Reader::open(user, view, CLIENT).is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound)
}

pub(super) fn gone() -> bool {
    registration_missing("QQ") && inventory::COMMON.into_iter().all(|(u, v)| missing(u, v))
}

// Accept numeric versions only. No component from this field is ever
// interpolated into a path until the entire string has been validated.
fn build(version: &str) -> Option<String> {
    let (series, n) = version.rsplit_once('.')?;
    (version.len() <= 32
        && version.starts_with("9.9.")
        && series.split('.').count() == 3
        && version
            .split('.')
            .all(|s| !s.is_empty() && s.len() <= 8 && s.bytes().all(|c| c.is_ascii_digit())))
    .then(|| format!("{series}-{n}"))
}

fn installed(app: &Entry, home: &Path) -> Option<String> {
    if app.source.user
        || app.source.view != X86
        || app.source.key != "QQ"
        || app.name != "QQ"
        || app.publisher != PUBLISHER
        || app.location.is_some()
        || app.icon != format!("{},0", home.join(MAIN).display())
        || app.command != home.join(REMOVER).to_str()?
        || !rules::supports_force(app)
        || !missing(false, X64)
        || !verified::single_source(app)
        || !registry::unchanged(app)
    {
        return None;
    }
    let un = Reader::open(false, X86, &format!(r"{}\QQ", registry::ROOT)).ok()?;
    for (name, expected) in [
        ("DisplayName", &app.name),
        ("DisplayVersion", &app.version),
        ("DisplayIcon", &app.icon),
        ("Publisher", &app.publisher),
        ("UninstallString", &app.command),
    ] {
        if un.strict_string(name).ok()? != *expected {
            return None;
        }
    }
    let machine = Reader::open(false, X86, CLIENT).ok()?;
    let user = Reader::open(true, X64, CLIENT).ok()?;
    if un.number("NoModify").ok()?? != 1
        || un.number("NoRepair").ok()?? != 1
        || machine.strict_string("Install").ok()? != home.to_str()?
        || machine.strict_string("version").ok()? != app.version
        || machine.strict_string("rversion").ok()? != app.version
        || user.name(0, false).ok()?.is_some()
        || !user.name(0, true).ok()??.eq_ignore_ascii_case("version")
        || user.name(1, true).ok()?.is_some()
    {
        return None;
    }
    build(&user.strict_string("version").ok()?)
}

// Recognize only the literal installer schema. No general-purpose XML parser,
// entity expansion, comments or nested instructions. Every intermediate path
// is checked as text. The only external file must be this exact menu entry.
const HEAD: &str = "<Uninstall>\n    <Version versionnum=\"1.0\"/>\n    <Files>\n";
const TAIL: &str = r#"    </Files>
    <Registry>
        <Key rootkey="HKLM" subkey="SOFTWARE\Tencent\QQNT">
            <Value name="Install" type="Str" data="$intallpath$"/>
            <Value name="version" type="Str" data="$setupversion$"/>
            <Value name="rversion" type="Str" data="$reportversion$"/>
        </Key>
        <Key rootkey="HKLM" subkey="SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall\QQ">
            <Value name="EstimatedSize" type="DWord" data="$estimatedsize$"/>
            <Value name="DisplayIcon" type="Str" data="$intallpath$\QQ.exe,0"/>
            <Value name="DisplayName" type="Str" data="QQ"/>
            <Value name="DisplayVersion" type="Str" data="$setupversion$"/>
            <Value name="NoModify" type="DWord" data="1"/>
            <Value name="NoRepair" type="DWord" data="1"/>
            <Value name="Publisher" type="Str" data="腾讯科技(深圳)有限公司"/>
            <Value name="UninstallString" type="Str" data="$intallpath$\Uninstall.exe"/>
        </Key>
        <Key rootkey="HKCU" subkey="SOFTWARE\Tencent\QQNT">
            <Value name="version" type="Str" data="$setupversion$"/>
        </Key>
    </Registry>
    <Regsvr/>
</Uninstall>
"#;

fn manifest(raw: &str, home: &Path, link: &Path, base: &str) -> Option<()> {
    let text = raw.replace("\r\n", "\n");
    let list = text.strip_prefix(HEAD)?.strip_suffix(TAIL)?;
    let dir = home.to_str()?;
    let prefix = format!("{dir}\\");
    let paths = list
        .strip_prefix(&format!("        <Dir path=\"{dir}\"/>\n"))?
        .strip_suffix(&format!("        <File path=\"{}\"/>\n", link.to_str()?))?;
    let runtime = format!(r"versions\{base}\QQNT.dll");
    let expected = [MAIN, EXTRA, REMOVER, CONFIG, &runtime];
    let mut seen = HashSet::new();
    let mut matches = 0;
    for (index, line) in paths.split_terminator('\n').enumerate() {
        let file = line.starts_with("        <File path=\"");
        let relative = line
            .strip_prefix(if file {
                "        <File path=\""
            } else {
                "        <Dir path=\""
            })?
            .strip_suffix("\"/>")?
            .strip_prefix(&prefix)?;
        if index >= 4096
            || relative.len() > 512
            || !relative.bytes().all(|b| {
                b.is_ascii_alphanumeric() || matches!(b, b'_' | b'\\' | b' ' | b'.' | b'-')
            })
            || relative
                .split('\\')
                .any(|n| n.is_empty() || n.starts_with([' ', '.']) || n.ends_with([' ', '.']))
            || relative.to_ascii_lowercase().ends_with(".lnk")
            || !seen.insert(relative.to_ascii_lowercase())
        {
            return None;
        }
        if file && expected.contains(&relative) {
            matches += 1;
        }
    }
    (matches == expected.len()).then_some(())
}

// Exact field order also disallows duplicate JSON keys or pending updates.
// Ignore the old build as a source of paths. Its syntax is checked only.
fn versions(raw: &str, base: &str, current: &str) -> bool {
    let Some((_, n)) = base.rsplit_once('-') else {
        return false;
    };
    let head = format!(
        "{{\n  \"baseVersion\": \"{base}\",\n  \"curVersion\": \"{current}\",\n  \"prevVersion\": \""
    );
    let tail = format!(
        r#"",
  "onErrorVersions": [],
  "buildId": "{n}",
  "unzipRetryCount": 0,
  "readyVersion": "",
  "readyInstaller": "",
  "retryTimes": 0,
  "notarized": false
}}"#
    );
    raw.strip_prefix(&head)
        .and_then(|s| s.strip_suffix(&tail))
        .is_some_and(|s| {
            s.len() <= 32
                && s.bytes()
                    .all(|b| b.is_ascii_digit() || matches!(b, b'.' | b'-'))
        })
}

// Call only while pin_image holds the file and all parents against writes
// and renames. The secondary handle inherits a strict read limit.
fn read_pinned(path: &Path, limit: u64) -> Option<String> {
    let file = fs::File::open(path).ok()?;
    let size = file.metadata().ok()?.len();
    if size == 0 || size > limit {
        return None;
    }
    let mut text = String::new();
    text.try_reserve_exact(size as usize).ok()?;
    file.take(size + 1).read_to_string(&mut text).ok()?;
    (text.len() == size as usize).then_some(text)
}

fn runtime_only(home: &Path, current: &str) -> Option<()> {
    let accepted = [current, "config.json", "channel.json", "setting.json"];
    let mut seen = HashSet::new();
    for next in fs::read_dir(home.join("versions")).ok()? {
        let entry = next.ok()?;
        let name = entry.file_name().into_string().ok()?;
        let meta = entry.metadata().ok()?;
        let expected_type = if name == current {
            meta.is_dir()
        } else {
            meta.is_file()
        };
        if !accepted.contains(&name.as_str())
            || meta.file_attributes()
                & windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT
                != 0
            || !expected_type
            || !seen.insert(name)
        {
            return None;
        }
    }
    (seen.len() == accepted.len()).then_some(())
}

fn creation_order(paths: [&Path; 6]) -> Option<()> {
    const SECOND: u64 = 10_000_000;
    let mut times = [0; 6];
    for (i, path) in paths.iter().enumerate() {
        let meta = fs::metadata(path).ok()?;
        times[i] = meta.creation_time();
        // config.json can legitimately be overwritten by a later update.
        if i != 3 && !(times[i]..=times[i].checked_add(SECOND)?).contains(&meta.last_write_time()) {
            return None;
        }
    }
    (times[0] != 0
        && times.is_sorted()
        && times[5] - times[0] <= 120 * SECOND
        && times[2] - times[0] <= SECOND
        && times[4] - times[3] <= 2 * SECOND)
        .then_some(())
}

pub(super) fn prove(probe: &Probe, app: &Entry, roots: &Roots, obs: &Observation) -> Option<Proof> {
    if obs.owner != app.source || !scope(roots, &obs.path, &obs.direct) {
        return None;
    }
    let home = command::icon_location(&app.icon)?.0.parent()?.to_owned();
    let main = home.join(MAIN);
    let extra = home.join(EXTRA);
    let remover = home.join(REMOVER);
    let xml = home.join("Uninstall.xml");
    let config = home.join(CONFIG);
    let base = build(&app.version)?;
    if main.as_os_str() != obs.direct.as_os_str()
        || probe.guard.conflict(app, &rules::reference_path(&home))
        || probe
            .guard
            .conflict(app, &rules::reference_path(obs.path.parent()?))
        || probe
            .guard
            .entries
            .iter()
            .any(|other| other.source != app.source && same_product(other))
        || ![&main, &extra, &remover]
            .into_iter()
            .all(|p| probe.launch_allowed(p))
    {
        return None;
    }
    let current = installed(app, &home)?;
    let runtime = home.join("versions").join(&current).join("QQNT.dll");
    let (_pin, volume) = files::product_volume(&home).ok()?;
    let directory = files::inspect(&home).ok()?;
    if !volume.starts_with(directory.identity.get(..8)?) {
        return None;
    }
    let mut pins = Vec::new();
    for path in [&main, &extra, &remover, &xml, &config, &runtime, &obs.path] {
        let pin = files::product::pin_image(path)?;
        if pin.id == "missing" {
            return None;
        }
        pins.push(pin);
    }
    runtime_only(&home, &current)?;
    creation_order([&main, &extra, &remover, &config, &obs.path, &xml])?;
    manifest(&read_pinned(&xml, 512 * 1024)?, &home, &obs.path, &base)?;
    if !versions(&read_pinned(&config, 2048)?, &base, &current)
        || !files::qq_installed(&obs.path, &main, &obs.stamp)
    {
        return None;
    }
    let launcher = files::product::read(&main)?;
    let helper = files::product::read(&extra)?;
    let build_id = launcher
        .version
        .strip_prefix(&format!("{}-", app.version))?;
    if build_id.len() != 8
        || !build_id.bytes().all(|b| b.is_ascii_hexdigit())
        || launcher.version != helper.version
        || [(&launcher, "QQ"), (&helper, "QQEX")]
            .into_iter()
            .any(|(image, expected)| {
                image.name != expected
                    || image.description != expected
                    || image.company != "Tencent"
            })
        || files::inspect(&home).ok()? != directory
        || installed(app, &home)? != current
    {
        return None;
    }
    Some(Proof {
        seen: obs.clone(),
        entry: app.clone(),
        main,
        remover: Some(remover),
        alternate: Some(extra),
        home: directory,
        root_volume: Some(volume),
        basis: "QQ 安装器清单仅列出此公共菜单入口。已核对目标文件标识、主程序和辅助程序的构建号、安装时间、基础版本及自动更新版本对应的唯一目录。仍需确认原登记、QQNT 登记及整个安装目录均已消失。",
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_exact_common_qq_menu_may_be_considered() {
        let main = Path::new(r"D:\qq\QQ.exe");
        let menu = Path::new(r"C:\Programs");
        let link = menu.join(LINK);
        let mut roots = Roots::default();
        roots.shortcuts.push(rules::ShortcutRoot {
            dir: menu.into(),
            menu: true,
            user: false,
        });
        assert!(scope(&roots, &link, main));
        assert!(!scope(&roots, &menu.join("Other").join(LINK), main));
        assert!(!scope(&roots, &link, Path::new(r"D:\qq\QQEX.exe")));
        assert!(!scope(&roots, &link, Path::new(r"D:\Tools\qq\QQ.exe")));
        roots.shortcuts.push(rules::ShortcutRoot {
            dir: menu.into(),
            menu: true,
            user: true,
        });
        assert!(!scope(&roots, &link, main));
    }

    #[test]
    fn manifest_requires_a_single_menu_path_and_complete_unambiguous_records() {
        let home = Path::new(r"D:\qq");
        let link = Path::new(r"C:\Programs").join(LINK);
        let base = "9.9.18-34567";
        let mut xml = format!("{HEAD}        <Dir path=\"D:\\qq\"/>\n");
        for file in [
            MAIN,
            EXTRA,
            REMOVER,
            CONFIG,
            r"versions\9.9.18-34567\QQNT.dll",
        ] {
            xml.push_str(&format!("        <File path=\"D:\\qq\\{file}\"/>\n"));
        }
        xml.push_str(&format!(
            "        <File path=\"{}\"/>\n{TAIL}",
            link.display()
        ));
        let accepts = |s: &str| manifest(s, home, &link, base).is_some();
        assert!(accepts(&xml));
        assert!(accepts(&xml.replace('\n', "\r\n")));
        for bad in [
            xml.replace("QQ.lnk", "QQ2.lnk"),
            xml.replace("QQEX.exe", "QQ.exe"),
            xml.replace("QQNT.dll", "Other.dll"),
            xml.replace("QQEX.exe", r"..\qq\QQEX.exe"),
            xml.replace(
                "QQEX.exe",
                r#"QQEX.exe"/>
        <File path="D:\qq\Other.lnk"#,
            ),
            xml.replace(
                "QQEX.exe",
                r#"QQEX.exe"/>
        <File path="D:\qq\qq.exe"#,
            ),
            xml.replace(
                "QQEX.exe",
                r#"QQEX.exe"/>
        <!-- fake -->"#,
            ),
            xml.replace("QQ.lnk", "QQ&#46;lnk"),
            xml.replace(
                "QQEX.exe",
                r#"QQEX.exe"/>
        <File path="\\server\share\QQ.dll"#,
            ),
            xml.replace("腾讯软件", "其他软件"),
            xml.replace("Tencent", "Other"),
        ] {
            assert!(!accepts(&bad));
        }
    }

    #[test]
    fn updater_must_match_both_registration_scopes_and_have_no_pending_install() {
        let base = build("9.9.18.34567").unwrap();
        let current = build("9.9.28.44221").unwrap();
        let text = r#"{
  "baseVersion": "9.9.18-34567",
  "curVersion": "9.9.28-44221",
  "prevVersion": "9.9.27-43121",
  "onErrorVersions": [],
  "buildId": "34567",
  "unzipRetryCount": 0,
  "readyVersion": "",
  "readyInstaller": "",
  "retryTimes": 0,
  "notarized": false
}"#;
        assert!(versions(text, &base, &current));
        assert!(!versions(text, &current, &base));
        assert!(!versions(&text.replace("44221", "44222"), &base, &current));
        assert!(!versions(
            &text.replace("readyInstaller\": \"\"", "readyInstaller\": \"next\""),
            &base,
            &current
        ));
        assert!(!versions(
            &text.replace("buildId", "curVersion"),
            &base,
            &current
        ));
        assert!(build(r"9.9.28.42\Other").is_none());
        assert!(build("9.9...").is_none());
    }
}
