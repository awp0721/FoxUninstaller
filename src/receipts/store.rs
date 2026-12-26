//! A bounded DPAPI-protected history in a separate HKCU value. No directory
//! walk or history access at startup. Keep the recovery journal independent.
use super::{Applied, Kind, Line, Receipt, State};
use crate::{cleanup, local};
use std::{
    collections::{HashMap, HashSet},
    io,
    ptr::null,
};
use windows_sys::{
    Win32::{
        Foundation::{CloseHandle, HANDLE, WAIT_ABANDONED, WAIT_OBJECT_0},
        System::Threading::{CreateMutexW, ReleaseMutex, WaitForSingleObject},
    },
    core::w,
};

const VALUE: &str = "UninstallReceipts";
const FORMAT: &str = "FoxUninstaller/Receipts/1";
const LIMIT: usize = 1024 * 1024;
const MAX_COUNT: usize = 20;
// Position in each table is the on-disk tag. Append only.
const KINDS: &[Kind] = &[Kind::Single, Kind::Batch, Kind::Force, Kind::Rescan];
const STATES: &[State] = &[
    State::Removed,
    State::Unverified,
    State::Failed,
    State::Skipped,
    State::Kept,
    State::Isolated,
    State::Restored,
    State::Purged,
    State::Info,
];

fn invalid() -> io::Error {
    io::Error::other("卸载回执已损坏、格式不受支持或不属于当前用户。")
}

fn pack(history: &[Receipt]) -> io::Result<Vec<u8>> {
    let rows: Vec<_> = history
        .iter()
        .map(|r| {
            let lines: Vec<_> = r
                .lines
                .iter()
                .map(|l| {
                    (
                        STATES.iter().position(|s| *s == l.state),
                        &l.label,
                        &l.detail,
                        &l.link,
                    )
                })
                .collect();
            (
                KINDS.iter().position(|k| *k == r.kind),
                &r.date,
                &r.title,
                lines,
            )
        })
        .collect();
    serde_json::to_vec(&(FORMAT, rows)).map_err(|_| invalid())
}

fn unpack(bytes: &[u8]) -> io::Result<Vec<Receipt>> {
    type Row = (usize, String, String, Option<String>);
    type Item = (usize, String, String, Vec<Row>);
    let (tag, rows): (String, Vec<Item>) = serde_json::from_slice(bytes).map_err(|_| invalid())?;
    if tag != FORMAT || rows.len() > MAX_COUNT {
        return Err(invalid());
    }
    let mut seen = HashSet::new();
    let mut history = Vec::new();
    for (kind, date, title, rows) in rows {
        if title.is_empty()
            || title.contains(['\r', '\n', '\0'])
            || !local::valid_time(&date)
            || rows.is_empty()
        {
            return Err(invalid());
        }
        let mut lines = Vec::new();
        for (tag, label, detail, link) in rows {
            let state = *STATES.get(tag).ok_or_else(invalid)?;
            if label.is_empty()
                || label.contains(['\r', '\n', '\0'])
                || detail.contains('\0')
                || (state == State::Isolated) != link.is_some()
                || link
                    .as_ref()
                    .is_some_and(|id| !cleanup::is_isolated(id) || !seen.insert(id.clone()))
            {
                return Err(invalid());
            }
            lines.push(Line {
                state,
                label,
                detail,
                link,
            });
        }
        history.push(Receipt {
            kind: *KINDS.get(kind).ok_or_else(invalid)?,
            date,
            title,
            lines,
        });
    }
    Ok(history)
}

// Serialize the read-modify-write cycle across portable copies in this session.
// The brief lock never wraps a dialog, uninstaller or filesystem operation.
struct Guard(HANDLE);
impl Guard {
    fn enter() -> io::Result<Self> {
        unsafe {
            let h = CreateMutexW(null(), 0, w!("Local\\FoxUninstaller.Receipts.1"));
            if h.is_null() {
                return Err(io::Error::last_os_error());
            }
            if !matches!(WaitForSingleObject(h, 2500), WAIT_OBJECT_0 | WAIT_ABANDONED) {
                CloseHandle(h);
                return Err(io::Error::other("卸载回执正在使用中，请稍后重试。"));
            }
            Ok(Self(h))
        }
    }
}
impl Drop for Guard {
    fn drop(&mut self) {
        unsafe {
            ReleaseMutex(self.0);
            CloseHandle(self.0);
        }
    }
}

#[derive(Default, Clone)]
pub struct Store {
    // All test paths, including the UI worker, are confined to a private
    // per-test volatile key. Lazily create it only for history tests.
    #[cfg(test)]
    fixture: std::sync::Arc<std::sync::OnceLock<(String, cleanup::TestKey)>>,
}

impl Store {
    fn key(&self) -> &str {
        #[cfg(test)]
        {
            &self.fixture.get_or_init(cleanup::test_settings_key).0
        }
        #[cfg(not(test))]
        {
            local::KEY
        }
    }

    pub fn read(&self) -> io::Result<Vec<Receipt>> {
        let Some(bytes) = local::read(self.key(), VALUE, LIMIT)? else {
            return Ok(Vec::new());
        };
        let raw = local::protect(bytes, false, LIMIT as u64).map_err(|_| invalid())?;
        unpack(&raw)
    }

    fn write(&self, history: &mut Vec<Receipt>) -> io::Result<()> {
        history.truncate(MAX_COUNT);
        loop {
            let raw = pack(history)?;
            if raw.len() <= LIMIT - 4096 {
                // Preserve the previous value on any validation or DPAPI failure.
                if unpack(&raw)? != *history {
                    return Err(invalid());
                }
                let sealed = local::protect(raw, true, LIMIT as u64)?;
                return local::write(self.key(), VALUE, &sealed);
            }
            if history.len() <= 1 {
                return Err(io::Error::other("单次回执过大，本次仅供查看。"));
            }
            history.pop();
        }
    }

    pub fn append(&self, receipt: &Receipt) -> io::Result<Vec<Receipt>> {
        let _guard = Guard::enter()?;
        let mut history = self.read()?;
        history.insert(0, receipt.clone());
        self.write(&mut history)?;
        Ok(history)
    }

    pub fn resolve(&self, report: &cleanup::Report, purge: bool) -> io::Result<()> {
        let done: HashMap<_, _> = report
            .rows
            .iter()
            .filter_map(|op| match &op.result {
                Applied::Done(id) => Some((id.as_str(), op.path.as_str())),
                _ => None,
            })
            .collect();
        if done.is_empty() {
            return Ok(());
        }
        let _guard = Guard::enter()?;
        let mut history = self.read()?;
        let time = local::timestamp();
        let mut changed = false;
        for receipt in &mut history {
            changed |= receipt.resolve(&done, purge, &time);
        }
        if changed {
            self.write(&mut history)?;
        }
        Ok(())
    }

    pub fn clear(&self) -> io::Result<()> {
        let _guard = Guard::enter()?;
        local::clear(self.key(), VALUE)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(n: usize) -> Receipt {
        let mut r = Receipt::new(Kind::Single, &format!("Fixture {n}"), 1);
        r.push(State::Removed, "示例应用", "Desktop registration removed");
        r
    }

    #[test]
    fn receipts_are_bounded_encrypted_and_independent_of_other_values() {
        let store = Store::default();
        assert!(store.read().unwrap().is_empty());
        local::write(store.key(), "InstallSnapshot", b"fixture").unwrap();
        for n in 0..MAX_COUNT + 3 {
            store.append(&entry(n)).unwrap();
        }
        let history = store.read().unwrap();
        assert_eq!(history.len(), MAX_COUNT);
        assert_eq!(history[0].title, entry(MAX_COUNT + 2).title);
        assert_eq!(history.last().unwrap().title, "Fixture 3");
        let data = local::read(store.key(), VALUE, LIMIT).unwrap().unwrap();
        assert!(!data.windows(7).any(|w| w == b"Fixture"));
        let mut huge = entry(200);
        huge.lines[0].detail = "x".repeat(LIMIT + 1);
        assert!(store.append(&huge).is_err());
        assert_eq!(store.read().unwrap(), history);
        let mut damaged = data;
        damaged.pop();
        local::write(store.key(), VALUE, &damaged).unwrap();
        assert!(store.read().is_err() && store.append(&entry(0)).is_err());
        assert_eq!(
            local::read(store.key(), VALUE, LIMIT).unwrap().unwrap(),
            damaged
        );
        store.clear().unwrap();
        assert!(store.read().unwrap().is_empty());
        assert_eq!(
            local::read(store.key(), "InstallSnapshot", 64)
                .unwrap()
                .unwrap(),
            b"fixture"
        );
    }

    #[test]
    fn foreign_data_duplicate_ids_and_false_links_are_rejected() {
        let mut r = entry(1);
        r.lines[0].link = Some(".FoxUndo-12345678901234567890123456789012".into());
        assert!(unpack(&pack(&[r.clone()]).unwrap()).is_err());
        r.lines[0].state = State::Isolated;
        assert!(unpack(&pack(&[r.clone(), r.clone()]).unwrap()).is_err());
        r.lines[0].link = Some(r"..\invalid".into());
        assert!(unpack(&pack(&[r]).unwrap()).is_err());
        assert!(unpack(br#"["Other",[]]"#).is_err());
    }

    #[test]
    fn concurrent_history_writers_do_not_overwrite_each_other() {
        let store = Store::default();
        let writers: Vec<_> = (0..4)
            .map(|i| {
                let store = store.clone();
                std::thread::spawn(move || store.append(&entry(i)).unwrap())
            })
            .collect();
        for handle in writers {
            handle.join().unwrap();
        }
        assert_eq!(store.read().unwrap().len(), 4);
    }
}
