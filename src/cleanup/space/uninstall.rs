//! Session-only measurements for one confirmed uninstall queue. Only the
//! original directory is rechecked. No path here can become an action.
use super::{
    Entry, Guard, Kind, Roots, Usage, estimate, exclude_overlaps, files, preview, program,
    registry, rules, shared,
};
use crate::catalog::{Source, byte_size};
use std::{
    collections::{HashMap, HashSet},
    fs::File,
    io,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

// Do not multiply the walk budget by the number of selected programs.
const BUDGET: Duration = Duration::from_secs(3);

#[derive(Clone, Debug)]
struct Sample {
    path: PathBuf,
    identity: String,
    anchor: Option<String>,
    bytes: Option<u64>,
    reason: String,
}

#[derive(Clone, Debug, Default)]
pub(crate) struct Baseline {
    samples: HashMap<Source, Sample>,
    incomplete: bool,
}

#[derive(Clone, Debug, Default)]
pub(crate) struct Delta {
    pub detail: String,
    pub brief: String,
    pub replaced: bool,
}

impl Delta {
    fn unavailable(why: &str) -> Self {
        Self {
            detail: format!("安装目录未比较。{why}"),
            brief: "安装目录未比较".into(),
            replaced: false,
        }
    }
}

// A missing path on a different volume must not look like an uninstall.
fn anchor(path: &Path, identity: &str, parents: &[File]) -> Option<String> {
    if let Some(parent) = parents.first() {
        return Some(files::stamp(parent).ok()?.identity);
    }
    let (_, volume) = files::product_volume(path).ok()?;
    volume.starts_with(identity.get(..8)?).then_some(volume)
}

fn safe_root(path: &Path) -> bool {
    path.ancestors().last().is_some_and(files::fixed)
        && path.to_str().is_some_and(rules::clean_text)
        && shared::specific_folder(&rules::reference_path(path), rules::segment)
        && !path.iter().any(|s| {
            s.to_str().is_none_or(|s| {
                s.starts_with(['.', '$']) || s.ends_with(['.', ' ']) || s.contains('~')
            })
        })
}

fn measured(path: &Path, stamp: &super::Stamp, stop: &impl Fn() -> bool) -> Option<u64> {
    estimate::measure(path, stamp, stop)
        .filter(|s| s.complete)
        .map(|s| s.bytes)
}

// Probe rejects a redirected ancestor as InvalidInput. The directory and
// stamp checks use a local Other error for a non-directory or unsafe object.
fn unsafe_object(e: &io::Error) -> bool {
    matches!(
        e.kind(),
        io::ErrorKind::InvalidInput | io::ErrorKind::NotADirectory
    ) || e.kind() == io::ErrorKind::Other && e.raw_os_error().is_none()
}

pub(crate) fn capture(
    entries: &[Entry],
    catalog: &[Entry],
    cancelled: &impl Fn() -> bool,
) -> Baseline {
    let mut before = Baseline::default();
    if entries.is_empty() || cancelled() {
        return before;
    }
    let start = Instant::now();
    let stop = || cancelled() || start.elapsed() >= BUDGET;
    let current = registry::enumerate();
    if current.skipped != 0 {
        before.incomplete = true;
        return before;
    }
    let guard = Guard::new(
        current
            .items
            .iter()
            .map(|i| &i.data)
            .chain(catalog)
            .chain(entries),
    );
    let roots = Roots::system();
    let mut rows = Vec::new();
    for (index, entry) in entries.iter().enumerate() {
        let Some(info) = preview::indexed(entry, &roots, &guard, true, &stop) else {
            // An undiscovered folder may overlap another selected program.
            before.incomplete = true;
            return before;
        };
        if info.stale || entry.component {
            continue;
        }
        // The same program-directory discovery as the ledger, excluding
        // guessed profile locations, related data and shared installations.
        let mut row = Usage::discover(index, info, &[]);
        row.folders.retain(|f| f.kind == Kind::Program);
        if row.folders.is_empty()
            && !stop()
            && let Some(folder) = program(entry, &guard)
        {
            row.folders.push(folder);
        }
        rows.push(row);
    }
    exclude_overlaps(&mut rows);
    for row in rows {
        if cancelled() {
            return Baseline::default();
        }
        let entry = &entries[row.index];
        let [folder] = row.folders.as_slice() else {
            continue;
        };
        let Some(stamp) = &folder.stamp else { continue };
        let path = Path::new(&folder.path);
        if !safe_root(path) || guard.conflict(entry, &rules::reference_path(path)) {
            continue;
        }
        let parent = files::parents(path)
            .ok()
            .and_then(|p| anchor(path, &stamp.identity, &p));
        let bytes = measured(path, stamp, &stop);
        if !registry::unchanged(entry) || files::inspect(path).as_ref().ok() != Some(stamp) {
            continue;
        }
        before.samples.insert(
            entry.source.clone(),
            Sample {
                path: path.to_owned(),
                identity: stamp.identity.clone(),
                anchor: parent,
                bytes,
                reason: folder.reason.clone(),
            },
        );
    }
    before
}

fn change(old: Option<u64>, new: Option<u64>) -> String {
    let (Some(old), Some(new)) = (old, new) else {
        return "统计不完整，未计算差值".into();
    };
    match old.cmp(&new) {
        std::cmp::Ordering::Equal => "逻辑大小未变".into(),
        std::cmp::Ordering::Greater => format!("逻辑大小减少 {}", byte_size(old - new)),
        std::cmp::Ordering::Less => format!("逻辑大小增加 {}", byte_size(new - old)),
    }
}

impl Sample {
    fn original(&self, current: &super::Stamp) -> bool {
        current.identity == self.identity
            && (self.path.components().count() != 3
                || self.anchor.is_some() && anchor(&self.path, &self.identity, &[]) == self.anchor)
    }

    fn missing(&self) -> bool {
        self.anchor.is_some()
            && files::pin_missing(&self.path)
                .is_ok_and(|pins| anchor(&self.path, &self.identity, &pins) == self.anchor)
    }

    fn original_or_missing(&self) -> bool {
        match files::inspect(&self.path) {
            Ok(stamp) => self.original(&stamp),
            Err(e) if e.kind() == io::ErrorKind::NotFound => self.missing(),
            Err(_) => false,
        }
    }

    fn result(&self, after: &str, summary: &str, replaced: bool) -> Delta {
        let before = self
            .bytes
            .map(byte_size)
            .unwrap_or_else(|| "未完整统计".into());
        Delta {
            detail: format!(
                "安装目录　{}\n{}\n卸载前　{before}　→　卸载后　{after}\n{summary}。目录逻辑大小仅供比较，无法据此确认实际释放空间。",
                self.path.display(),
                self.reason
            ),
            brief: format!("安装目录　{before} → {after}，{summary}"),
            replaced,
        }
    }

    fn compare(&self, stop: &impl Fn() -> bool) -> Delta {
        let path = &self.path;
        let changed = || self.result("未统计", "原目录已被替换、重定向或受保护，已排除", true);
        let unknown = || self.result("待核实", "无法确认目录状态，未计算差值", false);
        if !safe_root(path) {
            return unknown();
        }
        let current = match files::inspect(path) {
            Ok(s) if !self.original(&s) => return changed(),
            Ok(s) => s,
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                if self.missing() {
                    return self.result("目录已不存在", "未计算差值", false);
                }
                return unknown();
            }
            Err(e) if unsafe_object(&e) => return changed(),
            Err(_) => return unknown(),
        };
        let now = measured(path, &current, stop);
        match files::inspect(path) {
            Ok(s) if !self.original(&s) => return changed(),
            Err(e) if unsafe_object(&e) => return changed(),
            Ok(s) if s == current => {}
            _ => return unknown(),
        }
        let after = now
            .map(byte_size)
            .unwrap_or_else(|| "仍在，未完整统计".into());
        self.result(&after, &change(self.bytes, now), false)
    }
}

impl Baseline {
    // The report can remain open for a long time. Recheck ownership and
    // identity after the final scan without walking any directory again.
    pub(crate) fn blocked(&self, entries: &[Entry], catalog: &[Entry]) -> HashSet<Source> {
        if self.samples.is_empty() {
            return HashSet::new();
        }
        let current = registry::enumerate();
        let guard = Guard::new(
            current
                .items
                .iter()
                .map(|i| &i.data)
                .chain(catalog)
                .chain(entries),
        );
        entries
            .iter()
            .filter_map(|e| {
                let sample = self.samples.get(&e.source)?;
                (current.skipped != 0
                    || guard.conflict(e, &rules::reference_path(&sample.path))
                    || !sample.original_or_missing())
                .then(|| e.source.clone())
            })
            .collect()
    }
}

pub(crate) fn compare(
    before: &Baseline,
    entries: &[Entry],
    catalog: &[Entry],
) -> HashMap<Source, Delta> {
    if entries.is_empty() {
        return HashMap::new();
    }
    let start = Instant::now();
    let current = registry::enumerate();
    let guard = Guard::new(
        current
            .items
            .iter()
            .map(|i| &i.data)
            .chain(catalog)
            .chain(entries),
    );
    let mut results = HashMap::new();
    for entry in entries {
        let source = &entry.source;
        let delta = if let Some(sample) = before.samples.get(source) {
            let occupied = guard.conflict(entry, &rules::reference_path(&sample.path))
                || current.items.iter().any(|i| i.data.source == *source);
            if occupied {
                sample.result("未统计", "原登记仍在或已有其他软件引用此目录，已排除", true)
            } else if current.skipped != 0 || !registry::absent(source) {
                Delta::unavailable("软件登记读取不完整或未确认原登记已移除。")
            } else {
                let value = sample.compare(&|| start.elapsed() >= BUDGET);
                if registry::absent(source) {
                    value
                } else {
                    Delta::unavailable("复核期间软件登记已变化或无法读取。")
                }
            }
        } else if before.incomplete {
            Delta::unavailable("卸载前登记读取不完整或已达到统计时限。")
        } else {
            Delta::unavailable("卸载前未能核实独立且可访问的安装目录。")
        };
        results.insert(source.clone(), delta);
    }
    results
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn difference_requires_two_complete_measurements() {
        assert!(change(None, Some(0)).contains("未计算"));
        assert!(change(Some(1), None).contains("未计算"));
        assert!(change(Some(0), Some(0)).contains("未变"));
        assert!(change(Some(0), Some(7)).contains("增加 7 B"));
        assert!(change(Some(u64::MAX), Some(0)).contains("减少"));
    }

    #[test]
    fn missing_top_level_install_requires_the_original_fixed_volume() {
        // Use a unique absent name. Never create or modify anything at the drive root.
        let cwd = std::env::current_dir().unwrap();
        let drive = cwd.ancestors().last().unwrap();
        let token = crate::cleanup::new_id().unwrap();
        let home = drive.join(format!("FoxFixture{}", &token[token.len() - 32..]));
        let (_, id) = files::product_volume(&home).unwrap();
        let serial = u32::from_str_radix(&id[..8], 16).unwrap();
        let identity = format!("{serial:08x}{}", "a".repeat(32));
        let mut before = Sample {
            path: home.clone(),
            anchor: anchor(&home, &identity, &files::parents(&home).unwrap()),
            identity,
            bytes: Some(12),
            reason: "来自测试登记".into(),
        };
        assert!(before.original_or_missing());
        assert!(before.compare(&|| false).brief.contains("目录已不存在"));
        before.anchor.as_mut().unwrap().push('x');
        assert!(!before.original_or_missing());
        assert!(before.compare(&|| false).brief.contains("待核实"));
        assert!(anchor(&home, &format!("{:08x}", serial ^ 1), &[]).is_none());

        assert!(files::pin_missing(&home).unwrap().is_empty());
        assert!(files::pin_missing(&home.join("Product.exe")).is_err());
        assert!(files::product_volume(drive).is_err());
        assert!(files::product_volume(&home.join("Nested")).is_err());
        for target in [
            home.clone(),
            home.join("Product.exe"),
            home.join("Manual.chm"),
            home.join("Readme.txt"),
            home.join(r"bin\git.exe"),
            home.join(r"cmd\git-gui.exe"),
        ] {
            assert!(files::missing_on_volume(&target, serial).is_ok());
            assert!(files::missing_on_volume(&target, serial ^ 1).is_err());
        }
        for target in [
            "Nested",
            "Product.dll",
            r"other\app.exe",
            r"cmd\other.exe",
            r"CPL\XIBERIA Audio Center_x64.exe",
            r"CPL\other.exe",
            r"bin\sub\app.exe",
        ] {
            assert!(files::missing_on_volume(&home.join(target), serial).is_err());
        }
    }

    #[test]
    fn original_folder_must_match_and_receipt_omits_the_path() {
        let root = std::env::current_dir()
            .unwrap()
            .join("target")
            .join(format!("FoxFixture{}", crate::cleanup::new_id().unwrap()));
        let path = root.join("ExampleEditor");
        let moved = root.join("MovedEditor");
        fs::create_dir(&root).unwrap();
        fs::create_dir(&path).unwrap();
        let file = path.join("contents.bin");
        fs::write(&file, [1; 8]).unwrap();
        let stamp = files::inspect(&path).unwrap();
        let before = Sample {
            identity: stamp.identity.clone(),
            bytes: measured(&path, &stamp, &|| false),
            anchor: anchor(&path, &stamp.identity, &files::parents(&path).unwrap()),
            path: path.clone(),
            reason: "来自测试登记".into(),
        };
        fs::write(&file, [1; 3]).unwrap();
        let smaller = before.compare(&|| false);
        assert!(before.original_or_missing());
        let stopped = before.compare(&|| true);
        fs::rename(&path, &moved).unwrap();
        let missing = before.compare(&|| false);
        assert!(before.original_or_missing());
        let unverified = Sample {
            anchor: None,
            ..before.clone()
        }
        .compare(&|| false);
        fs::create_dir(&path).unwrap();
        let replaced = before.compare(&|| false);
        assert!(!before.original_or_missing());
        fs::remove_dir(&path).unwrap();
        fs::write(&path, b"now a file").unwrap();
        let occupied = before.compare(&|| false);
        fs::remove_file(&path).unwrap();
        fs::remove_file(moved.join("contents.bin")).unwrap();
        fs::remove_dir(&moved).unwrap();
        fs::remove_dir(&root).unwrap();

        assert!(smaller.detail.contains("ExampleEditor"));
        assert!(!smaller.brief.contains("ExampleEditor"));
        assert!(smaller.brief.contains("减少 5 B"));
        assert!(!smaller.replaced);
        assert!(stopped.brief.contains("未计算"));
        assert!(missing.brief.contains("目录已不存在"));
        assert!(!missing.brief.contains("减少"));
        assert!(unverified.brief.contains("待核实"));
        assert!(replaced.replaced);
        assert!(occupied.replaced);
        assert!(!replaced.brief.contains("减少"));
    }
}
