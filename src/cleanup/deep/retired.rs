//! A dead shortcut needs a proof from when the original program was still
//! installed. Neither the registry entry alone nor an address in a report is
//! such a proof. Only passive parsing is allowed. Any permitted argument
//! requires a byte-level check against a fixed, product-specific literal.
mod bcut;
mod duplicates;
pub(in crate::cleanup) mod headset;
pub(in crate::cleanup) mod inno;
mod jgjs;
mod manual;
pub(in crate::cleanup) mod menu;
mod msi;
mod product;
mod qq;
#[cfg(test)]
mod tests;
mod tracked;
mod vlc;
mod vs;

use super::{
    Candidate, Contents, Entry, Finding, Guard, Kind, Probe, Roots, Target, rules, verified,
};
use crate::{
    catalog::Source,
    cleanup::{Scan, Stamp, files, lookup, shared},
    command, registry,
};
use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
};

#[derive(Clone, Debug, Eq, PartialEq)]
pub(in crate::cleanup) struct Link {
    pub path: PathBuf,
    pub program: PathBuf,
    pub volume: u32,
}

fn local_date(created: u64) -> Option<String> {
    use windows_sys::Win32::{
        Foundation::{FILETIME, SYSTEMTIME},
        System::Time::{FileTimeToSystemTime, SystemTimeToTzSpecificLocalTime},
    };
    let ft = FILETIME {
        dwLowDateTime: created as u32,
        dwHighDateTime: (created >> 32) as u32,
    };
    let mut utc = SYSTEMTIME::default();
    let mut local = SYSTEMTIME::default();
    if unsafe { FileTimeToSystemTime(&ft, &mut utc) } == 0
        || unsafe { SystemTimeToTzSpecificLocalTime(std::ptr::null(), &utc, &mut local) } == 0
    {
        return None;
    }
    Some(format!(
        "{:04}{:02}{:02}",
        local.wYear, local.wMonth, local.wDay
    ))
}

// A product-specific pair always takes the same route, including when the
// original product is absent and only the authenticated receipt is available.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum ProductLink {
    Headset,
    Qq,
    Vlc,
    VisualStudio,
    Inno(inno::Package),
}

impl ProductLink {
    fn identify(link: &Path, target: &Path) -> Option<Self> {
        if headset::pair(link, target) {
            Some(Self::Headset)
        } else if qq::pair(link, target) {
            Some(Self::Qq)
        } else if vlc::pair(link, target) {
            Some(Self::Vlc)
        } else if vs::pair(link, target) {
            Some(Self::VisualStudio)
        } else {
            inno::pair(link, target).map(Self::Inno)
        }
    }
    fn scope(self, roots: &Roots, link: &Path, target: &Path) -> bool {
        match self {
            Self::Headset => headset::scope(roots, link, target),
            Self::Qq => qq::scope(roots, link, target),
            Self::Vlc => vlc::scope(roots, link, target),
            Self::VisualStudio => vs::scope(roots, link, target),
            Self::Inno(p) => p.scope(roots, link, target),
        }
    }
    fn prove(self, probe: &Probe, app: &Entry, roots: &Roots, obs: &Observation) -> Option<Proof> {
        let proof = match self {
            Self::Headset => headset::prove(probe, app, roots, obs),
            Self::Qq => qq::prove(probe, app, roots, obs),
            Self::Vlc => vlc::prove(probe, app, roots, obs),
            Self::VisualStudio => vs::prove(probe, app, roots, obs),
            Self::Inno(p) => p.prove(probe, app, roots, obs),
        }?;
        (proof.seen == *obs
            && proof.entry == *app
            && proof.folder() == Some(self.home(&obs.direct)?)
            && proof.clear(probe.guard)
            && proof.unshared(&probe.system_programs)
            && registry::unchanged(app))
        .then_some(proof)
    }
    fn same_product(self, app: &Entry) -> bool {
        match self {
            Self::Headset => headset::same_product(app),
            Self::Qq => qq::same_product(app),
            Self::Vlc => vlc::same_product(app),
            Self::VisualStudio => vs::same_product(app),
            Self::Inno(p) => p.same_product(app),
        }
    }
    fn home(self, target: &Path) -> Option<&Path> {
        match self {
            Self::Headset => headset::home(target),
            Self::Qq | Self::Vlc => target.parent(),
            Self::VisualStudio => vs::home(target),
            Self::Inno(p) => p.home(target),
        }
    }
    fn gone(self) -> bool {
        match self {
            Self::Headset => headset::gone(),
            Self::Qq => qq::gone(),
            Self::Vlc => vlc::gone(),
            Self::VisualStudio => vs::gone(),
            Self::Inno(p) => registration_missing(p.key()),
        }
    }
}

fn direct_allowed(path: &Path, target: &Path) -> bool {
    let Some(raw) = target.to_str() else {
        return false;
    };
    if verified::launch_path(raw).as_deref() == Some(target) {
        return true;
    }
    (manual::pair(path, target) || product::git_notes(path, target) || msi::pair(path, target))
        && !raw.contains(['%', '$', '/'])
        && command::local_drive(target)
        && lookup::path_from(raw).as_deref() == Some(target)
        && target.parent().is_some_and(|home| {
            shared::specific_folder(&rules::reference_path(home), super::locations::usable)
        })
}

// A desktop copy does not inherit the instance ownership of the VS
// installer’s common Programs shortcut, even if its current target is equal.
pub(super) fn instance_limit(
    roots: &Roots,
    app: &Entry,
    path: &Path,
    target: &Path,
) -> Option<&'static str> {
    if !vs::same_product(app) || !vs::pair(path, target) {
        return None;
    }
    Some(if vs::scope(roots, path, target) {
        "尚未核实唯一安装实例、程序包、组件登记及菜单入口之间的对应关系，继续保留。"
    } else {
        "此位置不属于安装实例的公共菜单。桌面副本与原入口分别核查，不共用归属证据。"
    })
}

pub(super) fn bcut_limit(
    roots: &Roots,
    app: &Entry,
    path: &Path,
    target: &Path,
) -> Option<&'static str> {
    if !bcut::same_product(app) || !bcut::pair(path, target) {
        return None;
    }
    Some(if bcut::scope(roots, path, target) {
        "尚未核实必剪公共菜单入口与本次安装的登记、程序签名及文件标识，继续保留。"
    } else {
        "必剪仅核验公共菜单中的原始入口。其他位置的同名入口可能指向旧版，仅凭目标路径一致不能确认归属。"
    })
}

fn link_location(roots: &Roots, path: &Path, target: &Path, user: bool) -> bool {
    if let Some(product) = ProductLink::identify(path, target) {
        return !user && product.scope(roots, path, target);
    }
    if bcut::pair(path, target) {
        return !user && bcut::scope(roots, path, target);
    }
    if jgjs::pair(path, target) {
        return jgjs::scope(roots, path, target);
    }
    if duplicates::pair(path, target) {
        return duplicates::menu_location(roots, path, user);
    }
    if msi::pair(path, target)
        || product::filezilla_pair(path, target)
        || product::git_notes(path, target)
        || lookup::shortcut::git_pair(path, target)
    {
        return !user
            && roots.shortcut_location(path, false)
            && roots.shortcuts.iter().any(|r| {
                !r.user && r.menu && path.parent().and_then(Path::parent) == Some(&r.dir)
            })
            && !roots.shortcuts.iter().any(|r| {
                (r.user || !r.menu)
                    && rules::below(&rules::reference_path(&r.dir), &rules::reference_path(path))
            });
    }
    roots.valid_shortcut(path, user)
}

// A newly created uninstall key may not have a display name yet.
fn registration_missing(key: &str) -> bool {
    let path = format!(r"{}\{key}", registry::ROOT);
    super::inventory::COMMON.into_iter().all(|(user, view)| {
        super::Reader::open(user, view, &path)
            .is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound)
    })
}

impl Link {
    // These rules require a common desktop or Programs root in link_location.
    pub(in crate::cleanup) fn public_shortcut(&self) -> bool {
        ProductLink::identify(&self.path, &self.program).is_some()
            || bcut::pair(&self.path, &self.program)
            || lookup::shortcut::git_pair(&self.path, &self.program)
            || product::git_notes(&self.path, &self.program)
            || product::filezilla_pair(&self.path, &self.program)
            || msi::pair(&self.path, &self.program)
    }

    pub(in crate::cleanup) fn uses_shared_installer(&self) -> bool {
        vs::pair(&self.path, &self.program)
    }

    pub(in crate::cleanup) fn allowed(&self) -> bool {
        direct_allowed(&self.path, &self.program)
    }

    pub(in crate::cleanup) fn restore_allowed(&self, guard: &Guard) -> bool {
        if let Some(product) = ProductLink::identify(&self.path, &self.program) {
            return product.gone()
                && !guard.entries.iter().any(|app| product.same_product(app))
                && (!matches!(product, ProductLink::Inno(_))
                    || self
                        .path
                        .parent()
                        .is_some_and(|menu| !guard.claimed(&rules::reference_path(menu))))
                && product.home(&self.program).is_some_and(|home| {
                    !guard.claimed(&rules::reference_path(home))
                        && files::missing_on_volume(home, self.volume).is_ok()
                });
        }
        if let Some(home) = msi::home(&self.path, &self.program) {
            return files::missing_on_volume(&home, self.volume).is_ok() && msi::gone(&home);
        }
        if bcut::pair(&self.path, &self.program) {
            return registration_missing(bcut::KEY)
                && !guard.entries.iter().any(|app| bcut::same_product(app))
                && self.program.parent().is_some_and(|home| {
                    !guard.claimed(&rules::reference_path(home))
                        && files::missing_on_volume(home, self.volume).is_ok()
                });
        }
        if jgjs::pair(&self.path, &self.program) {
            return jgjs::registration_clear(guard)
                && jgjs::registration_missing()
                && self.program.parent().is_some_and(|home| {
                    !guard.claimed(&rules::reference_path(home))
                        && files::missing_on_volume(home, self.volume).is_ok()
                });
        }
        // A reinstall can reuse the menu while moving the binaries elsewhere.
        // The old directory being empty or missing cannot rule that out.
        let original = if product::git_notes(&self.path, &self.program)
            || lookup::shortcut::git_pair(&self.path, &self.program)
        {
            if !registration_missing("Git_is1") {
                return false;
            }
            Some(("Git_is1", "Git"))
        } else if product::filezilla_pair(&self.path, &self.program) {
            Some(("FileZilla Client", "FileZilla"))
        } else {
            duplicates::product_key(&self.path, &self.program).map(|k| (k, k))
        };
        if let Some((key, name)) = original {
            return self.program.parent().is_some_and(|home| {
                !guard.entries.iter().any(|other| {
                    other.source.key.eq_ignore_ascii_case(key)
                        || rules::aliases(other)
                            .iter()
                            .any(|label| label.eq_ignore_ascii_case(name))
                }) && !guard.claimed(&rules::reference_path(home))
                    && self
                        .path
                        .parent()
                        .is_some_and(|menu| !guard.claimed(&rules::reference_path(menu)))
                    && files::missing_on_volume(home, self.volume).is_ok()
            });
        }
        if tracked::pair(&self.path, &self.program) {
            return self.program.parent().is_some_and(|home| {
                !guard.claimed(&rules::reference_path(home))
                    && files::missing_on_volume(home, self.volume).is_ok()
            });
        }
        if !manual::pair(&self.path, &self.program) {
            return true;
        }
        let Some(home) = self.program.parent() else {
            return false;
        };
        !guard.claimed(&rules::reference_path(home))
            && manual::programs_missing(&self.path, &self.program, self.volume)
    }
    pub(in crate::cleanup) fn valid(&self, roots: &Roots) -> bool {
        link_location(roots, &self.path, &self.program, false) && self.allowed()
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct Observation {
    owner: Source,
    path: PathBuf,
    direct: PathBuf,
    stamp: Stamp,
}

#[derive(Clone, Debug)]
struct Proof {
    seen: Observation,
    entry: Entry,
    main: PathBuf,
    // An MSI has no private remover. Its product and component registrations
    // must disappear together. The shared installer is never a file target.
    remover: Option<PathBuf>,
    alternate: Option<PathBuf>,
    home: Stamp,
    root_volume: Option<String>,
    basis: &'static str,
}

#[derive(Clone, Debug, Default)]
pub(in crate::cleanup) struct Proofs {
    links: HashMap<String, Proof>,
    menus: HashMap<String, menu::Original>,
}

#[derive(Debug, Default)]
pub(in crate::cleanup) struct Checks {
    pub(in crate::cleanup) proofs: Proofs,
    seen: HashMap<String, Observation>,
    pub(super) menu_paths: HashMap<String, (Source, PathBuf)>,
    pub(super) system_programs: HashSet<String>,
}

fn same(a: &Path, b: &Path) -> bool {
    a.as_os_str().eq_ignore_ascii_case(b.as_os_str())
}

fn stem(path: &Path) -> Option<&str> {
    path.file_stem()?.to_str()
}

impl Probe<'_, '_> {
    pub(super) fn observe_link(
        &mut self,
        app: &Entry,
        roots: &Roots,
        items: &[Candidate],
        path: &Path,
        direct: &Path,
    ) -> Option<&'static str> {
        if self.report.truncated
            || self.system_unknown
            || self.service_inventory_incomplete
            || self.classes_incomplete
            || !(rules::supports_force(app)
                || app.installer && !app.component && msi::pair(path, direct))
            || !link_location(roots, path, direct, app.source.user)
            || !self.launch_allowed(direct)
            || !direct_allowed(path, direct)
            || !self.budget()
        {
            return None;
        }
        let id = path.to_str()?.to_lowercase();
        let (stamp, file) = files::retired_shortcut(path).ok()?;
        if !same(&file, direct)
            || !direct_allowed(path, &file)
            || self.guard.conflict(app, &id)
            || items.iter().any(|c| match &c.target {
                Target::Folder(p) | Target::VerifiedFolder(p, _) => {
                    rules::below(&rules::reference_path(p), &id)
                }
                _ => false,
            })
        {
            return None;
        }
        let observed = Observation {
            owner: app.source.clone(),
            path: path.into(),
            direct: file,
            stamp,
        };
        let mut limit = None;
        if registry::unchanged(app) {
            let proof = if let Some(product) = ProductLink::identify(path, &observed.direct) {
                product.prove(self, app, roots, &observed)
            } else if bcut::pair(path, &observed.direct) {
                bcut::prove(self, app, roots, &observed, &mut limit)
            } else {
                product::prove(self, app, roots, &observed)
            };
            if let Some(proof) = proof {
                self.report.links.proofs.links.insert(id.clone(), proof);
            } else if inno::pair(path, &observed.direct).is_some()
                && !files::inno_installed(path, &observed.direct, &observed.stamp)
            {
                limit = Some(
                    "原始链接记录的目录、目标文件或本机标识未能与当前对象完全对应，保留该入口。",
                );
            }
        }
        self.report.links.seen.insert(id, observed);
        limit
    }
}

fn describe(row: &mut Finding, limits: Vec<&'static str>) {
    if let Some(r) = &mut row.reference {
        row.reason = r.common.clone();
        for (i, &why) in limits.iter().enumerate() {
            if !why.is_empty() {
                row.reason.push('\n');
                if limits.len() > 1 {
                    row.reason.push_str(&format!("第 {} 处　", i + 1));
                }
                row.reason.push_str(why);
            }
        }
        r.limits = limits;
    }
}

impl Checks {
    // A proof is useful only if that very link was independently shown as
    // an unprotected clue. Do not touch the read-only grouping in preflight.
    pub(super) fn annotate(
        &mut self,
        findings: &mut [Finding],
        items: &[Candidate],
        roots: &Roots,
    ) {
        // Scan order varies. Bind documentation and Inno removal links to a
        // verified main shortcut only after finishing the entire menu scan.
        if self.proofs.links.is_empty() {
            return;
        }
        let available: HashMap<_, _> = findings
            .iter()
            .filter(|r| r.kind == Kind::Shortcut && !r.protected)
            .flat_map(|r| {
                std::iter::once(&r.address)
                    .chain(&r.additional)
                    .map(|addr| (addr.to_lowercase(), &r.source))
            })
            .collect();
        self.proofs.links.retain(|id, p| {
            available.get(id).copied() == Some(&p.entry.source) && p.unshared(&self.system_programs)
        });
        let primary = self
            .proofs
            .links
            .values()
            .filter(|p| {
                same(&p.seen.direct, &p.main)
                    || p.entry.source.key == "Git_is1" && p.seen.path.ends_with(r"Git\Git GUI.lnk")
            })
            .cloned()
            .collect::<Vec<_>>();
        self.proofs.links.retain(|_, p| {
            if duplicates::pair(&p.seen.path,&p.seen.direct) {
                return duplicates::confirmed(p,roots,items,&primary);
            }
            if product::git_notes(&p.seen.path,&p.seen.direct) || lookup::shortcut::git_pair(&p.seen.path,&p.seen.direct) {
                return primary.iter().any(|v| v.entry==p.entry && v.home==p.home && v.main==p.main &&
                    v.seen.path.parent()==p.seen.path.parent() && v.seen.path.ends_with(r"Git\Git GUI.lnk")
                    && files::shortcut(&v.seen.path).is_ok_and(|(s,t)|s==v.seen.stamp && t==v.seen.direct));
            }
            if !p.needs_main_link() {
                return true;
            }
            if inno::pair(&p.seen.path,&p.seen.direct).is_some() {
                return primary.iter().any(|v|v.entry==p.entry && v.home==p.home && v.main==p.main
                    && v.seen.path.parent()==p.seen.path.parent() && v.seen.path.ends_with(r"Embarcadero RAD Studio 10.4\Delphi 10.4.lnk")
                    && files::retired_shortcut(&v.seen.path).is_ok_and(|(s,t)|s==v.seen.stamp&&t==p.main));
            }
            if product::filezilla_pair(&p.seen.path,&p.seen.direct)
                && !items.iter().any(|c| c.entry==p.entry && matches!(&c.target,
                    Target::VerifiedKey(k) if rules::app_path(k) && !k.user
                        && k.path.rsplit('\\').next().is_some_and(|n|n.eq_ignore_ascii_case("FileZilla.exe")))) {
                return false;
            }
            let confirms = |path: &Path, expected: &Stamp| {
                path.parent() == p.seen.path.parent()
                    && !same(path, &p.seen.path)
                    && files::shortcut(path)
                        .is_ok_and(|(stamp, target)| stamp == *expected && same(&target, &p.main))
            };
            primary.iter().any(|v| {
                v.entry == p.entry
                    && v.home == p.home
                    && same(&v.main, &p.main)
                    && confirms(&v.seen.path, &v.seen.stamp)
            }) || items.iter().any(|c| {
                c.entry == p.entry
                    && matches!(&c.target,Target::Shortcut(path) if confirms(path,&c.stamp))
            })
        });
        // Only a previously accepted VLC document can anchor the skin
        // link. The document itself needs a second, parameter-free main link.
        let notes: Vec<_> = self
            .proofs
            .links
            .values()
            .filter(|p| {
                p.seen.path.ends_with(r"VideoLAN\Release Notes.lnk")
                    && manual::pair(&p.seen.path, &p.seen.direct)
            })
            .cloned()
            .collect();
        self.proofs.links.retain(|_, p| {
            !vlc::pair(&p.seen.path, &p.seen.direct)
                || notes.iter().any(|n| {
                    n.entry == p.entry
                        && n.main == p.main
                        && n.home == p.home
                        && n.remover == p.remover
                        && n.seen.path.parent() == p.seen.path.parent()
                        && files::shortcut(&n.seen.path).is_ok_and(|(stamp, file)| {
                            stamp == n.seen.stamp && file == n.seen.direct
                        })
                })
        });
        let mut listed = HashSet::new();
        for row in findings
            .iter_mut()
            .filter(|r| r.kind == Kind::Shortcut && !r.protected)
        {
            let Some(reference) = &row.reference else {
                continue;
            };
            let mut limits = reference.limits.clone();
            let mut count = 0;
            for (address, limit) in std::iter::once(&row.address)
                .chain(&row.additional)
                .zip(&mut limits)
            {
                let key = address.to_lowercase();
                if let Some(p) = self.proofs.links.get(&key)
                    && p.entry.source == row.source
                    && p.unshared(&self.system_programs)
                {
                    *limit = p.basis;
                    listed.insert(key);
                    count += 1;
                }
            }
            if count > 0 {
                describe(row, limits);
                row.reason.push_str(&format!("\n其中 {count} 处已核对产品文件。卸载后还需确认原登记、目标和程序已消失，入口未变且无共用，才可逐项隔离。"));
            }
        }
        self.proofs.links.retain(|id, _| listed.contains(id));
        self.capture_menus(findings, items, roots);
    }
}

impl Proof {
    fn needs_main_link(&self) -> bool {
        manual::pair(&self.seen.path, &self.seen.direct)
            || product::filezilla_pair(&self.seen.path, &self.seen.direct)
            || (self
                .remover
                .as_deref()
                .is_some_and(|r| same(&self.seen.direct, r))
                && self.entry.source.key.ends_with("_is1"))
    }
    fn folder(&self) -> Option<&Path> {
        match (&self.remover, self.entry.installer) {
            (Some(exe), false) => exe.parent(),
            (None, false) if vs::pair(&self.seen.path, &self.seen.direct) => {
                vs::home(&self.seen.direct)
            }
            (None, true) => {
                let home = self.main.parent()?.parent()?;
                (msi::home(&self.seen.path, &self.seen.direct).as_deref() == Some(home))
                    .then_some(home)
            }
            _ => None,
        }
    }
    fn volume(&self) -> Option<u32> {
        u32::from_str_radix(self.home.identity.get(..8)?, 16).ok()
    }
    fn candidate(&self) -> Option<Candidate> {
        Some(Candidate {
            entry: self.entry.clone(),
            target: Target::Retired(Box::new(Link {
                path: self.seen.path.clone(),
                program: self.seen.direct.clone(),
                volume: self.volume()?,
            })),
            stamp: self.seen.stamp.clone(),
        })
    }

    fn clear(&self, guard: &Guard) -> bool {
        let app = &self.entry;
        let product = ProductLink::identify(&self.seen.path, &self.seen.direct);
        let Some(home) = self.folder() else {
            return false;
        };
        let Some(dir) = home.file_name().and_then(|n| n.to_str()) else {
            return false;
        };
        let Some(label) = stem(&self.seen.path) else {
            return false;
        };
        !guard.conflict(app, &rules::reference_path(home))
            && !guard.conflict(app, &rules::reference_path(&self.seen.path))
            && (!matches!(product, Some(ProductLink::Inno(_)))
                || self
                    .seen
                    .path
                    .parent()
                    .is_some_and(|menu| !guard.conflict(app, &rules::reference_path(menu))))
            && ![dir, label, &app.name]
                .iter()
                .any(|n| guard.shared_name(app, n))
            && !guard.entries.iter().any(|other| {
                other.source != app.source
                    && (other.source.key.eq_ignore_ascii_case(&app.source.key)
                        || product.is_some_and(|rule| rule.same_product(other))
                        || jgjs::pair(&self.seen.path, &self.seen.direct)
                            && jgjs::same_product(other)
                        || bcut::pair(&self.seen.path, &self.seen.direct)
                            && bcut::same_product(other))
            })
            && verified::single_source(app)
    }

    fn needs_vacant_home(&self) -> bool {
        self.entry.installer
            || tracked::pair(&self.seen.path, &self.seen.direct)
            || ProductLink::identify(&self.seen.path, &self.seen.direct).is_some()
            || bcut::pair(&self.seen.path, &self.seen.direct)
            || jgjs::pair(&self.seen.path, &self.seen.direct)
            || self.entry.source.key == "Git_is1" && self.entry.name == "Git"
            || duplicates::pair(&self.seen.path, &self.seen.direct)
            || product::filezilla_pair(&self.seen.path, &self.seen.direct)
    }

    fn unshared(&self, system_programs: &HashSet<String>) -> bool {
        if self.needs_vacant_home() {
            let Some(home) = self.folder().map(rules::reference_path) else {
                return false;
            };
            if system_programs
                .iter()
                .any(|other| rules::below(&home, other))
            {
                return false;
            }
        }
        [&self.main, &self.seen.direct]
            .into_iter()
            .chain(&self.remover)
            .chain(&self.alternate)
            .all(|path| !system_programs.contains(&rules::reference_path(path)))
    }
    fn absent(&self) -> bool {
        if ProductLink::identify(&self.seen.path, &self.seen.direct)
            .is_some_and(|rule| !rule.gone())
        {
            return false;
        }
        if jgjs::pair(&self.seen.path, &self.seen.direct) && !jgjs::registration_missing() {
            return false;
        }
        let Some(volume) = self.volume() else {
            return false;
        };
        let Some(dir) = self.folder() else {
            return false;
        };
        if let Some(original) = &self.root_volume
            && !files::product_volume(dir).is_ok_and(|(_, current)| current == *original)
        {
            return false;
        }
        // A reused path is a veto even when neither original EXE exists.
        if (self.needs_vacant_home()
            || !files::inspect(dir).is_ok_and(|s| s.identity == self.home.identity))
            && files::missing_on_volume(dir, volume).is_err()
        {
            return false;
        }
        (!self.entry.installer || msi::gone(dir))
            && [&self.main, &self.seen.direct]
                .into_iter()
                .chain(&self.remover)
                .chain(&self.alternate)
                .all(|path| files::missing_on_volume(path, volume).is_ok())
    }
}

impl Proofs {
    pub(in crate::cleanup) fn previous_link(&self, id: &str) -> bool {
        self.links.contains_key(id) || self.menus.contains_key(id)
    }
    pub(in crate::cleanup) fn reason(&self, addr: &str) -> Option<&'static str> {
        let key = addr.to_lowercase();
        self.links
            .get(&key)
            .map(|p| p.basis)
            .or_else(|| self.menus.get(&key).map(menu::Original::basis))
    }
    pub(in crate::cleanup) fn recheck(&self, scan: &mut Scan, registered: impl Fn(&Entry) -> bool) {
        if (self.links.is_empty() && self.menus.is_empty())
            || scan.skipped != 0
            || scan.deep.truncated
            || (scan.deep.links.seen.is_empty() && scan.deep.links.menu_paths.is_empty())
        {
            return;
        }
        let current = registry::enumerate();
        if current.skipped != 0 {
            return;
        }
        let guard = Guard::new(current.items.iter().map(|row| &row.data));
        self.recheck_menus(scan, &guard, &registered);
        let mut accepted = HashMap::new();
        for (id, p) in &self.links {
            if scan.deep.links.seen.get(id) != Some(&p.seen)
                || !registered(&p.entry)
                || !p.clear(&guard)
                || !p.unshared(&scan.deep.links.system_programs)
                || !p.absent()
                || !files::retired_shortcut(&p.seen.path)
                    .is_ok_and(|(s, t)| s == p.seen.stamp && t == p.seen.direct)
                || scan.items.iter().any(|c| c.detail().to_lowercase() == *id)
            {
                continue;
            }
            if let Some(c) = p.candidate() {
                scan.deep.links.proofs.links.insert(id.clone(), p.clone());
                accepted.insert(id.clone(), c);
            }
        }
        // Use the typed proof for the operation. The display addresses
        // only decide which entries to remove from the old grouping.
        const KEEP: &str = "卸载前已核实产品信息，本次未能确认入口未变、原目标和程序均已缺失且仍为独占，继续保留。";
        scan.deep.findings.retain_mut(|row| {
            if row.protected || row.kind != Kind::Shortcut {
                return true;
            }
            let Some(reference) = &row.reference else {
                return true;
            };
            let mut remaining = vec![];
            let mut limits = vec![];
            let mut updated = false;
            for (i, addr) in std::iter::once(&row.address)
                .chain(&row.additional)
                .enumerate()
            {
                let key = addr.to_lowercase();
                let known = self
                    .links
                    .get(&key)
                    .is_some_and(|p| p.entry.source == row.source);
                updated |= known;
                if known && let Some(c) = accepted.remove(&key) {
                    scan.items.push(c);
                } else {
                    remaining.push(addr.clone());
                    limits.push(if known {
                        KEEP
                    } else {
                        reference.limits.get(i).copied().unwrap_or_default()
                    });
                }
            }
            if !updated {
                return true;
            }
            if remaining.is_empty() {
                return false;
            }
            row.address = remaining.remove(0);
            row.additional = remaining;
            describe(row, limits);
            true
        });
    }

    // Called again after the journal is durable, with the shortcut locked.
    pub(in crate::cleanup) fn ready(&self, c: &Candidate, guard: &Guard) -> bool {
        self.links.get(&c.detail().to_lowercase()).is_some_and(|p| {
            p.candidate().as_ref() == Some(c)
                && p.clear(guard)
                && p.absent()
                && registry::absent(&p.entry.source)
        })
    }

    pub(in crate::cleanup) fn current(&self, c: &Candidate, roots: &Roots) -> bool {
        if matches!(
            c.target,
            Target::VerifiedFolder(_, Contents::Vacated | Contents::VacatedPublic)
        ) {
            return self.menu_current(c, roots);
        }
        let Target::Retired(link) = &c.target else {
            return false;
        };
        let Some(p) = self.links.get(&c.detail().to_lowercase()) else {
            return false;
        };
        if !link.valid(roots)
            || p.candidate().as_ref() != Some(c)
            || !registry::absent(&c.entry.source)
        {
            return false;
        }
        let current = registry::enumerate();
        if current.skipped != 0 {
            return false;
        }
        let guard = Guard::new(current.items.iter().map(|i| &i.data).chain([&c.entry]));
        let apps = [&c.entry];
        let mut probe = Probe::new(&apps, &guard, false);
        p.clear(&guard)
            && probe.system_references()
            && !probe.report.truncated
            && !probe.service_inventory_incomplete
            && p.unshared(&probe.system_programs)
            && p.absent()
            && files::retired_shortcut(&link.path)
                .is_ok_and(|(stamp, direct)| stamp == c.stamp && direct == link.program)
    }

    pub(in crate::cleanup) fn basis(&self, c: &Candidate) -> Option<&'static str> {
        if c.retired() {
            self.reason(&c.detail())
        } else {
            None
        }
    }
}
