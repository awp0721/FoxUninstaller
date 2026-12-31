//! Product menu copies. Only an independently accepted desktop entry in
//! the same account scope can corroborate a menu link. A same-name link,
//! creation time or a lookup result alone must never authorize anything.
use super::*;
use crate::cleanup::files::product::Product;

const ARCHIVE: &str = r"空间归档\QzoneArchive.lnk";
const GAME: &str = r"腾讯游戏\WeGame\WeGame.lnk";
const REMOVE: &str = r"腾讯游戏\WeGame\WeGame卸载.lnk";

pub(super) fn pair(link: &Path, file: &Path) -> bool {
    product_key(link, file).is_some()
}

pub(super) fn product_key(link: &Path, file: &Path) -> Option<&'static str> {
    if link.ends_with(ARCHIVE) && file.ends_with(r"QzoneArchive\qzonearchive.exe") {
        Some("QzoneArchive")
    } else if link.ends_with(GAME) && file.ends_with(r"WeGame\wegame.exe")
        || link.ends_with(REMOVE) && file.ends_with(r"WeGame\uninstall_complete.exe")
    {
        Some("WeGame")
    } else {
        None
    }
}

pub(super) fn basis(
    app: &Entry,
    main: &Path,
    remover: &Path,
    obs: &Observation,
    info: &Product,
) -> Option<&'static str> {
    let home = remover.parent()?;
    let other = files::product::read(remover)?;
    if app.name != app.source.key
        || info.name != app.name
        || info.name != info.description
        || other.name != app.name
        || !same(&home.join(format!("{}.exe", app.name)), main)
        || !same(main, &command::icon_location(&app.icon)?.0)
        || !(same(main, &obs.direct) || same(remover, &obs.direct))
    {
        return None;
    }
    if obs.path.ends_with(ARCHIVE) {
        if !app.source.user
            || app.name != "QzoneArchive"
            || app.publisher != "Ehre"
            || !app
                .location
                .as_deref()
                .is_some_and(|p| same(p, home) || same(p, &home.join("")))
            || !same(remover, &home.join("uninstall.exe"))
            || info.company != app.publisher
            || other.description != app.name
            || info.version != app.version
            || other.version != app.version
            || app.version.split('.').count() != 3
            || !app
                .version
                .split('.')
                .all(|v| !v.is_empty() && v.bytes().all(|b| b.is_ascii_digit()))
        {
            return None;
        }
    } else if app.source.user
        || app.name != "WeGame"
        || app.publisher != "WeGame"
        || !same(remover, &home.join("uninstall_complete.exe"))
        || info.company != "Tencent"
        || info.original != "WeGame"
        || other.company != info.company
        || other.description != "WeGame卸载程序"
        || other.version != "1.0.5.0"
        || info.version.split('.').count() != 4
        || !info
            .version
            .split('.')
            .all(|v| !v.is_empty() && v.bytes().all(|b| b.is_ascii_digit()))
        || !app.version.is_empty() && info.version != app.version
    {
        return None;
    }
    Some(if obs.path.ends_with(REMOVE) {
        "这个无参数入口直指登记的产品卸载器，与同菜单主入口的创建时间相近。主入口与同范围桌面入口的内容摘要一致。还需确认原目录已消失。"
    } else {
        "菜单和独立核实的同范围桌面入口同名，整个快捷方式的内容摘要和目标一致。已核对主程序与卸载器的产品信息，仍需确认原目录已消失。"
    })
}

fn close(a: &Stamp, b: &Stamp) -> bool {
    let born = |s: &Stamp| u64::from_str_radix(s.identity.get(24..40)?, 16).ok();
    // Windows file times are in 100 ns units. This is only an extra veto
    // against an older copy, never positive evidence of common ownership.
    const WINDOW: u64 = 30 * 10_000_000;
    born(a)
        .zip(born(b))
        .is_some_and(|(x, y)| x > 0 && y > 0 && x.abs_diff(y) <= WINDOW)
        && a.revision.abs_diff(b.revision) <= WINDOW
}

pub(super) fn copies(a: &Stamp, b: &Stamp) -> bool {
    close(a, b)
        && a.identity.get(..8) == b.identity.get(..8)
        && a.identity.get(..24) != b.identity.get(..24)
        && a.identity.get(40..).is_some_and(|s| {
            s.len() == 71 && s.starts_with("sha256:") && Some(s) == b.identity.get(40..)
        })
}

pub(super) fn menu_location(roots: &Roots, link: &Path, user_only: bool) -> bool {
    let (suffix, user) = if link.ends_with(ARCHIVE) {
        (ARCHIVE, true)
    } else if link.ends_with(GAME) {
        (GAME, false)
    } else {
        (REMOVE, false)
    };
    (!user_only || user) && exact_root(roots, link, suffix, true, user)
}

fn exact_root(roots: &Roots, link: &Path, suffix: &str, menu: bool, user: bool) -> bool {
    roots.valid_shortcut(link, user)
        && roots
            .shortcuts
            .iter()
            .any(|r| r.user == user && r.menu == menu && same(link, &r.dir.join(suffix)))
        && !roots.shortcuts.iter().any(|r| {
            (r.user != user || r.menu != menu)
                && rules::below(&rules::reference_path(&r.dir), &rules::reference_path(link))
        })
}

pub(super) fn confirmed(
    p: &Proof,
    roots: &Roots,
    items: &[Candidate],
    primaries: &[Proof],
) -> bool {
    let user = p.entry.source.user;
    let (desktop, menu) = if user {
        ("QzoneArchive.lnk", ARCHIVE)
    } else {
        ("WeGame.lnk", GAME)
    };
    let primary = if p.seen.path.ends_with(REMOVE) {
        if user || !exact_root(roots, &p.seen.path, REMOVE, true, false) {
            return false;
        }
        let Some(main) = primaries.iter().find(|v| {
            v.entry == p.entry
                && v.main == p.main
                && v.remover == p.remover
                && v.home == p.home
                && v.seen.path.parent() == p.seen.path.parent()
                && close(&v.seen.stamp, &p.seen.stamp)
        }) else {
            return false;
        };
        main
    } else {
        p
    };
    let obs = &primary.seen;
    same(&obs.direct, &p.main)
        && exact_root(roots, &obs.path, menu, true, user)
        && files::shortcut(&obs.path).is_ok_and(|(s, t)| s == obs.stamp && t == obs.direct)
        && items.iter().any(|c| {
            c.entry == p.entry
                && matches!(&c.target,Target::Shortcut(path)
            if exact_root(roots,path,desktop,false,user) && copies(&obs.stamp,&c.stamp)
                && files::shortcut(path).is_ok_and(|(s,t)|s==c.stamp && t==obs.direct))
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn a_copy_needs_an_independent_id_on_the_same_disk_and_the_entire_digest() {
        let a = Stamp {
            identity: format!("{:08x}{:016x}{:016x}sha256:{}", 1, 2, 3, "a".repeat(64)),
            revision: 80,
        };
        let mut b = a.clone();
        assert!(!copies(&a, &b));
        b.identity.replace_range(8..24, "0000000000000004");
        assert!(copies(&a, &b));
        for (i, s) in [(0, "1"), (40, "x"), (110, "b"), (24, "a")] {
            let mut changed = b.clone();
            changed.identity.replace_range(i..i + 1, s);
            assert!(!copies(&a, &changed));
        }
        b.revision = 31 * 10_000_000;
        assert!(!copies(&a, &b));
        assert!(!pair(
            Path::new(r"D:\My Links\WeGame.lnk"),
            Path::new(r"D:\WeGame\wegame.exe")
        ));
    }
}
