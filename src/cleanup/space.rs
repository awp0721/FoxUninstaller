//! On-demand, read-only folder accounting. A path in a report or a historical
//! record is never a source of cleanup candidates.
mod baseline;
#[cfg(test)]
mod tests;
pub(crate) mod uninstall;

pub use super::estimate::{CHILD_LIMIT, Child};
pub use baseline::{Baseline, History, Period, RETAIN};

use super::{
    Estimate, Guard, PathPolicy, Preview, Roots, Stamp, estimate, files, preview, rules, shared,
};
use crate::{catalog::Entry, command, registry};
use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
    time::{Duration, Instant},
};
use windows_sys::Win32::UI::Shell::{
    FOLDERID_LocalAppData, FOLDERID_LocalAppDataLow, FOLDERID_ProgramData, FOLDERID_RoamingAppData,
};

const RELATED_REASON: &str = "同名目录可能含有缓存、设置或个人文件，请先核对归属。";

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    Program,
    Related,
    Shared,
}

#[derive(Debug, Clone)]
pub struct Folder {
    pub path: String,
    pub kind: Kind,
    pub reason: String,
    pub size: Option<Estimate>,
    pub breakdown: estimate::Breakdown,
    stamp: Option<Stamp>,
}

impl Folder {
    #[cfg(test)]
    pub(crate) fn example(path: &str, kind: Kind, bytes: u64, number: u64) -> Self {
        Self {
            path: path.to_owned(),
            breakdown: Default::default(),
            kind,
            reason: match kind {
                Kind::Program => "与登记的安装位置一致",
                Kind::Related => RELATED_REASON,
                Kind::Shared => "与另一软件的安装目录重叠",
            }
            .into(),
            stamp: (kind != Kind::Shared).then(|| Stamp {
                identity: format!("{number:040x}"),
                revision: 1,
            }),
            size: (kind != Kind::Shared).then_some(Estimate {
                bytes,
                complete: true,
            }),
        }
    }

    pub fn drive(&self) -> char {
        // All paths here were validated as local drive paths during discovery.
        self.path.as_bytes()[0].to_ascii_uppercase() as char
    }

    #[cfg(test)]
    pub(crate) fn add_child(&mut self, name: &str, bytes: u64, id: u64) {
        self.breakdown.children.push(Child {
            name: name.into(),
            bytes,
            identity: format!("{id:040x}"),
        });
    }

    pub fn bytes(&self) -> Option<u64> {
        self.size.filter(|s| s.complete).map(|s| s.bytes)
    }

    fn skip(&mut self, reason: &str) {
        self.reason = reason.into();
        self.stamp = None;
        self.size = None;
        self.breakdown = Default::default();
    }
}

#[derive(Debug, Default, Clone)]
pub struct Usage {
    /// Index into this run's immutable catalog, never a visible list position.
    pub index: usize,
    pub folders: Vec<Folder>,
    pub stale: bool,
    pub skipped: usize,
}

impl Usage {
    pub fn cross_drive(&self) -> bool {
        let mut drives = self
            .folders
            .iter()
            .filter(|f| f.bytes().is_some())
            .map(Folder::drive);
        drives
            .next()
            .is_some_and(|first| drives.any(|d| d != first))
    }

    fn discover(index: usize, preview: Preview, data: &[PathBuf]) -> Self {
        let mut folders = Vec::new();
        let related: HashMap<_, _> = preview.related.into_iter().collect();
        for (i, item) in preview.paths.into_iter().enumerate() {
            let Some(path) = command::local_path(&item.path) else {
                continue;
            };
            if path
                .iter()
                .any(|s| s.to_str().is_some_and(super::is_isolated))
            {
                continue;
            }
            let (kind, stamp) = if Some(i) == preview.install_index {
                (
                    Kind::Program,
                    preview.install.as_ref().map(|(_, stamp)| stamp.clone()),
                )
            } else if matches!(item.policy, PathPolicy::Shared) {
                (Kind::Shared, None)
            } else if matches!(item.policy, PathPolicy::CanKeep(_))
                && let Some(stamp) = related.get(&path)
                && data.iter().any(|root| in_data_root(&path, root))
            {
                (Kind::Related, Some(stamp.clone()))
            } else {
                continue;
            };
            let reason = match kind {
                Kind::Related => RELATED_REASON.into(),
                _ => item.reason,
            };
            folders.push(Folder {
                path: item.path,
                breakdown: Default::default(),
                kind,
                reason,
                size: None,
                stamp,
            });
        }
        Self {
            index,
            folders,
            stale: preview.stale,
            skipped: preview.skipped,
        }
    }

    fn measure(
        &mut self,
        limits: estimate::Limits,
        cancelled: &impl Fn() -> bool,
        visited: &mut dyn FnMut(usize),
    ) {
        for folder in &mut self.folders {
            if cancelled() {
                return;
            }
            let Some(stamp) = &folder.stamp else { continue };
            let mut breakdown = estimate::Breakdown::default();
            match estimate::detailed(
                Path::new(&folder.path),
                stamp,
                limits,
                cancelled,
                visited,
                Some(&mut breakdown),
            ) {
                Some((size, reason)) => {
                    folder.size = Some(size);
                    folder.breakdown = if size.complete {
                        breakdown
                    } else {
                        Default::default()
                    };
                    if let Some(reason) = reason {
                        let hint = if limits == estimate::QUICK
                            && matches!(
                                reason,
                                estimate::Incomplete::Time | estimate::Incomplete::Entries
                            ) {
                            "点「定位软件」后按 Ctrl + S，可单独统计这款软件。"
                        } else {
                            ""
                        };
                        folder.reason =
                            format!("{}{hint}\r\n{}", reason.explanation(limits), folder.reason);
                    }
                }
                None => folder.skip("目录已变化、无法访问或不符合统计条件。"),
            }
        }
    }
}

// A dedicated program folder on a custom drive can be useful to measure
// even though it is outside all allowed isolation roots. Require independent
// corroboration and never override Steam's manifest or an ambiguous location.
fn program(entry: &Entry, guard: &Guard) -> Option<Folder> {
    if entry.component || crate::native::is_steam_game(entry) {
        return None;
    }
    let binaries: Vec<_> = rules::binaries(entry).collect();
    let (dir, reason) = if let Some(location) = &entry.location {
        (
            location.components().collect::<PathBuf>(),
            "安装登记与目录名或目录内的程序文件相符",
        )
    } else if let Some(dir) = crate::native::folder_fallback(entry) {
        (dir, "软件名与登记的程序文件所在目录相符")
    } else {
        let [uninstaller, icon] = binaries.as_slice() else {
            return None;
        };
        let dir = uninstaller.parent()?;
        if rules::reference_path(uninstaller) == rules::reference_path(icon)
            || rules::reference_path(dir) != rules::reference_path(icon.parent()?)
        {
            return None;
        }
        (dir.to_owned(), "登记的图标程序与卸载程序均位于此目录")
    };
    let key = rules::reference_path(&dir);
    if dir.components().count() < 4
        || !shared::specific_folder(&key, rules::segment)
        || key
            .split('\\')
            .skip(1)
            .any(|s| s.ends_with(['.', ' ']) || s.starts_with('.') || s.starts_with('$'))
        || !command::local_drive(&dir)
        || guard.overlaps(entry, &key).next().is_some()
    {
        return None;
    }
    let leaf = rules::compact(dir.file_name()?.to_str()?);
    let named = rules::aliases(entry)
        .iter()
        .any(|a| rules::compact(a) == leaf);
    let anchors = binaries
        .iter()
        .filter(|p| preview::contains_binary(&dir, p))
        .count();
    if !named && (anchors == 0 || entry.location.is_none() && anchors < 2) {
        return None;
    }
    Some(Folder {
        path: dir.to_str()?.into(),
        breakdown: Default::default(),
        kind: Kind::Program,
        reason: format!("{reason}。仅用于统计。"),
        size: None,
        stamp: Some(files::inspect(&dir).ok()?),
    })
}

// Only accept an exact child name (or Publisher\Name) of a known data root.
// In particular, a Start Menu group or a guessed Program Files path isn't data.
fn in_data_root(folder: &Path, root: &Path) -> bool {
    let Some(parent) = folder.parent() else {
        return false;
    };
    parent == root
        || (parent.parent() == Some(root)
            && parent
                .file_name()
                .is_some_and(|s| !s.eq_ignore_ascii_case("Programs")))
}

// The catalog guard already excludes other registrations. A second pass
// handles overlaps between discovered folders (e.g. two Steam manifests or
// an alias of another volume). No "first app wins" attribution.
fn exclude_overlaps(rows: &mut [Usage]) {
    let mut paths = HashMap::new();
    let mut identities = HashMap::new();
    let mut excluded = HashSet::new();
    for (i, row) in rows.iter().enumerate() {
        for (j, folder) in row.folders.iter().enumerate() {
            let Some(stamp) = &folder.stamp else { continue };
            let key = (i, j);
            let normalized = rules::reference_path(Path::new(&folder.path));
            for other in [
                paths.insert(normalized, key),
                identities.insert(&stamp.identity, key),
            ]
            .into_iter()
            .flatten()
            {
                excluded.extend([key, other]);
            }
        }
    }
    for (path, &child) in &paths {
        for parent in Path::new(path).ancestors().skip(1) {
            if let Some(&outer) = parent.to_str().and_then(|p| paths.get(p)) {
                if outer.0 != child.0 {
                    excluded.extend([outer, child]);
                } else if rows[child.0].folders[child.1].kind == Kind::Program {
                    excluded.insert(outer);
                } else {
                    excluded.insert(child);
                }
            }
        }
    }
    drop(identities);
    for (i, j) in excluded {
        let folder = &mut rows[i].folders[j];
        folder.kind = Kind::Shared;
        folder.skip("与本次统计的另一目录重叠，已排除以免重复计算。");
    }
}

pub enum Progress {
    Discovering(usize),
    Measuring { index: usize, visited: usize },
    Ready(Usage),
}

/// Discover before measuring to find conflicting paths regardless of row
/// order. Only finished apps leave the worker, even on cancellation.
pub fn scan(
    all: &[Entry],
    indices: &[usize],
    cancelled: &impl Fn() -> bool,
    mut emit: impl FnMut(Progress),
) -> bool {
    if cancelled() {
        return false;
    }
    let roots = Roots::system();
    let data: Vec<_> = [
        FOLDERID_LocalAppData,
        FOLDERID_RoamingAppData,
        FOLDERID_LocalAppDataLow,
        FOLDERID_ProgramData,
    ]
    .iter()
    .filter_map(rules::known)
    .collect();
    let guard = Guard::new(all.iter().take_while(|_| !cancelled()));
    let mut rows = Vec::new();
    for &index in indices {
        let Some(entry) = all.get(index).filter(|e| !e.component) else {
            continue;
        };
        let Some(info) = preview::indexed(entry, &roots, &guard, true, cancelled) else {
            return false;
        };
        let mut row = Usage::discover(index, info, &data);
        if !row.stale
            && !row.folders.iter().any(|f| f.kind == Kind::Program)
            && let Some(folder) = program(entry, &guard)
        {
            row.folders
                .retain(|f| !f.path.eq_ignore_ascii_case(&folder.path));
            row.folders.insert(0, folder);
        }
        rows.push(row);
        emit(Progress::Discovering(rows.len()));
    }
    if cancelled() {
        return false;
    }
    exclude_overlaps(&mut rows);
    let limits = if rows.len() == 1 {
        estimate::SINGLE_APP
    } else {
        estimate::QUICK
    };
    for mut row in rows {
        if cancelled() {
            return false;
        }
        let index = row.index;
        let mut visited = 0;
        let mut last = Instant::now();
        emit(Progress::Measuring { index, visited });
        row.measure(limits, cancelled, &mut |n| {
            visited += n;
            if last.elapsed() >= Duration::from_millis(200) {
                emit(Progress::Measuring { index, visited });
                last = Instant::now();
            }
        });
        if cancelled() {
            return false;
        }
        if !row.stale && !registry::unchanged(&all[row.index]) {
            row.stale = true;
            row.folders.clear();
        }
        emit(Progress::Ready(row));
    }
    true
}
