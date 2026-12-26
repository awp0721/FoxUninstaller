//! Two stages: discover exact matches for review, then re-check each chosen target.
//! No uninstaller code is run by force removal. Nothing is erased at isolation time.
mod estimate;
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
mod vault;
#[cfg(test)]
pub(crate) use tests::{TestKey, fake_uninstaller, sample_scan, test_settings_key};

use crate::{catalog::Entry, registry};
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
    Key(KeyPath),
}
impl Target {
    fn label(&self) -> &'static str {
        match self {
            Self::Folder(_) => "文件夹",
            Self::Key(k) if k.registration => "卸载登记",
            Self::Key(_) => "注册表",
        }
    }
    fn address(&self) -> String {
        match self {
            Self::Folder(p) => p.display().to_string(),
            Self::Key(k) => format!(
                r"{}\{}  [{} 位]",
                if k.user { "HKCU" } else { "HKLM" },
                k.path,
                if k.view == KEY_WOW64_32KEY { 32 } else { 64 }
            ),
        }
    }
    fn probe(&self, cache: &mut files::Probe) -> io::Result<Stamp> {
        match self {
            Self::Folder(p) => cache.inspect(p),
            Self::Key(k) => keys::inspect(k),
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
    pub fn keep_path(&self) -> Option<KeepPath> {
        KeepPath::from_target(&self.target)
    }
    pub fn kept(&self, keep: &KeepList) -> bool {
        keep.blocks(&self.target)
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
            Target::Key(k) if !k.registration => "软件设置",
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
    pub items: Vec<Candidate>,
    // Conflicting paths are informational only, never actions.
    pub shared: Vec<(String, SharedPath)>,
    pub issues: Vec<(String, String)>,
    pub skipped: usize,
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
    discover(entries, mode, &Roots::system(), before)
}
fn discover(entries: &[Entry], mode: Mode, roots: &Roots, before: &[Entry]) -> Scan {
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
    let guard = Guard::new(current.items.iter().map(|i| &i.data).chain(prior));
    let mut seen = HashSet::new();
    let mut cache = files::Probe::default();
    for e in entries {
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
    fn isolate(c: &Candidate, vault: &Vault, roots: &Roots) -> io::Result<Self> {
        let record = Self {
            id: new_id()?,
            date: crate::local::timestamp(),
            name: c.entry.name.clone(),
            target: c.target.clone(),
            stamp: c.stamp.clone(),
        };
        vault.save(&record, roots)?;
        let action = match &c.target {
            Target::Folder(p) => files::relocate(p, &p.with_file_name(&record.id), &c.stamp, false),
            Target::Key(k) => keys::isolate(k, &record.id, &c.stamp),
        };
        if let Err(e) = action {
            // If a move may have succeeded, keep the durable receipt for recovery.
            let exists = match &c.target {
                Target::Folder(p) => files::inspect(&p.with_file_name(&record.id)).map(|_| ()),
                Target::Key(k) => keys::backup_exists(k, &record.id),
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
            Target::Folder(p) => {
                let backup = p.with_file_name(&self.id);
                if purge {
                    files::purge(&backup, &self.stamp)
                } else {
                    files::relocate(&backup, p, &self.stamp, true)
                }
            }
            Target::Key(k) => {
                if purge {
                    keys::purge(k, &self.id)
                } else {
                    keys::restore(k, &self.id, &self.stamp)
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
    let roots = Roots::system();
    let vault = Vault::system(true)?;
    isolate_in(chosen, mode, &entries, &roots, &vault, keep, before)
}
fn isolate_in(
    mut chosen: Vec<Candidate>,
    mode: Mode,
    entries: &[Entry],
    roots: &Roots,
    vault: &Vault,
    keep: &KeepList,
    before: &[Entry],
) -> io::Result<Report> {
    let now = discover(entries, mode, roots, before);
    let mut report = Report::default();
    // Never hide a registration if a selected file or preference could not be moved.
    chosen.sort_by_key(|c| c.target.registration());
    for c in chosen {
        let op = if c.kept(keep) {
            Applied::Skipped("与本次保留清单重叠，已跳过隔离。")
        } else if c.target.registration() && report.successes < report.rows.len() {
            Applied::Skipped("其他项目未全部隔离，已保留卸载登记。")
        } else if mode == Mode::Preview || !now.items.contains(&c) || !eligible(&c.entry, mode) {
            Applied::Skipped("软件或目标已变化，请重新扫描。")
        } else {
            Applied::from_result(Record::isolate(&c, vault, roots).map(|r| r.id))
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
