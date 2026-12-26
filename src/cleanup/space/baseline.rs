//! A single, explicitly saved comparison point. Its strings are only lookup
//! keys for fresh measurements, never instructions to open a historical path.
use super::{Entry, Folder, Kind, Usage, rules};
use crate::{catalog::Source, command, local};
use std::{collections::HashMap, path::Path};
use windows_sys::Win32::System::Registry::{KEY_WOW64_32KEY, KEY_WOW64_64KEY};

const VALUE: &str = "SpaceBaseline";
const FORMAT: &str = "FoxUninstaller/SpaceBaseline/1";
const LIMIT: usize = 1024 * 1024;
const INVALID: &str = "空间记录无效，请清除后重新记录。";
const TOO_LARGE: &str = "空间记录超过 1 MiB，未写入。";

#[derive(Clone, Debug, PartialEq, Eq)]
struct Point {
    identity: String,
    related: bool,
    bytes: u64,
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
                    },
                );
            }
        }
        record
    }

    pub fn count(&self) -> usize {
        self.by_app.values().map(HashMap::len).sum()
    }

    // Both endpoints must be complete and describe the same registration,
    // location, role and physical directory (including its creation time).
    pub fn previous(&self, source: &Source, folder: &Folder) -> Option<u64> {
        folder.bytes()?;
        let point = self
            .by_app
            .get(source)?
            .get(&rules::reference_path(Path::new(&folder.path)))?;
        (point.identity == folder.stamp.as_ref()?.identity
            && point.related == (folder.kind == Kind::Related))
            .then_some(point.bytes)
    }

    pub fn load(key: &str) -> Result<Option<Self>, String> {
        let Some(bytes) =
            local::read(key, VALUE, LIMIT).map_err(|e| format!("无法读取空间记录。{e}"))?
        else {
            return Ok(None);
        };
        let raw = local::protect(bytes, false, LIMIT as u64)
            .map_err(|_| "无法解密空间记录，请确认 Windows 账户。")?;
        Self::decode(&raw).map(Some)
    }

    pub fn save(&self, key: &str) -> Result<(), String> {
        let raw = self.encode()?;
        let encrypted = local::protect(raw, true, LIMIT as u64)
            .map_err(|_| "无法保护空间记录或记录超过 1 MiB，未写入。")?;
        local::write(key, VALUE, &encrypted).map_err(|e| format!("无法保存空间记录。{e}"))
    }

    pub fn clear(key: &str) -> Result<(), String> {
        local::clear(key, VALUE).map_err(|e| format!("无法清除空间记录。{e}"))
    }

    fn validate(&self) -> Result<(), String> {
        if self.by_app.is_empty() || !local::valid_time(&self.time) {
            return Err(INVALID.into());
        }
        let mut budget = LIMIT;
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
                budget = budget
                    .checked_sub(path.len() + source.key.len() + 40)
                    .ok_or(TOO_LARGE)?;
                if point.identity.len() != 40
                    || !point.identity.bytes().all(|c| c.is_ascii_hexdigit())
                    || command::local_path(path).is_none()
                    || rules::reference_path(Path::new(path)) != *path
                    || Path::new(path).file_name().is_none()
                {
                    return Err(INVALID.into());
                }
            }
        }
        Ok(())
    }

    fn encode(&self) -> Result<Vec<u8>, String> {
        self.validate()?;
        let mut points = Vec::new();
        for (source, folders) in &self.by_app {
            for (path, point) in folders {
                points.push((
                    source.user,
                    source.view,
                    &source.key,
                    path,
                    &point.identity,
                    point.related,
                    point.bytes,
                ));
            }
        }
        let raw = serde_json::to_vec(&(FORMAT, &self.time, points)).map_err(|_| INVALID)?;
        if raw.len() > LIMIT {
            return Err(TOO_LARGE.into());
        }
        Ok(raw)
    }

    fn decode(raw: &[u8]) -> Result<Self, String> {
        type Row = (bool, u32, String, String, String, bool, u64);
        let (format, time, points): (String, String, Vec<Row>) =
            serde_json::from_slice(raw).map_err(|_| INVALID)?;
        if format != FORMAT {
            return Err(INVALID.into());
        }
        let mut record = Self {
            time,
            by_app: HashMap::new(),
        };
        for (user, view, key, path, identity, related, bytes) in points {
            let source = Source { user, view, key };
            let point = Point {
                identity,
                related,
                bytes,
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
        Ok(record)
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
    let valid = raw(FORMAT, vec![row.clone()]);
    let record = Baseline::decode(&valid).unwrap();
    assert_eq!(record.count(), 1);
    assert_eq!(record.encode().unwrap(), valid);
    assert!(Baseline::decode(&raw("FoxUninstaller/InstallSnapshot/1", vec![row.clone()])).is_err());
    assert!(Baseline::decode(&raw(FORMAT, vec![row.clone(), row.clone()])).is_err());
    for bad in [
        r"\\host\path",
        r"C:\",
        r"e:\apps\..\other",
        r"e:\ads:stream",
    ] {
        let mut bad_row = row.clone();
        bad_row.3 = bad;
        assert!(Baseline::decode(&raw(FORMAT, vec![bad_row])).is_err());
    }
    let (key, _guard) = crate::cleanup::test_settings_key();
    local::write(&key, VALUE, &valid).unwrap();
    assert!(Baseline::load(&key).is_err());
    assert_eq!(local::read(&key, VALUE, LIMIT).unwrap(), Some(valid));
    Baseline::clear(&key).unwrap();
}
