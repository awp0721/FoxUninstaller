//! Keep display-only findings separate from the narrow, independently
//! verified actions. Both review and execution rebuild the latter from disk.
pub(super) mod components;
pub(super) mod folders;
mod inventory;
mod links;
pub(super) mod locations;
mod matches;
pub(super) mod retired;
pub(super) mod services;
pub(super) mod settings;
mod spotify;
pub(super) mod tasks;
#[cfg(test)]
mod tests;
pub(super) mod verified;

use super::{
    Candidate, Contents, Target,
    keys::Reader,
    rules::{self, Guard, Roots},
};
use crate::catalog::Entry;
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    io,
    path::Path,
    time::{Duration, Instant},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Kind {
    Folder,
    Preferences,
    Service,
    Driver,
    SharedDll,
    Startup,
    Task,
    AppPath,
    Association,
    Com,
    Compatibility,
    MuiCache,
    Shortcut,
}
impl Kind {
    pub fn label(self) -> &'static str {
        match self {
            Self::Folder => "关联目录",
            Self::Preferences => "注册表设置",
            Self::Service => "系统服务",
            Self::Driver => "驱动",
            Self::SharedDll => "共享 DLL",
            Self::Startup => "启动项",
            Self::Task => "计划任务",
            Self::AppPath => "应用路径",
            Self::Association => "打开方式",
            Self::Com => "COM 组件",
            Self::Compatibility => "兼容性设置",
            Self::MuiCache => "程序显示缓存",
            Self::Shortcut => "快捷方式",
        }
    }

    fn reference_limit(self) -> &'static str {
        match self {
            Self::Startup => {
                "仅核实直接启动的 Run 值和当前账户的启动快捷方式。一次性启动、策略启动、公共启动目录和复杂参数均保留。"
            }
            Self::Task => "账户、权限、任务状态或操作未全部通过核对，已保留。",
            Self::AppPath => "未能同时核实程序归属和整个键的内容，保留此登记。",
            Self::Shortcut => "位置、名称、启动参数或程序归属未全部通过核对，保留此快捷方式。",
            Self::Com => {
                "仅处理独立且失效的简单服务器默认值。处理程序、单独指定的服务器和共用登记保留。"
            }
            Self::Association => {
                "仅处理当前账户的独立打开命令。扩展名、默认程序、协议和机器级关联保留。"
            }
            _ => "",
        }
    }

    fn sensitive(self) -> bool {
        matches!(
            self,
            Self::Service | Self::Driver | Self::SharedDll | Self::Com | Self::Association
        )
    }

    pub fn program_setting(self) -> bool {
        matches!(self, Self::Compatibility | Self::MuiCache)
    }
}

#[derive(Debug)]
pub struct Reference {
    pub target: String,
    pub common: String,
    // Indexed in the same order as the primary address and additional addresses.
    pub limits: Vec<&'static str>,
}

#[derive(Debug)]
pub struct Finding {
    pub reference: Option<Reference>,
    pub source: crate::catalog::Source,
    pub app: String,
    pub kind: Kind,
    pub address: String,
    pub additional: Vec<String>,
    pub reason: String,
    pub protected: bool,
}

#[derive(Default, Debug)]
pub struct Report {
    pub(in crate::cleanup) links: Box<retired::Checks>,
    pub findings: Vec<Finding>,
    pub checked: usize,
    pub tasks: usize,
    pub unreadable: usize,
    pub(super) tracking_note: String,
    denied_parameters: Vec<String>,
    pub truncated: bool,
}
impl Report {
    pub(super) fn coverage_for_tracking(&self) -> bool {
        // Unreadable Parameters on known services never authorize those services.
        !self.truncated && self.unreadable == self.denied_parameters.len()
    }
    pub fn preview_warning(&self, elevated: bool) -> String {
        let mut text = self.warning();
        if !elevated && !self.denied_parameters.is_empty() {
            text.push_str("可从「…」打开管理员窗口后重新预检。");
        }
        text
    }

    pub fn warning(&self) -> String {
        let mut text = self.tracking_note.clone();
        if self.unreadable > 0 {
            text.push_str(&format!("深度检查有 {} 项无法读取。", self.unreadable));
            if !self.denied_parameters.is_empty() {
                text.push_str(&format!(
                    "服务参数访问被拒绝（{}）。相关服务继续保护。",
                    self.denied_parameters.join("、")
                ));
            }
        }
        if self.truncated {
            text.push_str("达到深度检查上限，结果不完整。");
        }
        text
    }
}

const MAX_FINDINGS: usize = 2048;
const MAX_TEXT: usize = 4 * 1024 * 1024;
const MAX_CHECKS: usize = 150_000;

struct Probe<'a, 'b> {
    apps: &'a [&'a Entry],
    guard: &'a Guard<'b>,
    index: matches::Index,
    report: Report,
    // Normalized candidate folder -> reason for veto. Protection must also
    // work if results are truncated or only a subset is being revalidated.
    protected: HashMap<String, Option<Kind>>,
    system_programs: HashSet<String>,
    system_unknown: bool,
    service_images: Vec<services::Image>,
    service_inventory_incomplete: bool,
    bindings: BTreeMap<usize, components::Match>,
    checked_classes: HashSet<(Kind, String)>,
    classes_incomplete: bool,
    settings_incomplete: bool,
    groups: HashMap<(Kind, String), usize>,
    remaining: usize,
    seen: HashSet<String>,
    deadline: Instant,
    cancel: Option<&'a std::sync::atomic::AtomicBool>,
    full: bool,
}

impl<'a, 'b> Probe<'a, 'b> {
    fn new(apps: &'a [&'a Entry], guard: &'a Guard<'b>, full: bool) -> Self {
        Self {
            apps,
            guard,
            index: matches::Index::new(apps),
            report: Report::default(),
            protected: HashMap::new(),
            system_programs: HashSet::new(),
            system_unknown: false,
            service_images: Vec::new(),
            service_inventory_incomplete: false,
            bindings: BTreeMap::new(),
            checked_classes: HashSet::new(),
            classes_incomplete: false,
            settings_incomplete: false,
            groups: HashMap::new(),
            remaining: MAX_TEXT,
            seen: HashSet::new(),
            deadline: Instant::now() + Duration::from_secs(20),
            cancel: None,
            full,
        }
    }

    fn budget(&mut self) -> bool {
        if self
            .cancel
            .is_some_and(|f| f.load(std::sync::atomic::Ordering::Relaxed))
            || self.report.checked >= MAX_CHECKS
            || Instant::now() >= self.deadline
        {
            self.report.truncated = true;
            return false;
        }
        self.report.checked += 1;
        // Large COM inventories can consume the entire initial deadline
        // before App Paths or settings are reached. Grant at most 30 more
        // seconds on actual progress, never after a timeout or a failed scan.
        if !self.report.truncated && matches!(self.report.checked, 25_000 | 50_000 | 75_000) {
            self.deadline += Duration::from_secs(10);
        }
        true
    }

    fn read<T>(&mut self, result: io::Result<T>) -> Option<T> {
        match result {
            Ok(value) => Some(value),
            Err(err) => {
                if err.kind() != io::ErrorKind::NotFound {
                    self.report.unreadable += 1;
                }
                None
            }
        }
    }

    fn push(&mut self, app: &Entry, kind: Kind, address: String, reason: String, protected: bool) {
        let len = app.name.len() + address.len() + reason.len();
        if self.report.findings.len() >= MAX_FINDINGS || self.remaining < len {
            self.report.truncated = true;
            return;
        }
        if !self.seen.insert(address.to_lowercase()) {
            return;
        }
        self.remaining -= len;
        self.report.findings.push(Finding {
            reference: None,
            source: app.source.clone(),
            app: app.name.clone(),
            kind,
            address,
            additional: Vec::new(),
            reason,
            protected,
        });
    }

    fn launch_allowed(&self, path: &Path) -> bool {
        !self.system_unknown && !self.system_programs.contains(&rules::reference_path(path))
    }

    fn reference(&mut self, kind: Kind, address: String, path: &Path) {
        self.reference_reason(kind, address, path, None);
    }

    fn reference_reason(
        &mut self,
        kind: Kind,
        address: String,
        path: &Path,
        why: Option<&'static str>,
    ) {
        let id = rules::reference_path(path);
        if kind.sensitive() {
            // Also protect launchers when the install directory is gone or
            // not selected. Keep this veto on the short pre-write scan.
            if !matches!(kind, Kind::Com | Kind::Association)
                && id.ends_with(".exe")
                && self.index.find(&id, kind).is_some()
            {
                self.system_programs.insert(id.clone());
            }
            for (parent, _) in id.match_indices('\\') {
                if let Some(slot) = self.protected.get_mut(&id[..parent]) {
                    *slot = Some(kind);
                }
            }
        }
        if !self.full {
            return;
        }
        let Some((i, basis)) = self.index.find(&id, kind) else {
            return;
        };
        if let Some(&i) = self.groups.get(&(kind, id.clone())) {
            let row = &mut self.report.findings[i];
            let extra = why
                .filter(|_| !row.protected)
                .map(|why| format!("\n第 {} 处　{why}", row.additional.len() + 2))
                .unwrap_or_default();
            let cost = address.len() + extra.len();
            if self.remaining < cost {
                self.report.truncated = true;
            } else if self.seen.insert(address.to_lowercase()) {
                self.remaining -= cost;
                if let Some(group) = &mut row.reference {
                    group.limits.push(if row.protected {
                        ""
                    } else {
                        why.unwrap_or_else(|| kind.reference_limit())
                    });
                }
                row.reason.push_str(&extra);
                row.additional.push(address);
            }
            return;
        }
        let app = self.apps[i];
        let shared = self.guard.conflict(app, &id);
        let blocked = matches!(kind, Kind::Startup | Kind::Task) && !self.launch_allowed(path);
        let reason = if shared {
            "其他软件也引用这个位置，无法确认独占。"
        } else if blocked {
            "系统引用检查未完成，或系统组件也在使用这个程序。"
        } else {
            basis
        };
        let limit = if blocked || shared {
            ""
        } else {
            why.unwrap_or_else(|| kind.reference_limit())
        };
        let separator = if limit.is_empty() { "" } else { "\n" };
        let n = self.report.findings.len();
        self.push(
            app,
            kind,
            address,
            format!("{}\n{reason}{separator}{limit}", path.display()),
            shared || blocked || kind.sensitive() || kind.program_setting(),
        );
        if self.report.findings.len() > n {
            self.report.findings[n].reference = Some(Reference {
                target: id.clone(),
                common: format!("{}\n{reason}", path.display()),
                limits: vec![limit],
            });
            self.groups.insert((kind, id), n);
        }
    }

    fn key_risk(&self, app: &Entry, k: &super::KeyPath) -> io::Result<Option<&'static str>> {
        let key = Reader::open(k.user, k.view, &k.path)?;
        self.key_tree_risk(app, &key, 0, &mut 1024)
    }

    fn key_tree_risk(
        &self,
        app: &Entry,
        key: &Reader,
        depth: usize,
        remaining: &mut usize,
    ) -> io::Result<Option<&'static str>> {
        if depth > 12 || *remaining == 0 || Instant::now() >= self.deadline {
            return Ok(Some("下级键过多、层级过深或检查超时，无法确认独占。"));
        }
        *remaining -= 1;
        if depth > 0 && settings::special(key)? {
            return Ok(Some("下级键含须单独核实的安装记录，不能隔离整个上级键。"));
        }
        // A matching name cannot outweigh a path pointing at someone else.
        for field in [
            "InstallDir",
            "Install_Dir",
            "instDir",
            "LastInstallLocation",
            "Path64",
            "InstallLocation",
            "InstallPath",
            "ExePath",
            "Path",
        ] {
            if let Some(value) = key.text(field)?
                && let Some(path) = super::lookup::path_from(&value)
            {
                let id = rules::reference_path(&path);
                if self.guard.conflict(app, &id) {
                    return Ok(Some("键内的路径还指向其他软件，已保护整个注册表键。"));
                }
                if field != "Path"
                    && let Some(dir) = app.location.as_deref().map(rules::reference_path)
                    && rules::binaries(app).any(|p| rules::below(&dir, &rules::reference_path(&p)))
                    && !rules::below(&dir, &id)
                {
                    return Ok(Some(
                        "键内的程序路径与登记的安装位置不一致，已保护整个注册表键。",
                    ));
                }
            }
        }
        for i in 0..1024 {
            let Some(name) = key.name(i, false)? else {
                return Ok(None);
            };
            if super::is_isolated(&name) {
                return Ok(Some("包含其他隔离项，已保护整个注册表键。"));
            }
            if rules::segment(&name) && self.guard.shared_name(app, &name) {
                return Ok(Some("下级键名与其他软件或发布者相同，已保护整个注册表键。"));
            }
            if let Some(reason) =
                self.key_tree_risk(app, &key.child(&name)?, depth + 1, remaining)?
            {
                return Ok(Some(reason));
            }
        }
        Ok(Some("下级键过多，无法确认独占。"))
    }

    fn retract_incomplete(&mut self, items: &mut Vec<Candidate>) {
        if !self.report.truncated {
            return;
        }
        items.retain(|c| {
            let kind = match &c.target {
                Target::VerifiedFolder(..) => Kind::Folder,
                Target::Install(s) if s.key.user => {
                    let addr = Target::Key(s.key.clone()).address();
                    if let Some(f) = self
                        .report
                        .findings
                        .iter_mut()
                        .find(|f| f.address.eq_ignore_ascii_case(&addr))
                    {
                        f.reason = "扫描未完成，安装路径值和其他设置均已保留。".into();
                        f.protected = true;
                        return false;
                    }
                    Kind::Preferences
                }
                Target::Install(_) => Kind::Preferences,
                Target::VerifiedKey(k) if rules::app_path(k) => Kind::AppPath,
                Target::Shortcut(_)
                    if c.entry.source.user
                        && c.entry.name.to_ascii_lowercase().ends_with(" (user)") =>
                {
                    Kind::Shortcut
                }
                _ => return true,
            };
            self.seen.remove(&c.detail().to_lowercase());
            self.push(
                &c.entry,
                kind,
                c.detail(),
                "扫描未完成，无法排除其他引用，暂不允许隔离。".into(),
                true,
            );
            false
        });
    }

    fn protect(&mut self, items: &mut Vec<Candidate>, incomplete: bool, roots: &Roots) {
        items.retain(|c| {
            let (kind, reason) = match &c.target {
                Target::Retired(_) => (Kind::Shortcut, "失效入口必须核实卸载前记录。".into()),
                // These are generated separately, after the ordinary target checks.
                Target::VerifiedKey(_)
                | Target::Install(_)
                | Target::Shortcut(_)
                | Target::UninstallLink(_)
                | Target::StartupLink(_)
                | Target::Run(_)
                | Target::Service(_)
                | Target::Binding(_)
                | Target::Task(_) => return false,
                Target::Key(k) if k.registration => return true,
                _ if incomplete => (
                    if matches!(c.target, Target::Key(_)) {
                        Kind::Preferences
                    } else {
                        Kind::Folder
                    },
                    "软件登记读取不完整，无法排除其他软件共用。".into(),
                ),
                Target::Folder(p) | Target::VerifiedFolder(p, _) => {
                    let reason = match self
                        .protected
                        .get(&rules::reference_path(p))
                        .copied()
                        .flatten()
                    {
                        Some(kind) => {
                            format!("{}仍引用此目录中的文件，已禁止整体隔离。", kind.label())
                        }
                        None if self.system_unknown
                            || self.classes_incomplete
                            || matches!(c.target, Target::VerifiedFolder(..))
                                && self.service_inventory_incomplete =>
                        {
                            "系统引用检查未完成，无法确认可隔离。".into()
                        }
                        // A supplemental menu has already checked every link
                        // under a pinned handle. An empty mirror allows no child.
                        None if matches!(
                            c.target,
                            Target::VerifiedFolder(_, Contents::Menu | Contents::Empty)
                        ) =>
                        {
                            return true;
                        }
                        None => match self.folder_risk(&c.entry, p, roots) {
                            Ok(None) => return true,
                            Ok(Some(why)) => why.to_owned(),
                            Err(_) => "无法核实目录中的项目，已跳过整体隔离。".into(),
                        },
                    };
                    (Kind::Folder, reason)
                }
                Target::Key(k) => match self.key_risk(&c.entry, k) {
                    // A later pass must prove the exact key or path values.
                    // Never fall back to a name-only move on failure.
                    Ok(None) => match settings::requires_check(&c.entry, k) {
                        Ok(special) => return !special,
                        Err(_) => (Kind::Preferences, "无法重新核实安装设置，已保护。".into()),
                    },
                    Ok(Some(why)) => (Kind::Preferences, why.to_owned()),
                    Err(_) => (
                        Kind::Preferences,
                        "无法重新核实下级注册表项，已跳过。".into(),
                    ),
                },
            };
            self.push(&c.entry, kind, c.detail(), reason, true);
            false
        });
    }
}

pub(super) fn check(
    entries: &[&Entry],
    guard: &Guard,
    roots: &Roots,
    items: &mut Vec<Candidate>,
    full: bool,
    incomplete: bool,
    cancel: Option<&std::sync::atomic::AtomicBool>,
) -> Report {
    let mut probe = Probe::new(entries, guard, full);
    probe.cancel = cancel;
    if !incomplete {
        probe.private_folders(roots, items);
        probe.exclusive_folders(roots, items);
    }
    for item in items.iter() {
        if let Target::Folder(dir) | Target::VerifiedFolder(dir, _) = &item.target {
            probe.protected.insert(rules::reference_path(dir), None);
        }
    }
    let has_folders = !probe.protected.is_empty();
    // A directory recheck enumerates the same class tables as full review.
    // Only a short check with no directories can use the smaller budget.
    if !full && !has_folders {
        probe.deadline -= Duration::from_secs(8);
    }
    if full || has_folders || entries.iter().any(|e| !e.icon.is_empty()) {
        probe.system_unknown = !probe.system_references();
    }
    // Inspect the small setting tables before enumerating thousands of
    // classes. A truncated scan still cannot authorize a registry transfer.
    if full {
        probe.program_settings();
    }
    // Never let a folder move bypass a protected class or open command.
    // Rebuild this veto on the short recheck too, even without a selected value.
    if full || has_folders {
        probe.classes();
    }
    probe.protect(items, incomplete, roots);
    for c in items.iter() {
        probe.seen.insert(c.detail().to_lowercase());
    }
    if !incomplete {
        probe.verified(roots, items);
    }
    probe.run_keys(items, !incomplete);
    if full || !incomplete && entries.iter().any(|e| !e.icon.is_empty()) {
        probe.shortcuts(roots, items, !incomplete);
    }
    if full {
        probe.extra_locations(roots, items);
        probe.common_registry();
        probe.tasks(items, !incomplete);
        probe.review_services(items, incomplete);
        probe.review_components(items, incomplete);
    }
    probe.retract_incomplete(items);
    if incomplete
        || probe.report.truncated
        || probe.system_unknown
        || probe.service_inventory_incomplete
        || probe.classes_incomplete
    {
        probe.report.links = Box::default();
    } else {
        probe.report.links.system_programs = probe.system_programs;
        probe
            .report
            .links
            .annotate(&mut probe.report.findings, items, roots);
    }
    if full {
        probe
            .report
            .findings
            .sort_by_key(|f| (!f.protected, f.kind.label()));
    }
    probe.report
}
