//! Explicit, bounded measurements. History is data for comparisons only:
// no historical path is opened, scanned or passed to cleanup.
use super::{CHILD_LIMIT, Child, Entry, Folder, Kind, Usage, rules};
use crate::{catalog::Source, command, local};
use std::{
    collections::{HashMap, HashSet},
    path::Path,
};
use windows_sys::Win32::{
    Foundation::{FILETIME, SYSTEMTIME},
    System::{
        Registry::{KEY_WOW64_32KEY, KEY_WOW64_64KEY},
        Time::SystemTimeToFileTime,
    },
};

const VALUE: &str = "SpaceBaseline";
const LEGACY: &str = "FoxUninstaller/SpaceBaseline/1";
const FORMAT: &str = "FoxUninstaller/SpaceHistory/2";
const LIMIT: usize = 1024 * 1024;
pub const RETAIN: usize = 96;
// Limit expansion even if a damaged dictionary references a huge path repeatedly.
const EXPANDED: usize = 16 * LIMIT;
const INVALID: &str = "空间记录无效，请清除后重新记录。";
const TOO_LARGE: &str = "单次记录超过 1 MiB，请缩小软件范围重新统计。";

#[derive(Debug, Hash, PartialEq, Eq)]
struct Point {
    identity: String,
    related: bool,
    bytes: u64,
    children: Vec<Child>,
}

#[derive(Debug, PartialEq, Eq)]
pub struct Baseline {
    pub time: String,
    by_app: HashMap<Source, HashMap<String, Point>>,
}

impl Baseline {
    pub fn from_scan(time: String, all: &[Entry], rows: &[Usage]) -> Self {
        let mut record = Self {
            time,
            by_app: HashMap::new(),
        };
        for row in rows.iter().filter(|r| !r.stale) {
            let source = &all[row.index].source;
            for folder in &row.folders {
                let (Some(stamp), Some(bytes)) = (&folder.stamp, folder.bytes()) else {
                    continue;
                };
                record.by_app.entry(source.clone()).or_default().insert(
                    rules::reference_path(Path::new(&folder.path)),
                    Point {
                        identity: stamp.identity.clone(),
                        related: folder.kind == Kind::Related,
                        bytes,
                        children: {
                            let mut children = folder.breakdown.children.clone();
                            children.sort_unstable_by(|a, b| a.name.cmp(&b.name));
                            children
                        },
                    },
                );
            }
        }
        record
    }

    pub fn count(&self) -> usize {
        self.by_app.values().map(HashMap::len).sum()
    }

    fn matching(&self, source: &Source, folder: &Folder) -> Option<&Point> {
        folder.bytes()?;
        let point = self
            .by_app
            .get(source)?
            .get(&rules::reference_path(Path::new(&folder.path)))?;
        (point.identity == folder.stamp.as_ref()?.identity
            && point.related == (folder.kind == Kind::Related))
            .then_some(point)
    }

    pub fn previous(&self, source: &Source, folder: &Folder) -> Option<u64> {
        Some(self.matching(source, folder)?.bytes)
    }

    // Missing children may have been outside a previous scan's size limit.
    // Only a positive identity match can establish a previous size, even zero.
    pub fn previous_child(&self, source: &Source, folder: &Folder, child: &Child) -> Option<u64> {
        self.matching(source, folder)?
            .children
            .iter()
            .find(|old| old.identity == child.identity && old.name == child.name)
            .map(|old| old.bytes)
    }

    fn validate(&self) -> Result<(), String> {
        if self.by_app.is_empty() || !local::valid_time(&self.time) {
            return Err(INVALID.into());
        }
        let identity = |s: &str| s.len() == 40 && s.bytes().all(|c| c.is_ascii_hexdigit());
        for (source, points) in &self.by_app {
            if !matches!(source.view, KEY_WOW64_32KEY | KEY_WOW64_64KEY)
                || source.key.is_empty()
                || source.key.contains(['\\', '\0'])
                || source.key.encode_utf16().count() > 255
                || points.is_empty()
            {
                return Err(INVALID.into());
            }
            for (path, point) in points {
                if !identity(&point.identity)
                    || command::local_path(path).is_none()
                    || rules::reference_path(Path::new(path)) != *path
                    || Path::new(path).file_name().is_none()
                    || point.children.len() > CHILD_LIMIT
                {
                    return Err(INVALID.into());
                }
                let mut remaining = point.bytes;
                let mut names = HashSet::new();
                for child in &point.children {
                    if !identity(&child.identity)
                        || !rules::clean_text(&child.name)
                        || child.name.ends_with('.')
                        || child.name.contains(['\\', '/', ':'])
                        || crate::cleanup::is_isolated(&child.name)
                        || !names.insert(&child.name)
                    {
                        return Err(INVALID.into());
                    }
                    remaining = remaining.checked_sub(child.bytes).ok_or(INVALID)?;
                }
            }
        }
        Ok(())
    }
}

#[derive(Default, Clone, Debug, PartialEq, Eq)]
pub enum Period {
    #[default]
    Last,
    Days(u16),
    Saved(String),
}

// Both endpoints are local wall clock dates. Use calendar days rather than
// elapsed hours so a DST transition or different scan time never drops a day.
fn day(time: &str) -> Option<u64> {
    let date = SYSTEMTIME {
        wYear: time.get(..4)?.parse().ok()?,
        wMonth: time.get(5..7)?.parse().ok()?,
        wDay: time.get(8..10)?.parse().ok()?,
        ..Default::default()
    };
    let mut ticks = FILETIME::default();
    if unsafe { SystemTimeToFileTime(&date, &mut ticks) } == 0 {
        return None;
    }
    Some(
        ((u64::from(ticks.dwHighDateTime) << 32) | u64::from(ticks.dwLowDateTime))
            / 864_000_000_000,
    )
}

// Oldest first. Only the newest complete snapshots that fit are retained.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct History {
    pub records: Vec<Baseline>,
}

type LegacyRow = (bool, u32, String, String, String, bool, u64);
type Row<S> = (bool, u32, S, S, S, bool, u64, Vec<(S, S, u64)>);
type Snapshot<S> = (S, Vec<usize>);
type Archive = (String, Vec<Row<String>>, Vec<Snapshot<String>>);

fn weight<S: AsRef<str>>(row: &Row<S>) -> usize {
    256 + row.2.as_ref().len()
        + row.3.as_ref().len()
        + row.4.as_ref().len()
        + row
            .7
            .iter()
            .map(|(name, id, _)| 64 + name.as_ref().len() + id.as_ref().len())
            .sum::<usize>()
}

impl History {
    pub fn earlier(&self, time: &str) -> &[Baseline] {
        &self.records[..self.records.partition_point(|b| b.time.as_str() < time)]
    }

    pub fn basis(&self, time: &str, period: &Period) -> Option<usize> {
        let earlier = self.earlier(time);
        match period {
            Period::Last => earlier.len().checked_sub(1),
            Period::Saved(t) => earlier.iter().position(|b| b.time == *t),
            Period::Days(days) => {
                let start = day(time)?.saturating_sub(u64::from(*days));
                earlier
                    .iter()
                    .position(|b| day(&b.time).is_some_and(|d| d >= start))
            }
        }
    }

    pub fn load(key: &str) -> Result<Self, String> {
        let Some(bytes) =
            local::read(key, VALUE, LIMIT).map_err(|e| format!("无法读取空间记录。{e}"))?
        else {
            return Ok(Self::default());
        };
        let raw = local::protect(bytes, false, LIMIT as u64)
            .map_err(|_| "无法解密空间记录，请确认 Windows 账户。")?;
        Self::decode(&raw)
    }

    fn lock() -> Result<local::WriteLock, String> {
        local::WriteLock::enter(
            r"Local\FoxUninstaller.Space.1",
            "空间账本正在保存，请稍后重试。",
        )
        .map_err(|e| e.to_string())
    }

    pub fn append(key: &str, snapshot: Baseline) -> Result<Self, String> {
        snapshot.validate()?;
        let _guard = Self::lock()?;
        let mut history = Self::load(key)?;
        if history
            .records
            .last()
            .is_some_and(|b| b.time >= snapshot.time)
        {
            return Err("已有同一时间或更新的记录，请按 F5 重新统计。".into());
        }
        history.records.push(snapshot);
        let raw = history.encode()?;
        let encrypted = local::protect(raw, true, LIMIT as u64)
            .map_err(|_| "无法保护空间记录或记录超过 1 MiB，未写入。")?;
        local::write(key, VALUE, &encrypted).map_err(|e| format!("无法保存空间记录。{e}"))?;
        Ok(history)
    }

    pub fn clear(key: &str) -> Result<Self, String> {
        let _guard = Self::lock()?;
        local::clear(key, VALUE).map_err(|e| format!("无法清除空间记录。{e}"))?;
        Ok(Self::default())
    }

    // Store an unchanged directory (including its child measurements) once,
    // even if it appears in every saved scan. Indices never leave this archive.
    fn pack(records: &[Baseline]) -> Result<Option<Vec<u8>>, String> {
        let mut points = Vec::new();
        let mut dictionary = HashMap::new();
        let mut snapshots = Vec::new();
        let mut budget = EXPANDED;
        for record in records {
            let mut indices = Vec::with_capacity(record.count());
            for (source, folders) in &record.by_app {
                for (path, point) in folders {
                    let i = *dictionary.entry((source, path, point)).or_insert_with(|| {
                        let children = point
                            .children
                            .iter()
                            .map(|c| (c.name.as_str(), c.identity.as_str(), c.bytes))
                            .collect();
                        points.push((
                            source.user,
                            source.view,
                            source.key.as_str(),
                            path.as_str(),
                            point.identity.as_str(),
                            point.related,
                            point.bytes,
                            children,
                        ));
                        points.len() - 1
                    });
                    let Some(left) = budget.checked_sub(weight(&points[i])) else {
                        return Ok(None);
                    };
                    budget = left;
                    indices.push(i);
                }
            }
            snapshots.push((record.time.as_str(), indices));
        }
        let raw = serde_json::to_vec(&(FORMAT, points, snapshots)).map_err(|_| INVALID)?;
        Ok((raw.len() <= LIMIT - 4096).then_some(raw))
    }

    fn encode(&mut self) -> Result<Vec<u8>, String> {
        let mut first = self.records.len().saturating_sub(RETAIN);
        let mut end = self.records.len();
        let mut result = None;
        // Usually one pass. If over budget, find the largest suffix of whole scans.
        let mut start = first;
        while start < end {
            if let Some(raw) = Self::pack(&self.records[start..])? {
                result = Some(raw);
                end = start;
            } else {
                first = start + 1;
            }
            start = first + (end - first) / 2;
        }
        let raw = result.ok_or(TOO_LARGE)?;
        self.records.drain(..first);
        Ok(raw)
    }

    fn decode(raw: &[u8]) -> Result<Self, String> {
        let (table, rows) = match serde_json::from_slice::<Archive>(raw) {
            Ok((tag, table, rows)) if tag == FORMAT => (table, rows),
            // v0.6.x never recorded child details. Keep them unknown.
            Err(_) => {
                let (tag, time, rows): (String, String, Vec<LegacyRow>) =
                    serde_json::from_slice(raw).map_err(|_| INVALID)?;
                if tag != LEGACY {
                    return Err(INVALID.into());
                }
                let indices = (0..rows.len()).collect();
                let table = rows
                    .into_iter()
                    .map(|(u, v, k, p, i, r, n)| (u, v, k, p, i, r, n, Vec::new()))
                    .collect();
                (table, vec![(time, indices)])
            }
            _ => return Err(INVALID.into()),
        };
        let mut budget = EXPANDED;
        if rows.is_empty() || rows.len() > RETAIN {
            return Err(INVALID.into());
        }
        let mut history = Self::default();
        for (mut time, points) in rows {
            if time.len() == 16 {
                time.push_str(":00");
            }
            if history.records.last().is_some_and(|b| b.time >= time) {
                return Err(INVALID.into());
            }
            let mut record = Baseline {
                time,
                by_app: HashMap::new(),
            };
            for i in points {
                let row = table.get(i).ok_or(INVALID)?;
                budget = budget.checked_sub(weight(row)).ok_or(INVALID)?;
                let (user, view, key, path, identity, related, bytes, children) = row.clone();
                let source = Source { user, view, key };
                let children = children
                    .into_iter()
                    .map(|(name, identity, bytes)| Child {
                        name,
                        identity,
                        bytes,
                    })
                    .collect();
                let point = Point {
                    identity,
                    related,
                    bytes,
                    children,
                };
                if record
                    .by_app
                    .entry(source)
                    .or_default()
                    .insert(path, point)
                    .is_some()
                {
                    return Err(INVALID.into());
                }
            }
            record.validate()?;
            history.records.push(record);
        }
        Ok(history)
    }
}

#[cfg(test)]
#[test]
fn rejects_malformed_or_misplaced_history_and_never_stores_commands() {
    let row = (
        true,
        KEY_WOW64_64KEY,
        "Example",
        r"e:\apps\example",
        "1".repeat(40),
        false,
        128u64,
    );
    let time = "2026-12-25 01:02:03";
    let raw = |format: &str, rows: Vec<_>| serde_json::to_vec(&(format, time, rows)).unwrap();
    let valid = raw(LEGACY, vec![row.clone()]);
    let mut record = History::decode(&valid).unwrap();
    assert_eq!(record.records[0].count(), 1);
    assert_eq!(History::decode(&record.encode().unwrap()).unwrap(), record);
    assert!(History::decode(&raw("FoxUninstaller/InstallSnapshot/1", vec![row.clone()])).is_err());
    assert!(History::decode(&raw(LEGACY, vec![row.clone(), row.clone()])).is_err());
    for bad in [
        r"\\host\path",
        r"C:\",
        r"e:\apps\..\other",
        r"e:\ads:stream",
    ] {
        let mut bad_row = row.clone();
        bad_row.3 = bad;
        assert!(History::decode(&raw(LEGACY, vec![bad_row])).is_err());
    }
    let (key, _guard) = crate::cleanup::test_settings_key();
    local::write(&key, VALUE, &valid).unwrap();
    assert!(History::load(&key).is_err());
    assert_eq!(local::read(&key, VALUE, LIMIT).unwrap(), Some(valid));
    History::clear(&key).unwrap();
}

#[cfg(test)]
#[test]
fn migrates_only_on_explicit_append_and_rejects_broken_history_without_overwrite() {
    let (key, _guard) = crate::cleanup::test_settings_key();
    let path = r"e:\apps\example";
    let row = (
        true,
        KEY_WOW64_64KEY,
        "Example",
        path,
        "1".repeat(40),
        false,
        200,
    );
    let legacy = serde_json::to_vec(&(LEGACY, "2026-12-01 11:00:00", [row])).unwrap();
    let sealed = local::protect(legacy, true, LIMIT as u64).unwrap();
    local::write(&key, VALUE, &sealed).unwrap();
    let old = History::load(&key).unwrap();
    assert_eq!(local::read(&key, VALUE, LIMIT).unwrap(), Some(sealed));
    let mut app = crate::catalog::fixture("Example", "Vendor", "2", None, true);
    app.source.view = KEY_WOW64_64KEY;
    app.command = "secret-command".into();
    let mut folder = Folder::example(path, Kind::Program, 540, 3);
    folder.stamp.as_mut().unwrap().identity = "1".repeat(40);
    folder.add_child("NewFolder", 120, 444);
    let snapshot = || {
        Baseline::from_scan(
            "2026-12-02 11:00:00".into(),
            std::slice::from_ref(&app),
            &[Usage {
                folders: vec![folder.clone()],
                ..Default::default()
            }],
        )
    };
    let history = History::append(&key, snapshot()).unwrap();
    assert_eq!(history.records[0], old.records[0]);
    assert_eq!(history, History::load(&key).unwrap());
    assert_eq!(history.records[0].previous(&app.source, &folder), Some(200));
    let child = &folder.breakdown.children[0];
    assert_eq!(
        history.records[0].previous_child(&app.source, &folder, child),
        None
    );
    assert_eq!(
        history.records[1].previous_child(&app.source, &folder, child),
        Some(120)
    );
    let bytes = local::read(&key, VALUE, LIMIT).unwrap().unwrap();
    assert!(!bytes.windows(9).any(|w| w == b"NewFolder"));
    let raw = local::protect(bytes, false, LIMIT as u64).unwrap();
    assert!(!String::from_utf8_lossy(&raw).contains("secret-command"));
    let (tag, mut table, mut scans): Archive = serde_json::from_slice(&raw).unwrap();
    let invalid = |rows: &[Row<String>], scans: &[Snapshot<String>]| {
        History::decode(&serde_json::to_vec(&(&tag, rows, scans)).unwrap()).is_err()
    };
    scans[0].1.push(900);
    assert!(invalid(&table, &scans));
    scans[0].1.pop();
    scans.reverse();
    assert!(invalid(&table, &scans));
    scans.reverse();
    table[1].7[0].0 = r"..\other".into();
    assert!(invalid(&table, &scans));
    table[1].7[0].0 = "NewFolder".into();
    table[1].7[0].2 = 541;
    assert!(invalid(&table, &scans));
    let bad = local::protect(
        serde_json::to_vec(&(tag, table, scans)).unwrap(),
        true,
        LIMIT as u64,
    )
    .unwrap();
    local::write(&key, VALUE, &bad).unwrap();
    assert!(History::append(&key, snapshot()).is_err());
    assert_eq!(local::read(&key, VALUE, LIMIT).unwrap(), Some(bad));
}

#[cfg(test)]
#[test]
fn repeated_folders_are_interned_and_limits_drop_only_whole_oldest_scans() {
    let mut app = crate::catalog::fixture("Editor", "", "", None, true);
    app.source.view = KEY_WOW64_64KEY;
    let record = |i: usize, folders: Vec<Folder>| {
        Baseline::from_scan(
            format!("2026-12-03 19:{:02}:{:02}", i / 60, i % 60),
            std::slice::from_ref(&app),
            &[Usage {
                folders,
                ..Default::default()
            }],
        )
    };
    let folder = Folder::example(r"E:\Apps\Editor", Kind::Program, 640, 4);
    let mut history = History {
        records: (0..RETAIN + 3)
            .map(|i| record(i, vec![folder.clone()]))
            .collect(),
    };
    let bytes = history.encode().unwrap();
    assert_eq!(history.records.len(), RETAIN);
    assert_eq!(history.records[0].time, "2026-12-03 19:00:03");
    assert_eq!(
        serde_json::from_slice::<Archive>(&bytes).unwrap().1.len(),
        1
    );
    assert_eq!(History::decode(&bytes).unwrap(), history);
    let large = |i, count| {
        record(
            i,
            (0..count)
                .map(|j| {
                    let mut f = Folder::example(
                        &format!(r"E:\Apps\Editor{j}"),
                        Kind::Program,
                        640 + i as u64,
                        4 + j,
                    );
                    for k in 0..CHILD_LIMIT {
                        f.add_child(&format!("{}-{k}", "ab".repeat(80)), 10, k as u64);
                    }
                    f
                })
                .collect(),
        )
    };
    history.records = (0..5).map(|i| large(i, 20)).collect();
    let bytes = history.encode().unwrap();
    assert!(bytes.len() < LIMIT && (1..5).contains(&history.records.len()));
    assert_eq!(history.records.last().unwrap().time, "2026-12-03 19:00:04");
    assert!(history.records.iter().all(|r| r.count() == 20));
    assert_eq!(History::decode(&bytes).unwrap(), history);
    history.records = vec![large(6, 80)];
    assert!(history.encode().is_err());
}
