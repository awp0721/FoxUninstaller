//! Corroborate a path derived from the original registration. Never open
//! an arbitrary executable supplied by a shortcut to learn its identity.
use super::*;
use crate::cleanup::{
    deep::{Reader, locations},
    files::product::Product,
};
use std::path::PathBuf;

fn publisher(name: &str, actual: &str) -> bool {
    !actual.is_empty()
        && ["", " LLC", " Corp.", ", Inc."].iter().any(|suffix| {
            name.strip_suffix(suffix)
                .is_some_and(|n| n.eq_ignore_ascii_case(actual))
        })
}

fn menu(roots: &Roots, app: &Entry, path: &Path, group: &str, top: bool) -> bool {
    roots.shortcuts.iter().any(|r| {
        (!app.source.user || r.user)
            && path.parent().is_some_and(|parent| {
                top && same(parent, &r.dir) || r.menu && same(parent, &r.dir.join(group))
            })
    })
}

fn install(app: &Entry, dir: &Path) -> bool {
    app.location
        .as_deref()
        .is_some_and(|p| rules::reference_path(p) == rules::reference_path(dir))
}

fn metadata(app: &Entry, name: &str, main: &Path, info: &Product) -> bool {
    !info.name.is_empty()
        && (app.name == info.name || app.name.starts_with(&format!("{} ", info.name)))
        && info.description.eq_ignore_ascii_case(name)
        && !app.version.is_empty()
        && app.version == info.version
        && info.company.eq_ignore_ascii_case(&app.publisher)
        && main
            .file_name()
            .is_some_and(|file| file.eq_ignore_ascii_case(&info.original))
}

fn version_series(version: &str, build: &str) -> bool {
    let Some((year, release)) = version.strip_prefix("20").and_then(|v| v.split_once('.')) else {
        return false;
    };
    year.len() == 2
        && release.len() == 1
        && year
            .bytes()
            .chain(release.bytes())
            .all(|b| b.is_ascii_digit())
        && build
            .strip_prefix(&format!("{year}{release}."))
            .is_some_and(|rest| rest.as_bytes().first().is_some_and(u8::is_ascii_digit))
}

fn program(app: &Entry, home: &Path, icon: &Path, remove: &Path) -> Option<PathBuf> {
    let base = home.file_name()?.to_str()?;
    // Inno can use the uninstaller as DisplayIcon. In that case require
    // the installer's two independent path and menu records as well.
    if same(icon, remove)
        && app.source.key.ends_with("_is1")
        && install(app, home)
        && app.source.key.starts_with(&format!("{} - ", app.name))
        && stem(remove)?.eq_ignore_ascii_case("unins000")
    {
        let r = Reader::open(
            app.source.user,
            app.source.view,
            &format!(r"{}\{}", registry::ROOT, app.source.key),
        )
        .ok()?;
        let folder = r.strict_string("Inno Setup: App Path").ok()?;
        let group = r.strict_string("Inno Setup: Icon Group").ok()?;
        return (same(Path::new(&folder), home)
            && group.eq_ignore_ascii_case(&format!("{base} Pro"))
            && rules::aliases(app).contains(&group))
        .then(|| home.join(format!("{base}.exe")));
    }
    if same(icon, remove) {
        return None;
    }
    if same(icon.parent()?, home) {
        return Some(icon.to_owned());
    }
    // A 64-bit sibling of the registered executable in the product's bin.
    if same(icon.parent()?, &home.join("bin"))
        && stem(remove)?.eq_ignore_ascii_case("uninstall")
        && app.source.key == app.name
        && rules::compact(&app.name) == rules::compact(base)
        && app
            .name
            .split_whitespace()
            .next_back()?
            .eq_ignore_ascii_case(stem(icon)?)
    {
        return Some(icon.with_file_name(format!("{}64.exe", stem(icon)?)));
    }
    None
}

pub(super) fn git_notes(link: &Path, target: &Path) -> bool {
    link.ends_with(r"Git\Git Release Notes.lnk") && target.ends_with(r"Git\ReleaseNotes.html")
}

pub(super) fn filezilla_pair(link: &Path, target: &Path) -> bool {
    link.ends_with(r"FileZilla FTP Client\Uninstall.lnk")
        && target.ends_with(r"FileZilla FTP Client\uninstall.exe")
}

fn filezilla(app: &Entry, main: &Product, removal: &Product) -> bool {
    let version = &app.version;
    !app.source.user
        && app.source.key == "FileZilla Client"
        && app.name == format!("FileZilla {version}")
        && app.publisher == "Tim Kosse"
        && version.split('.').count() == 3
        && version
            .split('.')
            .all(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
        && main.name == "FileZilla"
        && removal.name == main.name
        && main.description == "FileZilla FTP Client"
        && removal.description == main.description
        && main.company == "FileZilla Project"
        && removal.company == app.publisher
        && main.original.eq_ignore_ascii_case("filezilla.exe")
        && removal.original == format!("FileZilla_{version}_win32-setup.exe")
        && main.version == format!("{}, 0", version.replace('.', ", "))
        && removal.version == *version
}

// The registered Git icon is shared by several launchers. Rebuild the
// original program layout even for the link to the local release notes.
fn git_program(
    app: &Entry,
    home: &Path,
    remover: &Path,
    roots: &Roots,
    obs: &Observation,
) -> Option<PathBuf> {
    let shell = lookup::shortcut::git_pair(&obs.path, &obs.direct);
    if app.name != "Git"
        || app.source.key != "Git_is1"
        || app.publisher != "The Git Development Community"
        || !install(app, home)
        || !home.file_name()?.eq_ignore_ascii_case("Git")
        || !remover.file_name()?.eq_ignore_ascii_case("unins000.exe")
        || !menu(roots, app, &obs.path, "Git", false)
        || !(stem(&obs.path)? == "Git GUI" && same(&obs.direct, &home.join(r"cmd\git-gui.exe"))
            || shell && same(obs.direct.parent()?, home)
            || git_notes(&obs.path, &obs.direct)
                && same(&obs.direct, &home.join("ReleaseNotes.html")))
        || !command::icon_location(&app.icon)?
            .0
            .file_name()?
            .eq_ignore_ascii_case("git-for-windows.ico")
        || app.version.split('.').count() != 3
        || !app
            .version
            .split('.')
            .all(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
    {
        return None;
    }
    let record = Reader::open(
        app.source.user,
        app.source.view,
        &format!(r"{}\{}", registry::ROOT, app.source.key),
    )
    .ok()?;
    if !same(
        Path::new(&record.strict_string("Inno Setup: App Path").ok()?),
        home,
    ) || record.strict_string("Inno Setup: Icon Group").ok()? != "Git"
    {
        return None;
    }
    let main = home.join(r"bin\git.exe");
    if shell
        && (!same(
            &command::icon_location(&app.icon)?.0,
            &home.join(r"mingw64\share\git\git-for-windows.ico"),
        ) || !files::git_installed(&obs.path, &obs.direct, &obs.stamp))
    {
        return None;
    }
    let version = files::product::read(&main)?.version;
    let build = version.strip_prefix(&format!("{}.windows.", app.version))?;
    if build.is_empty() || !build.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    for path in [
        main.clone(),
        home.join(r"cmd\git-gui.exe"),
        home.join("git-bash.exe"),
    ]
    .into_iter()
    .chain(shell.then(|| home.join("git-cmd.exe")))
    {
        let image = files::product::read(&path)?;
        if image.name != "Git"
            || image.description != "Git for Windows"
            || image.company != app.publisher
            || image.original != "git.exe"
            || image.version != version
        {
            return None;
        }
    }
    Some(main)
}

pub(super) fn prove(probe: &Probe, app: &Entry, roots: &Roots, obs: &Observation) -> Option<Proof> {
    if jgjs::pair(&obs.path, &obs.direct) {
        return jgjs::prove(probe, app, roots, obs);
    }
    if app.installer {
        let home = msi::prove(app, roots, obs)?;
        let proof = Proof {
            seen: obs.clone(),
            entry: app.clone(),
            main: home.join(r"bin\cmake.exe"),
            remover: None,
            alternate: Some(home.join(r"bin\cmake-gui.exe")),
            home: files::inspect(&home).ok()?,
            root_volume: None,
            basis: "已核对 MSI 产品和安装包、菜单及三个文件组件的唯一登记、程序和本地文档摘要。还需确认整套组件登记和原目录已消失。",
        };
        return (proof.clear(probe.guard)
            && proof.unshared(&probe.system_programs)
            && registry::unchanged(app))
        .then_some(proof);
    }
    let plan = command::plan(app).ok()?;
    let remover = verified::launch_path(plan.file.to_str()?)?;
    let home = remover.parent()?;
    let base = home.file_name()?.to_str()?;
    let icon = command::icon_location(&app.icon)?.0;
    let gui = icon.extension()?.eq_ignore_ascii_case("ico");
    let label = stem(&obs.path)?;
    let duplicate = duplicates::pair(&obs.path, &obs.direct);
    if !plan.args.is_empty()
        || !rules::clean_text(&app.publisher)
        || !duplicate && !verified::standard_remover(&stem(&remover)?.to_ascii_lowercase())
        || !shared::specific_folder(&rules::reference_path(home), locations::usable)
        || !files::fixed(home.ancestors().last()?)
        || probe.guard.conflict(app, &rules::reference_path(home))
        || !probe.launch_allowed(&remover)
        || app.location.is_some() && !install(app, home)
    {
        return None;
    }
    let main = if gui {
        git_program(app, home, &remover, roots, obs)?
    } else {
        let icon = verified::launch_path(icon.to_str()?)?;
        program(app, home, &icon, &remover)?
    };
    let manual = manual::pair(&obs.path, &obs.direct);
    let removal = same(&remover, &obs.direct);
    if !locations::usable(stem(&main)?)
        || !probe.launch_allowed(&main)
        || !removal && !manual && !gui && !same(&main, &obs.direct)
    {
        return None;
    }
    let home_stamp = files::inspect(home).ok()?;
    let volume = home_stamp.identity.get(..8)?;
    let image = files::product::pin_image(&remover)?;
    if image.id == "missing" {
        return None;
    }
    let (info, stamp) = files::product::identified(&main)?;
    let ftp = filezilla_pair(&obs.path, &obs.direct);
    if !stamp.identity.starts_with(volume)
        || (!manual && !ftp && !duplicate && !publisher(&app.publisher, &info.company))
    {
        return None;
    }
    let basis = if duplicate {
        duplicates::basis(app, &main, &remover, obs, &info)?
    } else if ftp {
        if !removal
            || !same(&icon, &main)
            || !same(&main, &home.join("FileZilla.exe"))
            || !install(app, home)
            || !filezilla(app, &info, &files::product::read(&remover)?)
        {
            return None;
        }
        "此卸载入口直指登记的卸载器。已核对同菜单主入口、独立应用路径、安装目录、两个文件的产品信息及版本。还需确认整个安装目录已消失。"
    } else if manual {
        if !install(app, home)
            || !menu(
                roots,
                app,
                &obs.path,
                obs.path.parent()?.file_name()?.to_str()?,
                false,
            )
        {
            return None;
        }
        super::manual::prove(app, obs, &main, &remover, &info)?
    } else if gui && lookup::shortcut::git_pair(&obs.path, &obs.direct) {
        "Git 终端入口使用固定的进入主目录参数。已核实目标文件标识、同菜单图形入口、安装器记录及四个程序的构建版本。还需确认整个原安装目录已消失。"
    } else if gui && git_notes(&obs.path, &obs.direct) {
        if files::product::pin_image(&home.join("ReleaseNotes.html"))?.id == "missing" {
            return None;
        }
        "发行说明直指安装目录内的本地文件。同菜单图形入口、安装路径、三个程序的产品名、发布者和完整构建版本均相符。还需确认原目录已消失。"
    } else if gui {
        "安装器登记的路径和菜单、图形入口与两份程序的产品名、发布者及完整构建版本均相符。还需确认原安装目录已消失。"
    } else if removal
        && same(&icon, &remover)
        && !same(&main, &remover)
        && menu(roots, app, &obs.path, &format!("{base} Pro"), false)
        && label == format!("卸载 {base} Pro")
        && info.name.eq_ignore_ascii_case(base)
    {
        "卸载入口直指登记的卸载器，安装器记录的产品目录、菜单、同菜单主入口和主程序发布者均相符。"
    } else if !removal
        && same(&main, &icon)
        && install(app, home)
        && app.source.key.eq_ignore_ascii_case(base)
        && menu(roots, app, &obs.path, base, false)
        && metadata(app, label, &main, &info)
    {
        "独立产品菜单、安装目录、文件说明、原始文件名、发布者和版本均相符。"
    } else if !removal
        && !same(&icon, &main)
        && same(&icon, &remover)
        && menu(roots, app, &obs.path, &format!("{base} Pro"), true)
        && label.eq_ignore_ascii_case(&format!("{base} Pro"))
        && info.name.eq_ignore_ascii_case(base)
    {
        "安装器的目录和菜单记录、程序文件名、产品名与发布者相符。"
    } else if !removal
        && !same(&icon, &main)
        && !same(&icon, &remover)
        && menu(roots, app, &obs.path, &app.name, false)
        && label == app.name
        && info.name == app.name
        && info.description == app.name
        && main.file_name()?.eq_ignore_ascii_case(&info.original)
        && version_series(&app.version, &info.version)
    {
        "产品菜单、安装子目录、64 位程序文件名、产品名、原始文件名及版本系列相符。"
    } else if same(&icon, &main)
        && menu(roots, app, &obs.path, base, !removal)
        && app.name.eq_ignore_ascii_case(&format!("{base}-64 bit"))
        && app.source.key.eq_ignore_ascii_case(&format!("{base}64"))
        && stem(&main)?.eq_ignore_ascii_case(&format!("{base}Mini64"))
        && info.name.eq_ignore_ascii_case(base)
        && info.description.eq_ignore_ascii_case(base)
        && info.original.eq_ignore_ascii_case(base)
        && if removal {
            label.eq_ignore_ascii_case(&format!("Uninstall {}", app.name))
        } else {
            label.eq_ignore_ascii_case(&app.name.replace('-', " "))
        }
    {
        let other = files::product::read(&remover)?;
        if info.company != other.company
            || info.name != other.name
            || !other
                .description
                .eq_ignore_ascii_case(&format!("{base} Setup File"))
        {
            return None;
        }
        "独立目录、64 位产品登记、菜单名称、主程序和卸载器的产品名及公司信息相符。"
    } else {
        return None;
    };
    if files::inspect(home).ok()? != home_stamp || !registry::unchanged(app) {
        return None;
    }
    let alternate = if gui {
        Some(home.join("git-bash.exe"))
    } else {
        (!same(&icon, &main) && !same(&icon, &remover)).then_some(icon)
    };
    let root_volume = if home.components().count() == 3 {
        let (_, id) = files::product_volume(home).ok()?;
        if !id.starts_with(volume) {
            return None;
        }
        Some(id)
    } else {
        None
    };
    let proof = Proof {
        seen: obs.clone(),
        entry: app.clone(),
        main,
        remover: Some(remover),
        alternate,
        home: home_stamp,
        root_volume,
        basis,
    };
    (proof.clear(probe.guard) && proof.unshared(&probe.system_programs)).then_some(proof)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::catalog::fixture;

    #[test]
    fn an_ftp_uninstaller_requires_the_same_build_and_both_identities() {
        let mut app = fixture("FileZilla 3.62.2", "Tim Kosse", "3.62.2", None, false);
        app.source.key = "FileZilla Client".into();
        let mut main = Product {
            name: "FileZilla".into(),
            company: "FileZilla Project".into(),
            version: "3, 62, 2, 0".into(),
            description: "FileZilla FTP Client".into(),
            original: "filezilla.exe".into(),
        };
        let mut removal = Product {
            name: main.name.clone(),
            company: app.publisher.clone(),
            version: app.version.clone(),
            description: main.description.clone(),
            original: "FileZilla_3.62.2_win32-setup.exe".into(),
        };
        assert!(filezilla(&app, &main, &removal));
        removal.version = "3.62.1".into();
        assert!(!filezilla(&app, &main, &removal));
        removal.version = app.version.clone();
        main.company = app.publisher.clone();
        assert!(!filezilla(&app, &main, &removal));
        main.company = "FileZilla Project".into();
        removal.original = "uninstall.exe".into();
        assert!(!filezilla(&app, &main, &removal));
    }

    #[test]
    fn file_information_must_agree_beyond_a_similar_program_name() {
        let app = fixture("Harbor Studio 3.1", "Harbor LLC", "3.1", None, true);
        let path = Path::new(r"E:\HarborStudio\Harbor.exe");
        let mut product = Product {
            name: "Harbor Studio".into(),
            company: app.publisher.clone(),
            version: app.version.clone(),
            description: "Harbor Studio Editor".into(),
            original: "Harbor.exe".into(),
        };
        let label = "Harbor Studio Editor";
        assert!(metadata(&app, label, path, &product));
        assert!(!metadata(&app, "Harbor Studio", path, &product));
        assert!(!metadata(
            &app,
            label,
            &path.with_file_name("HarborOld.exe"),
            &product
        ));
        product.company = "Harbor Guest".into();
        assert!(!metadata(&app, label, path, &product));
        product.company = app.publisher.clone();
        product.version = "3.10".into();
        assert!(!metadata(&app, label, path, &product));
        assert!(version_series("2026.1", "261.234.0"));
        for v in ["2026.2", "2026.1.", "20.261", "20", "20261", "2026.10"] {
            assert!(!version_series(v, "261.234.0"));
        }
        assert!(!version_series("2026.1", "261."));
        assert!(!version_series("2026.1", "2610.234"));
    }
}
