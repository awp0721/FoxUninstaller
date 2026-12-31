//! Bounded, cancellable logical size of one verified directory.
use super::{Stamp, files, is_isolated};
use std::{
    fs::{self, ReadDir},
    os::windows::fs::MetadataExt,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};
use windows_sys::Win32::Storage::FileSystem::{
    FILE_ATTRIBUTE_OFFLINE, FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS, FILE_ATTRIBUTE_RECALL_ON_OPEN,
    FILE_ATTRIBUTE_REPARSE_POINT, FILE_ATTRIBUTE_SYSTEM,
};

const MAX_DEPTH: usize = 64;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Limits {
    time: Duration,
    entries: usize,
}

// Allow extra work only when the user opens a report for a single app.
// The sidebar, recovery, reverse lookup and multi-app reports stay bounded.
pub(super) const QUICK: Limits = Limits {
    time: Duration::from_secs(3),
    entries: 100_000,
};
pub(super) const SINGLE_APP: Limits = Limits {
    time: Duration::from_secs(20),
    entries: 500_000,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Incomplete {
    Time,
    Entries,
    Skipped(&'static str),
}

impl Incomplete {
    pub(super) fn explanation(self, limits: Limits) -> String {
        match self {
            Self::Skipped(reason) => reason.into(),
            Self::Time => format!("达到单目录 {} 秒上限。", limits.time.as_secs()),
            Self::Entries => format!("达到单目录 {} 万项上限。", limits.entries / 10_000),
        }
    }
}

const SKIP: u32 = FILE_ATTRIBUTE_REPARSE_POINT
    | FILE_ATTRIBUTE_SYSTEM
    | FILE_ATTRIBUTE_OFFLINE
    | FILE_ATTRIBUTE_RECALL_ON_OPEN
    | FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Estimate {
    pub bytes: u64,
    pub complete: bool,
}

// Only the ledger requests a breakdown. Root files count toward the total
// but never toward any child. A child includes all its descendants.
pub const CHILD_LIMIT: usize = 64;

#[derive(Clone, Debug, Hash, PartialEq, Eq)]
pub struct Child {
    pub name: String,
    pub(super) identity: String,
    pub bytes: u64,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Breakdown {
    pub children: Vec<Child>,
    pub limited: bool,
}

impl Breakdown {
    fn add(&mut self, path: &Path, handle: &fs::File) -> Option<usize> {
        let name = path.file_name()?.to_str()?;
        if !super::rules::clean_text(name) || name.ends_with('.') {
            return None;
        }
        self.children.push(Child {
            name: name.to_owned(),
            identity: files::stamp(handle).ok()?.identity,
            bytes: 0,
        });
        Some(self.children.len() - 1)
    }

    // In a depth-first walk the root resumes only after every open child
    // in its current batch has finished. No stack frame still holds an index.
    fn trim(&mut self) {
        if self.children.len() > CHILD_LIMIT {
            self.limited = true;
            self.children
                .sort_unstable_by(|a, b| b.bytes.cmp(&a.bytes).then_with(|| a.name.cmp(&b.name)));
            self.children.truncate(CHILD_LIMIT);
        }
    }
}

struct Cursor {
    dir: ReadDir,
    depth: usize,
    branch: Option<usize>,
}

// Windows directory enumeration is handle-based. Open small groups of direct
// siblings under one verified parent chain. Pins never live across a recursion,
// a cancellation callback, or the processing of a directory's contents.
const SIBLINGS: usize = 8;

fn open(path: &Path, root: Option<&Stamp>) -> Option<(ReadDir, fs::File)> {
    let folder = files::dir(path, false, true).ok()?;
    if folder.metadata().ok()?.file_attributes() & SKIP != 0 {
        return None;
    }
    if let Some(expected) = root
        && files::stamp(&folder).ok()? != *expected
    {
        return None;
    }
    Some((fs::read_dir(path).ok()?, folder))
}

fn open_siblings(
    children: &[PathBuf],
    depth: usize,
    branch: Option<usize>,
    expected: &Stamp,
    stack: &mut Vec<Cursor>,
    mut breakdown: Option<&mut Breakdown>,
) -> bool {
    let Ok(parents) = files::parents(&children[0]) else {
        return false;
    };
    let Some(root) = parents.iter().rev().nth(depth) else {
        return false;
    };
    if files::stamp(root).ok().as_ref() != Some(expected) {
        return false;
    }
    let mut complete = true;
    for child in children {
        if child.parent() == children[0].parent()
            && let Some((dir, handle)) = open(child, None)
        {
            let mut index = branch;
            if depth == 0
                && let Some(data) = &mut breakdown
            {
                index = data.add(child, &handle);
                data.limited |= index.is_none();
            }
            stack.push(Cursor {
                dir,
                depth: depth + 1,
                branch: index,
            });
        } else {
            complete = false;
        }
    }
    complete
}

pub(super) fn measure(
    path: &Path,
    expected: &Stamp,
    cancelled: &impl Fn() -> bool,
) -> Option<Estimate> {
    detailed(path, expected, QUICK, cancelled, &mut |_| {}, None).map(|(size, _)| size)
}

pub(super) fn detailed(
    path: &Path,
    expected: &Stamp,
    limits: Limits,
    cancelled: &impl Fn() -> bool,
    visited: &mut dyn FnMut(usize),
    breakdown: Option<&mut Breakdown>,
) -> Option<(Estimate, Option<Incomplete>)> {
    if path.file_name()?.to_str().is_some_and(is_isolated) {
        return None;
    }
    walk(path, expected, limits, cancelled, visited, breakdown)
}

// Only a journal record can name an isolated root. Its revision may have
// changed since the move, but its original directory identity must match.
pub(super) fn measure_isolation(
    record: &super::Record,
    cancelled: &impl Fn() -> bool,
) -> Option<Estimate> {
    let original = record.folder()?;
    if cancelled() || !is_isolated(record.id()) {
        return None;
    }
    let path = original.with_file_name(record.id());
    let stamp = files::inspect(&path).ok()?;
    if stamp.identity != record.folder_identity() {
        return None;
    }
    walk(&path, &stamp, QUICK, cancelled, &mut |_| {}, None).map(|(size, _)| size)
}

fn walk(
    path: &Path,
    expected: &Stamp,
    limits: Limits,
    cancelled: &impl Fn() -> bool,
    visited: &mut dyn FnMut(usize),
    mut breakdown: Option<&mut Breakdown>,
) -> Option<(Estimate, Option<Incomplete>)> {
    use Incomplete::Skipped;
    if cancelled() || !crate::command::local_drive(path) || path.components().count() < 3 {
        return None;
    }
    let start = Instant::now();
    let first = {
        let _pins = files::parents(path).ok()?;
        open(path, Some(expected))?.0
    };
    let mut stack = vec![Cursor {
        dir: first,
        depth: 0,
        branch: None,
    }];
    let mut remaining = limits.entries;
    let mut pending = 0;
    let mut bytes = 0u64;
    let mut partial = None;
    let mut children = Vec::with_capacity(SIBLINGS);
    'walk: while let Some(Cursor {
        mut dir,
        depth,
        branch,
    }) = stack.pop()
    {
        if depth == 0
            && let Some(data) = &mut breakdown
        {
            data.trim();
        }
        children.clear();
        for next in dir.by_ref() {
            if cancelled() {
                return None;
            }
            if remaining == 0 || start.elapsed() >= limits.time {
                partial = Some(if remaining == 0 {
                    Incomplete::Entries
                } else {
                    Incomplete::Time
                });
                break 'walk;
            }
            remaining -= 1;
            pending += 1;
            if pending == 128 {
                visited(pending);
                pending = 0;
            }
            // Windows obtains metadata during enumeration. Do not open file
            // contents or use a path-based metadata lookup that can follow a link.
            let Ok((entry, meta)) = next.and_then(|e| e.metadata().map(|m| (e, m))) else {
                partial.get_or_insert(Skipped("部分文件信息无法读取。"));
                continue;
            };
            if meta.file_attributes() & SKIP != 0
                || entry.file_name().to_str().is_some_and(is_isolated)
            {
                partial.get_or_insert(Skipped("已跳过链接、系统项、离线文件或隔离项。"));
            } else if meta.is_dir() {
                if depth >= MAX_DEPTH {
                    partial.get_or_insert(Skipped("达到 64 层目录上限。"));
                    continue;
                }
                children.push(entry.path());
                if children.len() == SIBLINGS {
                    break;
                }
            } else if let Some(total) = bytes.checked_add(meta.len()) {
                bytes = total;
                if let (Some(data), Some(i)) = (&mut breakdown, branch) {
                    data.children[i].bytes += meta.len();
                }
            } else {
                partial = Some(Skipped("文件大小合计超出可表示范围。"));
                break 'walk;
            }
        }
        if cancelled() {
            return None;
        }
        if start.elapsed() >= limits.time {
            partial = Some(Incomplete::Time);
            break;
        }
        if children.len() == SIBLINGS {
            stack.push(Cursor { dir, depth, branch });
        }
        if !children.is_empty()
            && !open_siblings(
                &children,
                depth,
                branch,
                expected,
                &mut stack,
                breakdown.as_deref_mut(),
            )
        {
            partial.get_or_insert(Skipped("部分子目录无法核实或读取。"));
        }
    }
    if pending > 0 {
        visited(pending);
    }
    if cancelled() || files::inspect(path).ok()? != *expected {
        return None;
    }
    if let Some(data) = breakdown {
        data.trim();
    }
    Some((
        Estimate {
            bytes,
            complete: partial.is_none(),
        },
        partial,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cleanup::new_id;
    use std::{cell::Cell, path::PathBuf};

    struct Fixture(PathBuf);
    impl Fixture {
        fn new() -> Self {
            let name = format!("FoxMeasure{}", new_id().unwrap());
            let path = std::env::current_dir().unwrap().join("target").join(name);
            fs::create_dir(&path).unwrap();
            Self(path)
        }
    }
    impl Drop for Fixture {
        fn drop(&mut self) {
            assert_eq!(
                self.0.parent().unwrap(),
                std::env::current_dir().unwrap().join("target")
            );
            assert!(
                self.0
                    .file_name()
                    .unwrap()
                    .to_string_lossy()
                    .starts_with("FoxMeasure")
            );
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn counts_logical_bytes_and_rejects_stale_roots_or_cancelled_work() {
        let folder = Fixture::new();
        let path = &folder.0;
        let empty = measure(path, &files::inspect(path).unwrap(), &|| false).unwrap();
        assert_eq!((empty.bytes, empty.complete), (0, true));
        let nested = path.join("中文 子目录");
        fs::create_dir(&nested).unwrap();
        fs::write(path.join("first"), b"fox").unwrap();
        fs::write(nested.join("second"), [0; 1025]).unwrap();
        let mut expected = files::inspect(path).unwrap();
        let size = measure(path, &expected, &|| false).unwrap();
        assert_eq!((size.bytes, size.complete), (1028, true));
        let checks = Cell::new(0);
        assert!(
            measure(path, &expected, &|| {
                checks.set(checks.get() + 1);
                checks.get() == 3
            })
            .is_none()
        );
        expected.identity.clear();
        assert!(measure(path, &expected, &|| false).is_none());
    }

    #[test]
    fn limits_report_partial_progress_and_a_single_app_can_finish() {
        let fixture = Fixture::new();
        for i in 0..131 {
            fs::write(fixture.0.join(i.to_string()), b"abc").unwrap();
        }
        let stamp = files::inspect(&fixture.0).unwrap();
        let run = |limits| {
            let mut visited = Vec::new();
            let (size, reason) = detailed(
                &fixture.0,
                &stamp,
                limits,
                &|| false,
                &mut |n| visited.push(n),
                None,
            )
            .unwrap();
            (size, reason, visited)
        };
        let (size, reason, batches) = run(Limits {
            entries: 130,
            ..QUICK
        });
        assert_eq!(
            size,
            Estimate {
                bytes: 390,
                complete: false
            }
        );
        assert_eq!(reason, Some(Incomplete::Entries));
        assert_eq!(batches, [128, 2]);
        let (size, reason, batches) = run(Limits {
            time: Duration::ZERO,
            ..QUICK
        });
        assert!(!size.complete && batches.is_empty());
        assert_eq!(reason, Some(Incomplete::Time));
        let (size, reason, batches) = run(SINGLE_APP);
        assert_eq!(
            size,
            Estimate {
                bytes: 393,
                complete: true
            }
        );
        assert_eq!(reason, None);
        assert_eq!(batches, [128, 3]);
        let stop = Cell::new(false);
        assert!(
            detailed(
                &fixture.0,
                &stamp,
                SINGLE_APP,
                &|| stop.get(),
                &mut |_| { stop.set(true) },
                None
            )
            .is_none()
        );
    }

    #[test]
    fn counts_every_sibling_batch_and_its_nested_children_once() {
        let fixture = Fixture::new();
        let mut total = 0;
        for i in 0..(SIBLINGS * 2 + 3) {
            let child = fixture.0.join(format!("folder {i}"));
            fs::create_dir(&child).unwrap();
            let n = if i == 0 { SIBLINGS * 2 } else { i % 3 };
            for j in 0..n {
                let nested = child.join(j.to_string());
                fs::create_dir(&nested).unwrap();
                fs::write(nested.join("data.txt"), vec![1; i + j + 1]).unwrap();
                total += (i + j + 1) as u64;
            }
        }
        let stamp = files::inspect(&fixture.0).unwrap();
        assert_eq!(
            measure(&fixture.0, &stamp, &|| false),
            Some(Estimate {
                bytes: total,
                complete: true
            })
        );
    }

    #[test]
    fn one_pass_breakdown_counts_descendants_once_and_bounds_wide_roots() {
        let folder = Fixture::new();
        let path = &folder.0;
        fs::write(path.join("loose"), [0; 200]).unwrap();
        for i in 0..CHILD_LIMIT + 9 {
            let child = path.join(format!("资源{i:03}"));
            fs::create_dir_all(child.join("nested")).unwrap();
            fs::write(child.join("a"), [0; 3]).unwrap();
            fs::write(child.join("nested").join("b"), vec![0; i]).unwrap();
        }
        let mut breakdown = Breakdown::default();
        let mut count = 0;
        let (total, reason) = detailed(
            path,
            &files::inspect(path).unwrap(),
            SINGLE_APP,
            &|| false,
            &mut |n| count += n,
            Some(&mut breakdown),
        )
        .unwrap();
        let n = CHILD_LIMIT + 9;
        assert_eq!(count, n * 4 + 1);
        assert_eq!(total.bytes, 200 + (n * (n + 5) / 2) as u64);
        assert!(reason.is_none() && total.complete && breakdown.limited);
        assert_eq!(breakdown.children.len(), CHILD_LIMIT);
        for (j, child) in breakdown.children.iter().enumerate() {
            let i = n - 1 - j;
            assert_eq!(child.name, format!("资源{i:03}"));
            assert_eq!(child.bytes, (3 + i) as u64);
            assert_eq!(
                child.identity,
                files::inspect(&path.join(&child.name)).unwrap().identity
            );
        }
    }

    #[test]
    fn excludes_isolated_subtrees_and_marks_result_partial() {
        let folder = Fixture::new();
        let path = &folder.0;
        let isolated = path.join(new_id().unwrap());
        fs::create_dir(&isolated).unwrap();
        fs::write(isolated.join("hidden"), b"keep").unwrap();
        fs::write(path.join("visible"), b"visible").unwrap();
        let size = measure(path, &files::inspect(path).unwrap(), &|| false).unwrap();
        assert_eq!((size.bytes, size.complete), (7, false));
        assert!(measure(&isolated, &files::inspect(&isolated).unwrap(), &|| false).is_none());
    }
}
