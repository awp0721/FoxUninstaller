//! Two stages: discover exact matches for review, then re-check each chosen target.
//! No uninstaller code is run by force removal. Nothing is erased at isolation time.
mod account;
pub(crate) mod analysis;
pub(crate) mod deep;
mod estimate;
mod evidence;
mod files;
mod keep;
mod keys;
pub(crate) mod lookup;
mod preview;
mod rules;
mod shared;
pub(crate) mod space;
#[cfg(test)]
mod tests;
pub(crate) mod tracking;
mod vault;
#[cfg(test)]
pub(crate) use tests::{
    TestKey, fake_uninstaller, sample_components, sample_deep_scan, sample_private_data,
    sample_program_settings, sample_scan, sample_services, sample_startup, test_settings_key,
};

use crate::{catalog::Entry, registry};
use files::private::Contents;
use rules::{Guard, Roots};
use std::{
    collections::{HashMap, HashSet},
    io,
    path::PathBuf,
};
use vault::Vault;
use windows_sys::{
    Win32::System::{Com::CoCreateGuid, Registry::KEY_WOW64_32KEY},
    core::GUID,
};

pub use estimate::Estimate;
pub(crate) use files::{parents as pin_ancestors, rename as rename_handle};
#[cfg(test)]
pub(crate) use keep::test_folder;
pub use keep::{KeepList, KeepPath};
pub use preview::{estimate_size, preview};
pub use rules::supports_force;
pub use shared::SharedPath;

/// Files that may identify a program folder for display only. Do not use
/// these as cleanup targets. The caller checks the actual files on demand.
pub(crate) fn app_folder_candidates(entry: &Entry) -> impl Iterator<Item = PathBuf> + '_ {
    let names = rules::aliases(entry);
    // Some registrations put a full application EXE in InstallLocation.
    let declared = entry.location.clone().filter(|path| {
        path.extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("exe"))
    });
    declared
        .into_iter()
        .chain(rules::binaries(entry))
        .filter(move |file| {
            if entry.component {
                return false;
            }
            let Some(parent) = file.parent() else {
                return false;
            };
            let path = rules::reference_path(parent);
            shared::specific_folder(&path, |leaf| {
                rules::segment(leaf)
                    && (entry.location.as_ref() == Some(file)
                        || names
                            .iter()
                            .any(|n| rules::compact(n) == rules::compact(leaf)))
            }) && !path.split('\\').any(|s| {
                matches!(
                    s,
                    "cache"
                        | "temp"
                        | "tmp"
                        | "shared"
                        | "installer"
                        | "installer cache"
                        | "common"
                        | "shared tools"
                        | "packages"
                )
            })
        })
}

const PREFIX: &str = ".FoxUndo-";
pub fn is_isolated(name: &str) -> bool {
    name.strip_prefix(PREFIX)
        .is_some_and(|s| s.len() == 32 && s.bytes().all(|b| b.is_ascii_hexdigit()))
}
fn new_id() -> io::Result<String> {
    let mut id = GUID::from_u128(0);
    if unsafe { CoCreateGuid(&mut id) } < 0 {
        return Err(io::Error::other("无法生成恢复标识。"));
    }
    Ok(format!(
        "{PREFIX}{:08x}{:04x}{:04x}{:016x}",
        id.data1,
        id.data2,
        id.data3,
        u64::from_be_bytes(id.data4)
    ))
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct Stamp {
    identity: String,
    revision: u64,
}
fn digest(s: &str) -> bool {
    s.strip_prefix("sha256:")
        .is_some_and(|hex| hex.len() == 64 && hex.bytes().all(|b| b.is_ascii_hexdigit()))
}
impl Stamp {
    fn is_digest(&self) -> bool {
        digest(&self.identity)
    }
}

/// Sidebar rows are display data. They cannot be submitted for isolation.
#[derive(Clone, Debug)]
pub struct PreviewPath {
    pub label: &'static str,
    pub path: String,
    pub reason: String,
    pub policy: PathPolicy,
}

#[derive(Clone, Debug)]
pub enum PathPolicy {
    CanKeep(KeepPath),
    Shared,
    ReadOnly,
}

#[derive(Clone, Debug, Default)]
pub struct Preview {
    pub paths: Vec<PreviewPath>,
    pub skipped: usize,
    pub stale: bool,
    pub install_index: Option<usize>,
    install: Option<(PathBuf, Stamp)>,
    // Only collected for on-demand space reports. Never infer folder types
    // or identities from the localized sidebar strings.
    related: Vec<(PathBuf, Stamp)>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct KeyPath {
    user: bool,
    view: u32,
    path: String,
    registration: bool,
}
#[derive(Clone, Debug, Eq, PartialEq)]
enum Target {
    Folder(PathBuf),
    VerifiedFolder(PathBuf, Contents),
    Key(KeyPath),
    VerifiedKey(KeyPath),
    Install(Box<deep::settings::Install>),
    Shortcut(PathBuf),
    UninstallLink(PathBuf),
    Retired(Box<deep::retired::Link>),
    StartupLink(PathBuf),
    Run(keys::RunValue),
    Task(String),
    Service(deep::services::Unit),
    Binding(deep::components::Binding),
}
impl Target {
    fn label(&self) -> &'static str {
        match self {
            Self::Folder(_) => "文件夹",
            Self::VerifiedFolder(_, Contents::Cache) => "缓存或日志目录",
            Self::VerifiedFolder(_, Contents::Child) => "专属缓存或日志子目录",
            Self::VerifiedFolder(_, Contents::Menu) => "独占开始菜单目录",
            Self::VerifiedFolder(_, Contents::Vacated) => "卸载后空菜单目录",
            Self::VerifiedFolder(_, Contents::VacatedPublic) => "卸载后空公共菜单目录",
            Self::VerifiedFolder(_, Contents::Empty) => "空产品数据目录",
            Self::Shortcut(_) => "快捷方式",
            Self::UninstallLink(_) => "卸载快捷方式",
            Self::Retired(_) => "失效快捷方式",
            Self::StartupLink(_) => "启动快捷方式",
            Self::Run(_) => "启动项",
            Self::Install(s) if s.key.user => "安装路径值",
            Self::Install(_) => "注册表设置",
            Self::Task(_) => "计划任务",
            Self::Service(unit) if unit.driver() => "驱动登记",
            Self::Service(_) => "服务登记",
            Self::Binding(b) => b.label(),
            Self::VerifiedKey(k) if rules::app_path(k) => "应用路径",
            Self::VerifiedKey(_) => "注册表设置",
            Self::Key(k) if k.registration => "卸载登记",
            Self::Key(_) => "注册表",
        }
    }
    fn address(&self) -> String {
        match self {
            Self::Retired(link) => link.path.display().to_string(),
            Self::Folder(p)
            | Self::VerifiedFolder(p, _)
            | Self::Shortcut(p)
            | Self::UninstallLink(p)
            | Self::StartupLink(p) => p.display().to_string(),
            Self::Run(v) => format!(
                r"{}\{}  [{} 位]　·　{}",
                if v.user { "HKCU" } else { "HKLM" },
                keys::RUN,
                if v.view == KEY_WOW64_32KEY { 32 } else { 64 },
                v.name
            ),
            Self::Install(s) if s.key.user => format!(r"HKCU\{}　·　Path + Path64", s.key.path),
            Self::Install(s) => Self::VerifiedKey(s.key.clone()).address(),
            Self::Task(path) => path.clone(),
            Self::Service(unit) => unit.address(),
            Self::Binding(b) => b.address(),
            Self::Key(k) | Self::VerifiedKey(k) => format!(
                r"{}\{}  [{} 位]",
                if k.user { "HKCU" } else { "HKLM" },
                k.path,
                if k.view == KEY_WOW64_32KEY { 32 } else { 64 }
            ),
        }
    }
    fn probe(&self, cache: &mut files::Probe) -> io::Result<Stamp> {
        match self {
            Self::Retired(_) => Err(io::Error::other("失效入口必须复核卸载前记录。")),
            Self::Folder(p) => cache.inspect(p),
            Self::VerifiedFolder(p, policy) => files::private::inspect_as(p, *policy, |_, _| true),
            Self::Key(k) => keys::inspect(k),
            Self::VerifiedKey(k) => keys::inspect_leaf(k).map(|(stamp, _)| stamp),
            Self::Install(s) if s.key.user => keys::pair::inspect(&s.key).map(|(stamp, _)| stamp),
            Self::Install(s) => keys::inspect_leaf(&s.key).map(|(stamp, _)| stamp),
            Self::Shortcut(p) | Self::UninstallLink(p) | Self::StartupLink(p) => {
                files::shortcut(p).map(|(stamp, _)| stamp)
            }
            Self::Run(v) => v.inspect().map(|(stamp, _)| stamp),
            Self::Task(_) => Err(io::Error::other("计划任务须通过任务计划程序复核。")),
            Self::Service(_) => Err(io::Error::other("服务和驱动须通过服务管理器复核。")),
            Self::Binding(b) => b.inspect(),
        }
    }
    #[cfg(test)]
    fn inspect(&self) -> io::Result<Stamp> {
        self.probe(&mut files::Probe::default())
    }
    fn registration(&self) -> bool {
        matches!(self,Self::Key(k) if k.registration)
    }
}

#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub enum Mode {
    /// Still installed, preview only.
    Preview,
    /// Registration has disappeared after an interactive uninstall.
    After,
    /// One explicit non-MSI app; may include its stale uninstall entry.
    Force,
}
#[derive(Debug, Clone, Eq, PartialEq)]
pub struct Candidate {
    entry: Entry,
    target: Target,
    stamp: Stamp,
}
impl Candidate {
    fn retired(&self) -> bool {
        matches!(
            self.target,
            Target::Retired(_)
                | Target::VerifiedFolder(_, Contents::Vacated | Contents::VacatedPublic)
        )
    }
    pub fn deep_match(&self) -> bool {
        self.service()
            || self.binding()
            || self.autostart()
            || matches!(
                self.target,
                Target::VerifiedKey(_)
                    | Target::Install(_)
                    | Target::Shortcut(_)
                    | Target::UninstallLink(_)
                    | Target::Retired(_)
                    | Target::VerifiedFolder(..)
            )
    }
    pub fn service(&self) -> bool {
        matches!(self.target, Target::Service(_))
    }
    pub fn autostart(&self) -> bool {
        matches!(
            self.target,
            Target::StartupLink(_) | Target::Run(_) | Target::Task(_)
        )
    }
    pub fn binding(&self) -> bool {
        matches!(self.target, Target::Binding(_))
    }
    pub fn program_setting(&self) -> bool {
        matches!(&self.target, Target::Binding(b) if b.setting())
    }
    pub fn install_pair(&self) -> bool {
        matches!(&self.target,Target::Install(s) if s.key.user)
    }
    pub fn machine_registration(&self) -> bool {
        matches!(&self.target,Target::VerifiedKey(k) if !k.user)
            || matches!(&self.target,Target::Install(s) if !s.key.user)
    }
    pub fn public_shortcut(&self) -> bool {
        matches!(&self.target, Target::Retired(link) if link.public_shortcut())
    }
    pub fn all_users(&self) -> bool {
        self.machine_registration()
            || self.public_menu_folder()
            || self.public_shortcut()
            || matches!(&self.target, Target::Run(v) if !v.user)
            || matches!(&self.target,Target::Binding(b) if !b.user)
    }
    pub fn review_detail(&self) -> String {
        if let Target::Binding(b) = &self.target
            && b.setting()
        {
            let scope = if b.user {
                "仅影响当前账户"
            } else {
                "影响所有用户"
            };
            return format!(
                "{}　·　{scope}\n{}\n{}",
                b.file.display(),
                b.reason(),
                b.registry_key()
            );
        }
        format!("{}\n{}", self.detail(), self.review_context())
    }
    fn review_context(&self) -> String {
        let mut detail = self.reason().to_owned();
        if let Target::Service(unit) = &self.target {
            detail.push_str(&format!("\n缺失文件　{}", unit.image.display()));
        } else if let Target::Binding(b) = &self.target {
            if !b.user {
                detail.push_str("影响所有用户。");
            }
            detail.push_str(&format!("\n缺失文件　{}", b.file.display()));
        } else if let Target::Retired(link) = &self.target {
            detail.push_str(&format!("\n原目标　{}", link.program.display()));
        } else if matches!(self.target, Target::UninstallLink(_)) {
            if let Ok(plan) = crate::command::plan(&self.entry) {
                detail.push_str(&format!("\n登记的卸载器　{}", plan.file.display()));
            }
        } else if matches!(self.target, Target::Shortcut(_)) {
            if let Some(exe) = deep::verified::shortcut_program(&self.entry) {
                detail.push_str(&format!("\n核实的程序　{}", exe.display()));
            }
        } else if self.deep_match()
            && let Some((exe, _)) = crate::command::icon_location(&self.entry.icon)
        {
            detail.push_str(&format!("\n登记的程序　{}", exe.display()));
        }
        detail
    }
    // These labels describe how a path was found, never a safety guarantee.
    pub fn direct(&self) -> bool {
        matches!(&self.target, Target::Folder(path)
            if self.entry.location.as_ref().is_some_and(|dir|
                rules::reference_path(dir) == rules::reference_path(path))
            && rules::binaries(&self.entry).any(|file|
                file.parent().is_some_and(|dir| rules::reference_path(dir) == rules::reference_path(path))))
    }
    pub fn reason(&self) -> &'static str {
        match &self.target {
            Target::Binding(b) => b.reason(),
            Target::Service(_) => {
                "独占目录和名称匹配，文件缺失，已停止且未发现依赖。仅将手动启动改为禁用，影响所有用户。"
            }
            Target::Run(v) if !v.user => {
                "名称和程序路径匹配。此项影响所有用户，仅隔离该启动值，保留其他启动项。"
            }
            Target::Run(_) => "名称和程序路径匹配。仅隔离当前账户的这一个启动值，保留其他启动项。",
            Target::StartupLink(_) => {
                "启动快捷方式与登记程序匹配且无参数。只移出此快捷方式，保留目标程序。"
            }
            Target::Task(_) => {
                "任务以当前账户运行，名称和唯一操作与登记程序匹配。仅停用，不终止进程。恢复中心可重新启用。"
            }
            Target::Install(s) if !s.key.user && s.key.view == KEY_WOW64_32KEY => {
                "安装版本、路径和卸载器登记相符，已确认版本目录缺失。仅隔离含 Install_Dir 的独立键，影响所有用户。"
            }
            Target::Install(s) if !s.key.user => {
                "此键只含路径一致的 Path 和 Path64，已核对程序文件、版本和发布者。隔离此键会影响所有用户。"
            }
            Target::Install(_) => {
                "两个安装路径值与全机产品登记和程序文件一致。仅成对隔离当前账户的 Path 和 Path64，保留上级键、偏好和历史记录。"
            }
            Target::VerifiedKey(k) if rules::app_path(k) && !k.user => {
                "键名与主程序相符，未发现额外搜索目录。隔离后所有用户按文件名启动此程序都可能受影响，32 位和 64 位共用该登记。"
            }
            Target::VerifiedKey(k) if rules::app_path(k) => {
                "键名与主程序相符，未发现额外搜索目录。仅影响当前账户按文件名启动此程序，32 位和 64 位共用该登记。"
            }
            Target::VerifiedKey(k) if !k.user => {
                "此独立设置键的路径与产品登记一致，没有下级键。隔离整个键会影响所有用户。"
            }
            Target::VerifiedKey(_) => {
                "设置键名与产品匹配，键内路径与登记的程序或安装目录一致。隔离会移走此键内的设置。"
            }
            Target::Retired(_) => {
                "卸载前已核实产品、入口和启动参数。卸载后原目标和程序已缺失，快捷方式未变。只隔离此快捷方式，不移动目标或菜单目录。"
            }
            Target::Shortcut(_) => {
                "入口名称和目标与产品登记相符，快捷方式不含参数。隔离前会复核归属，只移动这个快捷方式。"
            }
            Target::UninstallLink(_) => {
                "名称与产品的卸载入口匹配，目标是登记的独立卸载器且无参数。仅隔离快捷方式，不运行或移动卸载器。"
            }
            Target::Key(k) if k.registration => "这是软件的卸载登记。单独隔离只会隐藏软件条目。",
            Target::Key(k) if k.path.split('\\').count() == 3 => {
                "发布者和软件名匹配。隔离会移动整个键及下级设置，请核实是否共用。"
            }
            Target::Key(_) => "注册表键名与软件名匹配。可能包含其他产品的设置，请核对后逐项选择。",
            Target::VerifiedFolder(_, Contents::Vacated) => {
                "只隔离当前账户已经清空的原产品菜单。若出现任何文件、子目录、其他归属或目录被替换，保留整个目录。"
            }
            Target::VerifiedFolder(_, Contents::VacatedPublic) => {
                "只隔离已清空的公共产品菜单目录，影响所有账户。目录被替换、出现新内容、产品重装或发现共用时保留。"
            }
            Target::VerifiedFolder(_, Contents::Menu) => {
                "目录只含该产品已核实的无参数快捷方式。选中整目录会一起隔离其中的全部入口，无需重复勾选，不移动目标程序。"
            }
            Target::VerifiedFolder(_, Contents::Empty) => {
                "此空目录与登记安装位置的发布者和产品两级目录一致。影响所有用户，仅在目录仍为空且未发现共用时隔离。"
            }
            Target::VerifiedFolder(_, Contents::Child) => {
                "产品设置中的程序和缓存或日志路径均匹配，仅隔离这个子目录。父目录、个人配置和其他文件保留。"
            }
            Target::VerifiedFolder(_, Contents::Cache) => {
                "当前账户的产品设置同时指向登记程序和此目录。目录为空或只含与产品同名的缓存、日志文件。隔离会移动整个目录。"
            }
            Target::Folder(_) if self.direct() => {
                "安装位置与卸载器或图标文件的目录一致。请核对目录内的个人文件。"
            }
            Target::Folder(p)
                if self
                    .entry
                    .location
                    .as_ref()
                    .is_some_and(|d| rules::reference_path(d) == rules::reference_path(p)) =>
            {
                "安装位置与软件名匹配。请先核实目录内是否还有其他程序或个人文件。"
            }
            Target::Folder(_) => "目录名与软件名匹配。可能包含存档或其他软件的数据，请逐项核实。",
        }
    }
    pub fn keep_path(&self) -> Option<KeepPath> {
        KeepPath::from_target(&self.target)
    }
    pub fn kept(&self, keep: &KeepList) -> bool {
        keep.blocks(&self.target)
    }
    pub fn includes_link(&self, child: &Candidate) -> bool {
        matches!((&self.target,&child.target),
            (Target::VerifiedFolder(dir,Contents::Menu),Target::Shortcut(path)|Target::UninstallLink(path))
            if self.entry.source == child.entry.source &&
                path.parent().is_some_and(|p|rules::reference_path(p)==rules::reference_path(dir)))
    }
    pub fn empty_product_folder(&self) -> bool {
        matches!(self.target, Target::VerifiedFolder(_, Contents::Empty))
    }
    pub fn public_menu_folder(&self) -> bool {
        matches!(
            self.target,
            Target::VerifiedFolder(_, Contents::VacatedPublic)
        )
    }
    pub fn menu_folder(&self) -> bool {
        matches!(self.target, Target::VerifiedFolder(_, Contents::Menu))
    }
    pub fn registration(&self) -> bool {
        self.target.registration()
    }
    pub fn title(&self) -> String {
        let label = match &self.target {
            Target::Folder(p)
                if self.entry.location.as_ref().is_some_and(|l| {
                    l.to_string_lossy()
                        .trim_end_matches('\\')
                        .eq_ignore_ascii_case(&p.to_string_lossy())
                }) =>
            {
                "安装目录"
            }
            Target::Folder(_) => "关联目录",
            Target::Key(k) if !k.registration => "注册表设置",
            other => other.label(),
        };
        format!("{label}   ·   {}", self.entry.name)
    }
    pub fn detail(&self) -> String {
        self.target.address()
    }
}
#[derive(Default)]
pub struct Scan {
    tracking: tracking::Evidence,
    pub analysis: Option<std::sync::Arc<analysis::Report>>,
    inspected: HashSet<crate::catalog::Source>,
    pub items: Vec<Candidate>,
    pub deep: deep::Report,
    // Conflicting paths are informational only, never actions.
    pub shared: Vec<(String, SharedPath)>,
    pub issues: Vec<(String, String)>,
    pub skipped: usize,
}
impl Scan {
    pub fn installation_basis(&self, c: &Candidate) -> Option<&'static str> {
        self.tracking.basis(c)
    }
    pub fn retired_basis(&self, c: &Candidate) -> Option<&'static str> {
        self.deep.links.proofs.basis(c)
    }
}
pub fn overlaps<'a>(
    entries: &[Entry],
    all: impl Iterator<Item = &'a Entry>,
) -> Vec<Vec<SharedPath>> {
    let guard = Guard::new(all);
    entries
        .iter()
        .map(|entry| guard.shared_paths(entry))
        .collect()
}
fn eligible(e: &Entry, mode: Mode) -> bool {
    !e.component
        && match mode {
            Mode::Preview => registry::unchanged(e),
            Mode::After => registry::absent(&e.source),
            Mode::Force => supports_force(e) && registry::unchanged(e),
        }
}
pub fn scan(entries: &[Entry], mode: Mode, before: &[Entry]) -> Scan {
    let mut result = inspect(entries, mode, &Roots::system(), before, true);
    if mode != Mode::After {
        tracking::Evidence::before(&mut result, entries, mode);
    }
    result
}
fn discover(entries: &[Entry], mode: Mode, roots: &Roots, before: &[Entry]) -> Scan {
    inspect(entries, mode, roots, before, false)
}
fn inspect(entries: &[Entry], mode: Mode, roots: &Roots, before: &[Entry], full: bool) -> Scan {
    inspect_until(entries, mode, roots, before, full, None)
}
fn inspect_until(
    entries: &[Entry],
    mode: Mode,
    roots: &Roots,
    before: &[Entry],
    full: bool,
    cancel: Option<&std::sync::atomic::AtomicBool>,
) -> Scan {
    let mut scan = Scan::default();
    if mode == Mode::Force && entries.len() != 1 {
        scan.skipped = entries.len();
        return scan;
    }
    let current = registry::enumerate();
    scan.skipped = current.skipped;
    // A batch can remove both registrations for a shared directory. Earlier
    // registrations can only veto targets, never establish their eligibility.
    let now: HashMap<_, _> = current
        .items
        .iter()
        .map(|i| (&i.data.source, &i.data))
        .collect();
    let prior = before
        .iter()
        .filter(|e| now.get(&e.source).copied() != Some(*e));
    let guard = Guard::new(
        current
            .items
            .iter()
            .map(|i| &i.data)
            .chain(prior)
            .chain(entries),
    );
    let mut eligible_entries = Vec::new();
    let mut seen = HashSet::new();
    let mut cache = files::Probe::default();
    for e in entries {
        if cancel.is_some_and(|flag| flag.load(std::sync::atomic::Ordering::Relaxed)) {
            return Scan::default();
        }
        if !eligible(e, mode) {
            scan.skipped += 1;
            scan.issues.push((
                e.name.clone(),
                if mode == Mode::After {
                    "卸载登记仍存在或无法确认已移除，未扫描该软件。".into()
                } else {
                    "登记已变化或不支持该操作。".into()
                },
            ));
            continue;
        }
        eligible_entries.push(e);
        scan.inspected.insert(e.source.clone());
        scan.shared.extend(
            guard
                .shared_paths(e)
                .into_iter()
                .map(|path| (e.name.clone(), path)),
        );
        for target in roots.targets(e, mode == Mode::Force, &guard) {
            if !seen.insert(target.address().to_lowercase()) {
                continue;
            }
            match target.probe(&mut cache) {
                Ok(stamp) => scan.items.push(Candidate {
                    entry: e.clone(),
                    target,
                    stamp,
                }),
                Err(err) if err.kind() == io::ErrorKind::NotFound => {}
                Err(err) => {
                    scan.skipped += 1;
                    scan.issues.push((
                        e.name.clone(),
                        format!("无法检查 {}。{err}", target.address()),
                    ));
                }
            }
        }
    }
    if !eligible_entries.is_empty() {
        scan.deep = deep::check(
            &eligible_entries,
            &guard,
            roots,
            &mut scan.items,
            full,
            current.skipped != 0,
            cancel,
        );
    }
    scan
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Record {
    id: String,
    date: String,
    name: String,
    target: Target,
    stamp: Stamp,
}
impl Record {
    pub fn private_folder(&self) -> bool {
        matches!(self.target, Target::VerifiedFolder(..))
    }

    pub fn paired_cache(&self) -> bool {
        matches!(&self.target,Target::Binding(b) if b.paired())
    }
    pub fn binding(&self) -> bool {
        matches!(self.target, Target::Binding(_))
    }
    pub fn service(&self) -> bool {
        matches!(self.target, Target::Service(_))
    }
    pub fn restore_only(&self) -> bool {
        self.task() || self.service()
    }
    pub fn task(&self) -> bool {
        matches!(self.target, Target::Task(_))
    }
    pub fn autostart(&self) -> bool {
        matches!(
            self.target,
            Target::Run(_) | Target::StartupLink(_) | Target::Task(_)
        )
    }
    pub fn id(&self) -> &str {
        &self.id
    }
    pub fn title(&self) -> String {
        format!(
            "{}   ·   {}   ·   {}",
            self.target.label(),
            self.name,
            self.date
        )
    }
    pub fn detail(&self) -> String {
        self.target.address()
    }
    #[cfg(test)]
    fn isolate(c: &Candidate, vault: &Vault, roots: &Roots) -> io::Result<Self> {
        Self::isolate_when(c, vault, roots, None, None)
    }
    fn isolate_when(
        c: &Candidate,
        vault: &Vault,
        roots: &Roots,
        mode: Option<Mode>,
        baseline: Option<&analysis::Baseline>,
    ) -> io::Result<Self> {
        if c.retired()
            && (mode != Some(Mode::After) || !baseline.is_some_and(|b| b.link_current(c, roots)))
        {
            return Err(io::Error::other(
                "卸载前证据、原程序、入口或菜单已变化，保留原位置。",
            ));
        }
        if matches!(c.target, Target::Shortcut(_) | Target::UninstallLink(_))
            && !deep::locations::shortcut_current(c, roots)
        {
            return Err(io::Error::other(
                "快捷方式、登记或目标程序的归属证据已变化，请重新扫描。",
            ));
        }
        if matches!(c.target, Target::VerifiedFolder(..))
            && !c.retired()
            && !deep::verified::folder_current(c, roots)
        {
            return Err(io::Error::other("目录的归属或内容已变化，请重新扫描。"));
        }
        if !c.registration()
            && matches!(
                c.target,
                Target::Key(_) | Target::VerifiedKey(_) | Target::Install(_)
            )
            && !deep::verified::registry_current(c)
        {
            return Err(io::Error::other(
                "登记、程序文件或注册表内容已变化，请重新扫描。",
            ));
        }
        let record = Self {
            id: new_id()?,
            date: crate::local::timestamp(),
            name: c.entry.name.clone(),
            target: c.target.clone(),
            stamp: c.stamp.clone(),
        };
        if mode.is_some_and(|m| !eligible(&c.entry, m)) {
            return Err(io::Error::other("复核期间卸载登记已变化，已跳过。"));
        }
        vault.save(&record, roots)?;
        let mut uncertain = false;
        let action = match &c.target {
            Target::Retired(link) => {
                files::change_retired(link, &record.id, &c.stamp, false, false, |guard| {
                    baseline.is_some_and(|b| b.link_ready(c, guard))
                })
            }
            Target::StartupLink(p) => {
                vault.change_startup(p, &record.id, &c.stamp, roots, false, false)
            }
            Target::Run(v) => v.isolate(&record.id, &c.stamp),
            Target::Install(s) if s.key.user => keys::pair::isolate(&s.key, &record.id, &c.stamp),
            Target::Install(s) => keys::isolate(&s.key, &record.id, &c.stamp),
            Target::Task(path) => deep::tasks::change(path, &c.stamp, false, &mut uncertain),
            Target::Service(unit) => unit.change(&c.stamp, false, &mut uncertain),
            Target::Binding(b) => b.isolate(&record.id, &c.stamp),
            Target::Folder(p) => files::relocate(p, &p.with_file_name(&record.id), &c.stamp, false),
            Target::VerifiedFolder(_, Contents::Vacated | Contents::VacatedPublic)
                if !baseline.is_some_and(|b| b.link_current(c, roots)) =>
            {
                Err(io::Error::other("原菜单或程序在写入前已变化，已跳过。"))
            }
            Target::VerifiedFolder(p, policy) => {
                files::private::change_as(p, &record.id, &c.stamp, false, false, *policy)
            }
            Target::Shortcut(p) | Target::UninstallLink(p) => {
                files::change_link(p, &record.id, &c.stamp, false, false)
            }
            Target::Key(k) | Target::VerifiedKey(k) => keys::isolate(k, &record.id, &c.stamp),
        };
        if let Err(e) = action {
            // If a move may have succeeded, keep the durable receipt for recovery.
            let exists = match &c.target {
                Target::Retired(link) => {
                    std::fs::symlink_metadata(link.path.with_file_name(&record.id)).map(|_| ())
                }
                Target::StartupLink(_) => vault.startup_exists(&record.id),
                Target::Install(s) if !s.key.user => keys::backup_exists(&s.key, &record.id),
                Target::Run(_) | Target::Binding(_) | Target::Install(_) => {
                    Err(io::ErrorKind::NotFound.into())
                } // Registry transaction aborted.
                Target::Service(_) | Target::Task(_) if uncertain => Ok(()),
                Target::Service(_) | Target::Task(_) => Err(io::ErrorKind::NotFound.into()),
                Target::Folder(p) | Target::VerifiedFolder(p, _) => {
                    files::inspect(&p.with_file_name(&record.id)).map(|_| ())
                }
                Target::Shortcut(p) | Target::UninstallLink(p) => {
                    std::fs::symlink_metadata(p.with_file_name(&record.id)).map(|_| ())
                }
                Target::Key(k) | Target::VerifiedKey(k) => keys::backup_exists(k, &record.id),
            };
            if exists.is_err_and(|e| e.kind() == io::ErrorKind::NotFound) {
                let _ = vault.forget(&record, roots);
            }
            return Err(e);
        }
        Ok(record)
    }
    fn finish(&self, vault: &Vault, roots: &Roots, purge: bool) -> io::Result<()> {
        vault.verify(self, roots)?;
        match &self.target {
            Target::StartupLink(p) => {
                vault.change_startup(p, &self.id, &self.stamp, roots, true, purge)
            }
            Target::Run(v) => v.finish(&self.id, &self.stamp, purge),
            Target::Install(s) => s.finish(&self.id, &self.stamp, purge),
            Target::Task(_) | Target::Service(_) if purge => Err(io::Error::other(
                "计划任务、服务和驱动仅可恢复，不支持永久删除。",
            )),
            Target::Service(unit) => unit.change(&self.stamp, true, &mut false),
            Target::Binding(b) => {
                if !purge && b.setting() {
                    b.check_restore_owner(&self.name)?;
                }
                b.finish(&self.id, &self.stamp, purge)
            }
            Target::Task(path) => deep::tasks::change(path, &self.stamp, true, &mut false),
            Target::VerifiedFolder(p, Contents::VacatedPublic)
                if !purge && !deep::retired::menu::restore_allowed(p, roots) =>
            {
                return Err(io::Error::other(
                    "公共菜单位置或产品登记已变化，保留隔离记录。",
                ));
            }
            Target::VerifiedFolder(p, policy) => {
                files::private::change_as(p, &self.id, &self.stamp, true, purge, *policy)
            }
            Target::Folder(p) => {
                let backup = p.with_file_name(&self.id);
                if purge {
                    files::purge(&backup, &self.stamp)
                } else {
                    files::relocate(&backup, p, &self.stamp, true)
                }
            }
            Target::Retired(link) => {
                files::change_retired(link, &self.id, &self.stamp, true, purge, |_| true)
            }
            Target::Shortcut(p) | Target::UninstallLink(p) => {
                files::change_link(p, &self.id, &self.stamp, true, purge)
            }
            Target::Key(k) | Target::VerifiedKey(k) => {
                if purge {
                    keys::purge(k, &self.id, &self.stamp)
                } else {
                    keys::restore(k, &self.id, &self.stamp, Some(&self.name))
                }
            }
        }?;
        vault
            .forget(self, roots)
            .map_err(|e| io::Error::other(format!("操作已完成，移除恢复清单失败。{e}")))
    }
}
pub fn records() -> io::Result<(Vec<Record>, usize)> {
    match Vault::system(false) {
        Ok(v) => v.list(&Roots::system()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok((Vec::new(), 0)),
        Err(e) => Err(e),
    }
}

#[derive(Default)]
pub struct Report {
    pub successes: usize,
    pub rows: Vec<Operation>,
}

#[derive(Debug)]
pub struct Operation {
    pub title: String,
    pub path: String,
    pub result: Applied,
}

#[derive(Debug)]
pub enum Applied {
    // The vault's unique ID is only returned after a successful operation.
    Done(String),
    Skipped(&'static str),
    Failed(String),
}
impl Applied {
    fn from_result(result: io::Result<String>) -> Self {
        match result {
            Ok(id) => Self::Done(id),
            Err(e) => Self::Failed(match e.kind() {
                io::ErrorKind::AlreadyExists => "原位置已被占用，未覆盖现有内容".to_owned(),
                _ if matches!(e.raw_os_error(), Some(32 | 33)) => {
                    "目录或文件被占用。请退出软件后重试。".to_owned()
                }
                io::ErrorKind::PermissionDenied => format!("权限不足或文件被占用，未完成。{e}"),
                _ => format!("未完成。{e}"),
            }),
        }
    }
}
impl Report {
    fn push(&mut self, title: String, path: String, result: Applied) {
        self.successes += usize::from(matches!(result, Applied::Done(_)));
        self.rows.push(Operation {
            title,
            path,
            result,
        });
    }
}

pub fn isolate(
    chosen: Vec<Candidate>,
    mode: Mode,
    keep: &KeepList,
    before: &[Entry],
    baseline: Option<&analysis::Baseline>,
) -> io::Result<Report> {
    if mode == Mode::Preview || chosen.is_empty() {
        return Err(io::Error::other("当前仅可预览。"));
    }
    let mut sources = HashSet::new();
    let entries: Vec<_> = chosen
        .iter()
        .filter_map(|c| {
            sources
                .insert(c.entry.source.clone())
                .then_some(c.entry.clone())
        })
        .collect();
    if mode == Mode::After && baseline.is_none_or(|b| entries.iter().any(|e| !b.recorded(e))) {
        return Err(io::Error::other("缺少对应的卸载前记录，已取消隔离。"));
    }
    let roots = Roots::system();
    let vault = Vault::system(true)?;
    isolate_checked(
        chosen,
        mode,
        &entries,
        (&roots, &vault),
        keep,
        before,
        baseline,
    )
}

// A selected menu is a single journal transaction. If the parent fails its
// recheck, do not silently fall back to moving just some of its children.
pub fn group_menus(chosen: &mut Vec<Candidate>) {
    let menus: Vec<_> = chosen.iter().filter(|c| c.menu_folder()).cloned().collect();
    if !menus.is_empty() {
        chosen.retain(|item| !menus.iter().any(|menu| menu.includes_link(item)));
    }
}

fn isolate_checked(
    mut chosen: Vec<Candidate>,
    mode: Mode,
    entries: &[Entry],
    (roots, vault): (&Roots, &Vault),
    keep: &KeepList,
    before: &[Entry],
    baseline: Option<&analysis::Baseline>,
) -> io::Result<Report> {
    group_menus(&mut chosen);
    let mut now = if chosen.iter().any(|c| {
        matches!(
            c.target,
            Target::Task(_)
                | Target::Service(_)
                | Target::Binding(_)
                | Target::Retired(_)
                | Target::VerifiedFolder(_, Contents::Vacated | Contents::VacatedPublic)
        )
    }) {
        inspect(entries, mode, roots, before, true)
    } else {
        discover(entries, mode, roots, before)
    };
    if mode == Mode::After
        && let Some(b) = baseline
    {
        b.check_links(&mut now);
    } else if mode == Mode::Force {
        tracking::Evidence::before(&mut now, entries, mode);
    }
    let blocked = baseline
        .map(|b| b.blocked(entries, before))
        .unwrap_or_default();
    let mut report = Report::default();
    // Never hide a registration if a selected file or preference could not be moved.
    // Move evidenced directories before any selected setting key that vouches for them.
    // User links can depend on App Paths. User path values can depend on
    // a machine product key. Check each before moving its source of evidence.
    chosen.sort_by_key(|c| match &c.target {
        Target::VerifiedFolder(..) => 0,
        Target::Shortcut(_) | Target::UninstallLink(_) | Target::Retired(_) => 1,
        Target::Install(s) if s.key.user => 1,
        Target::VerifiedKey(_) | Target::Install(_) => 2,
        Target::Key(k) if k.registration => 4,
        _ => 3,
    });
    for c in chosen {
        let op = if !now.tracking.current() {
            Applied::Skipped("安装追踪记录已变化，已跳过隔离。")
        } else if blocked.contains(&c.entry.source) {
            Applied::Skipped("原安装目录身份或归属无法复核，已跳过隔离。")
        } else if c.kept(keep) {
            Applied::Skipped("与本次保留清单重叠，已跳过隔离。")
        } else if c.target.registration() && report.successes < report.rows.len() {
            Applied::Skipped("其他项目未全部隔离，已保留卸载登记。")
        } else if mode == Mode::Preview || !now.items.contains(&c) || !eligible(&c.entry, mode) {
            Applied::Skipped("软件或目标已变化，请重新扫描。")
        } else {
            Applied::from_result(
                Record::isolate_when(&c, vault, roots, Some(mode), baseline).map(|r| r.id),
            )
        };
        report.push(c.title(), c.detail(), op);
    }
    Ok(report)
}
pub fn finish(chosen: Vec<Record>, purge: bool) -> io::Result<Report> {
    let roots = Roots::system();
    let vault = Vault::system(false)?;
    Ok(finish_in(chosen, purge, &vault, &roots))
}
fn finish_in(mut chosen: Vec<Record>, purge: bool, vault: &Vault, roots: &Roots) -> Report {
    let mut report = Report::default();
    if purge && chosen.iter().any(Record::restore_only) {
        for r in chosen {
            report.push(
                r.title(),
                r.detail(),
                Applied::Skipped("所选内容含计划任务、服务或驱动，已取消整批永久清理。"),
            );
        }
        return report;
    }
    chosen.sort_by_key(|r| r.target.registration());
    for r in chosen {
        report.push(
            r.title(),
            r.detail(),
            Applied::from_result(r.finish(vault, roots, purge).map(|_| r.id)),
        );
    }
    report
}
