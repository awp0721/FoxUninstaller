//! Documentation links only. The fixed filename below and the registered
//! install folder are the only inputs used to open a document's metadata.
use super::*;
use crate::cleanup::{deep::Reader, files::product::Product};

// Install folder, menu folder, shortcut, installed file. A .txt or .chm
// extension by itself never identifies a shipped manual.
const MANUALS: &[(&str, &str, &str, &str)] = &[
    ("7-Zip", "7-Zip", "7-Zip Help.lnk", "7-zip.chm"),
    (
        "7-Zip-Zstandard",
        "7-Zip-Zstandard",
        "7-Zip Help.lnk",
        "7-zip.chm",
    ),
    ("WinRAR", "WinRAR", "WinRAR 中文帮助.lnk", "WinRAR.chm"),
    ("WinRAR", "WinRAR", "控制台 RAR 中文手册.lnk", "Rar.txt"),
    (
        "WinRAR",
        "WinRAR",
        "最新版本里有哪些新功能.lnk",
        "WhatsNew.txt",
    ),
    ("HxD", "HxD Hex Editor", "Changelog.lnk", "changelog.txt"),
    ("HxD", "HxD Hex Editor", "License.lnk", "license.txt"),
    ("HxD", "HxD Hex Editor", "Readme.lnk", "readme.txt"),
    ("VLC", "VideoLAN", "Release Notes.lnk", "NEWS.txt"),
];

fn layout(link: &Path, target: &Path) -> Option<(&'static str, &'static str)> {
    let home = target.parent()?.file_name()?;
    let group = link.parent()?.file_name()?;
    let label = link.file_name()?;
    let file = target.file_name()?;
    MANUALS.iter().find_map(|&(dir, menu, name, document)| {
        (home.eq_ignore_ascii_case(dir)
            && group.eq_ignore_ascii_case(menu)
            && label.eq_ignore_ascii_case(name)
            && file.eq_ignore_ascii_case(document))
        .then_some((dir, document))
    })
}

pub(in crate::cleanup) fn pair(link: &Path, target: &Path) -> bool {
    layout(link, target).is_some()
}

pub(super) fn programs_missing(link: &Path, target: &Path, volume: u32) -> bool {
    let Some((dir, _)) = layout(link, target) else {
        return false;
    };
    let Some(home) = target.parent() else {
        return false;
    };
    let (main, remover) = match dir {
        "7-Zip" | "7-Zip-Zstandard" => ("7zFM.exe", "Uninstall.exe"),
        "WinRAR" => ("WinRAR.exe", "uninstall.exe"),
        "HxD" => ("HxD.exe", "unins000.exe"),
        "VLC" => ("vlc.exe", "uninstall.exe"),
        _ => return false,
    };
    [main, remover]
        .into_iter()
        .all(|name| files::missing_on_volume(&home.join(name), volume).is_ok())
}

fn product(dir: &str, app: &Entry, info: &Product) -> bool {
    let version = &app.version;
    let numeric = || {
        version.contains('.')
            && version
                .split('.')
                .all(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
    };
    if !rules::clean_text(version) || app.component || app.installer {
        return false;
    }
    match dir {
        "7-Zip" | "7-Zip-Zstandard" => {
            let (name, publisher) = if dir == "7-Zip" {
                ("7-Zip", "Igor Pavlov")
            } else {
                ("7-Zip ZS", "Igor Pavlov, Tino Reichardt")
            };
            app.source.key.eq_ignore_ascii_case(dir)
                && app.name == format!("{name} {version} (x64)")
                && app.publisher == publisher
                && info.company == publisher
                && info.name == name
                && info.description == format!("{name} File Manager")
                && info.original.eq_ignore_ascii_case("7zFM.exe")
                && info.version == *version
        }
        "WinRAR" => {
            app.source.key == "WinRAR archiver"
                && numeric()
                && version
                    .strip_suffix(".0")
                    .is_some_and(|v| app.name == format!("WinRAR {v} (64-位)"))
                && app.publisher == "win.rar GmbH"
                && info.company == "全球发行商 win.rar GmbH"
                && info.name == "WinRAR 压缩管理软件"
                && info.description == "WinRAR"
                && info.original.eq_ignore_ascii_case("WinRAR.exe")
                && info.version == *version
        }
        "HxD" => {
            app.source.key == "HxD_is1"
                && numeric()
                && app.name == format!("HxD Hex Editor {version}")
                && app.publisher == "Maël Hörz"
                && info.company == app.publisher
                && info.name == "HxD Hex Editor"
                && info.description == info.name
                && info.original.eq_ignore_ascii_case("HxD.exe")
                && info.version == format!("{version}.0.0")
        }
        "VLC" => {
            app.source.key == "VLC media player"
                && app.name == app.source.key
                && numeric()
                && app.publisher == "VideoLAN"
                && info.company == app.publisher
                && info.name == app.name
                && info.description == app.name
                && info.original.eq_ignore_ascii_case("vlc.exe")
                && info.version == format!("{},0", version.replace('.', ","))
        }
        _ => false,
    }
}

pub(super) fn prove(
    app: &Entry,
    obs: &Observation,
    main: &Path,
    remover: &Path,
    info: &Product,
) -> Option<&'static str> {
    let (dir, filename) = layout(&obs.path, &obs.direct)?;
    let home = remover.parent()?;
    let document = home.join(filename);
    if obs.owner != app.source
        || !same(&document, &obs.direct)
        || !same(main.parent()?, home)
        || !main.file_name()?.eq_ignore_ascii_case(&info.original)
        || !same(&command::icon_location(&app.icon)?.0, main)
        || app
            .location
            .as_deref()
            .is_some_and(|p| rules::reference_path(p) != rules::reference_path(home))
        || !product(dir, app, info)
    {
        return None;
    }
    let reason = if dir == "HxD" {
        let key = Reader::open(
            app.source.user,
            app.source.view,
            &format!(r"{}\{}", registry::ROOT, app.source.key),
        )
        .ok()?;
        let installed = key.strict_string("Inno Setup: App Path").ok()?;
        if !remover.file_name()?.eq_ignore_ascii_case("unins000.exe")
            || rules::reference_path(Path::new(&installed)) != rules::reference_path(home)
            || key.strict_string("Inno Setup: Icon Group").ok()? != info.name
        {
            return None;
        }
        "安装器登记的目录和菜单、主程序版本和发布者、同菜单主入口及说明文件均相符。"
    } else {
        if !remover.file_name()?.eq_ignore_ascii_case("uninstall.exe") {
            return None;
        }
        if dir == "VLC" {
            "产品菜单、主入口、主程序版本和发布者均相符，发行说明指向安装目录的 NEWS.txt。"
        } else {
            let other = files::product::read(remover)?;
            let description = match dir {
                "7-Zip" => "7-Zip Uninstaller",
                "7-Zip-Zstandard" => "7-Zip Uninstaller ZS",
                "WinRAR" => "卸载 WinRAR",
                _ => return None,
            };
            if other.name != info.name
                || other.company != info.company
                || other.version != info.version
                || other.description != description
                || !other.original.eq_ignore_ascii_case("Uninstall.exe")
            {
                return None;
            }
            "同菜单主入口、产品文档名、主程序与卸载器的产品名、版本和发布者均相符。"
        }
    };
    (files::product::pin_image(&document)?.id != "missing").then_some(reason)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::catalog::fixture;

    #[test]
    fn shipped_manuals_require_the_exact_menu_and_document_pair() {
        for &(dir, menu, name, file) in MANUALS {
            let link = Path::new(r"E:\Menu").join(menu).join(name);
            let target = Path::new(r"E:\Apps").join(dir).join(file);
            assert!(pair(&link, &target));
            assert!(!pair(&link.with_file_name("My notes.lnk"), &target));
            assert!(!pair(&link, &target.with_extension("url")));
            assert!(!pair(&link, &target.with_extension("html")));
            assert!(!pair(&Path::new(r"E:\Menu\Other").join(name), &target));
            assert!(!pair(&link, &Path::new(r"E:\Other").join(file)));
        }
        assert!(!pair(
            Path::new(r"E:\WinRAR\控制台 RAR 中文手册.lnk"),
            Path::new(r"E:\WinRAR\WhatsNew.txt")
        ));
        assert!(!pair(
            Path::new(r"E:\7-Zip\7-Zip Help.lnk"),
            Path::new(r"E:\7-Zip-Zstandard\7-zip.chm")
        ));
    }

    #[test]
    fn manuals_cannot_cross_products_releases_or_publishers() {
        for (dir, key, name, version, publisher, title, description, original, company, release) in [
            (
                "7-Zip",
                "7-Zip",
                "7-Zip 24.08 (x64)",
                "24.08",
                "Igor Pavlov",
                "7-Zip",
                "7-Zip File Manager",
                "7zFM.exe",
                "Igor Pavlov",
                "24.08",
            ),
            (
                "7-Zip-Zstandard",
                "7-Zip-Zstandard",
                "7-Zip ZS 22.01 ZS v1.5.5 R3 (x64)",
                "22.01 ZS v1.5.5 R3",
                "Igor Pavlov, Tino Reichardt",
                "7-Zip ZS",
                "7-Zip ZS File Manager",
                "7zFM.exe",
                "Igor Pavlov, Tino Reichardt",
                "22.01 ZS v1.5.5 R3",
            ),
            (
                "WinRAR",
                "WinRAR archiver",
                "WinRAR 7.13 (64-位)",
                "7.13.0",
                "win.rar GmbH",
                "WinRAR 压缩管理软件",
                "WinRAR",
                "WinRAR.exe",
                "全球发行商 win.rar GmbH",
                "7.13.0",
            ),
            (
                "HxD",
                "HxD_is1",
                "HxD Hex Editor 2.5",
                "2.5",
                "Maël Hörz",
                "HxD Hex Editor",
                "HxD Hex Editor",
                "HxD.exe",
                "Maël Hörz",
                "2.5.0.0",
            ),
            (
                "VLC",
                "VLC media player",
                "VLC media player",
                "3.0.21",
                "VideoLAN",
                "VLC media player",
                "VLC media player",
                "vlc.exe",
                "VideoLAN",
                "3,0,21,0",
            ),
        ] {
            let mut app = fixture(name, publisher, version, None, false);
            app.source.key = key.into();
            let mut info = Product {
                name: title.into(),
                description: description.into(),
                original: original.into(),
                company: company.into(),
                version: release.into(),
            };
            assert!(product(dir, &app, &info));
            info.version.push('1');
            assert!(!product(dir, &app, &info));
            info.version = release.into();
            app.publisher.push('2');
            assert!(!product(dir, &app, &info));
        }
    }
}
