//! Bounded, cancellable logical size of one verified directory.
use super::{Stamp, files, is_isolated};
use std::{
    fs::{self, ReadDir},
    os::windows::fs::MetadataExt,
    path::Path,
    time::{Duration, Instant},
};
use windows_sys::Win32::Storage::FileSystem::{
    FILE_ATTRIBUTE_OFFLINE, FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS, FILE_ATTRIBUTE_RECALL_ON_OPEN,
    FILE_ATTRIBUTE_REPARSE_POINT, FILE_ATTRIBUTE_SYSTEM,
};

const MAX_DEPTH: usize = 64;
const MAX_ENTRIES: usize = 100_000;
const MAX_TIME: Duration = Duration::from_secs(3);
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

// Re-open each component without following reparse points. Pin the chain only
// while opening this enumeration, never across the walk or a cancellation check.
fn open(path: &Path, depth: usize, expected: &Stamp) -> Option<ReadDir> {
    let parents = files::parents(path).ok()?;
    let folder = files::dir(path, false, true).ok()?;
    let root = std::iter::once(&folder)
        .chain(parents.iter().rev())
        .nth(depth)?;
    if files::stamp(root).ok()? != *expected
        || folder.metadata().ok()?.file_attributes() & SKIP != 0
    {
        return None;
    }
    fs::read_dir(path).ok()
}

pub(super) fn measure(
    path: &Path,
    expected: &Stamp,
    cancelled: &impl Fn() -> bool,
) -> Option<Estimate> {
    if path.file_name()?.to_str().is_some_and(is_isolated) {
        return None;
    }
    walk(path, expected, cancelled)
}

// Only a journal record can name an isolated root. Its revision may have
// changed since the move, but its original directory identity must match.
pub(super) fn measure_isolation(
    record: &super::Record,
    cancelled: &impl Fn() -> bool,
) -> Option<Estimate> {
    let super::Target::Folder(original) = &record.target else {
        return None;
    };
    if cancelled() || !is_isolated(record.id()) {
        return None;
    }
    let path = original.with_file_name(record.id());
    let stamp = files::inspect(&path).ok()?;
    if stamp.identity != record.stamp.identity {
        return None;
    }
    walk(&path, &stamp, cancelled)
}

fn walk(path: &Path, expected: &Stamp, cancelled: &impl Fn() -> bool) -> Option<Estimate> {
    if cancelled() || !crate::command::local_drive(path) || path.components().count() < 3 {
        return None;
    }
    let start = Instant::now();
    let mut stack = vec![open(path, 0, expected)?];
    let mut remaining = MAX_ENTRIES;
    let mut size = Estimate {
        bytes: 0,
        complete: true,
    };
    while let Some(dir) = stack.last_mut() {
        if cancelled() {
            return None;
        }
        if start.elapsed() >= MAX_TIME {
            size.complete = false;
            break;
        }
        let Some(next) = dir.next() else {
            stack.pop();
            continue;
        };
        if remaining == 0 {
            size.complete = false;
            break;
        }
        remaining -= 1;
        // On Windows DirEntry metadata comes from directory enumeration. Do not
        // open file contents or use path-based metadata that can follow links.
        let Ok((entry, meta)) = next.and_then(|e| e.metadata().map(|m| (e, m))) else {
            size.complete = false;
            continue;
        };
        if meta.file_attributes() & SKIP != 0 || entry.file_name().to_str().is_some_and(is_isolated)
        {
            size.complete = false;
        } else if meta.is_dir() {
            let depth = stack.len();
            if depth <= MAX_DEPTH
                && let Some(child) = open(&entry.path(), depth, expected)
            {
                stack.push(child);
            } else {
                size.complete = false;
            }
        } else if let Some(total) = size.bytes.checked_add(meta.len()) {
            size.bytes = total;
        } else {
            size.complete = false;
            break;
        }
    }
    if cancelled() || files::inspect(path).ok()? != *expected {
        return None;
    }
    Some(size)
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
