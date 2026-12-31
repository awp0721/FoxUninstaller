//! A single account-encrypted value makes completing an interval atomic.
//! The installation-comparison list and the recovery vault are independent.
use super::*;
use std::io;

const VALUE: &str = "InstallTracking1";
const LIMIT: usize = 8 * 1024 * 1024;
const BAD: &str = "安装追踪记录无效或无法解密。已停止使用该记录。";
pub(super) const STALE: &str = "另一窗口已更改安装追踪，请重新打开。";
const FULL: &str =
    "追踪记录超过容量上限。未覆盖原记录，可取消本次追踪，或在保留所需明细后清除旧档案。";

type RawRow = (String, String, String, String);
type RawSnapshot = (String, Vec<RawRow>, BTreeSet<String>);
type RawChange = (String, String, String, String, String, String, String);
type RawSession = (
    String,
    String,
    String,
    String,
    String,
    Vec<String>,
    Vec<RawChange>,
);
type Format = (u32, Option<RawSnapshot>, Vec<RawSession>);

fn encode(book: &Book) -> Result<Vec<u8>, String> {
    let pending = book.pending.as_ref().map(|s| {
        (
            &s.time,
            s.rows
                .values()
                .map(|v| (&v.kind, &v.address, &v.stamp, &v.summary))
                .collect::<Vec<_>>(),
            &s.gaps,
        )
    });
    let history = book
        .history
        .iter()
        .map(|s| {
            let rows = s
                .changes
                .iter()
                .map(|c| {
                    (
                        &c.kind, &c.address, &c.state, &c.before, &c.after, &c.proof, &c.basis,
                    )
                })
                .collect::<Vec<_>>();
            (
                &s.start,
                &s.end,
                &s.name,
                &s.owner,
                &s.decision,
                &s.issues,
                rows,
            )
        })
        .collect::<Vec<_>>();
    let bytes = serde_json::to_vec(&(1, pending, history)).map_err(|_| BAD)?;
    if bytes.len() > LIMIT - 8192 {
        return Err(FULL.into());
    }
    local::protect(bytes, true, LIMIT as u64).map_err(|e| format!("无法加密安装追踪记录。{e}"))
}

fn decode(raw: Vec<u8>) -> Option<Book> {
    let revision = Some(local::sha256(&raw).ok()?);
    let bytes = local::protect(raw, false, LIMIT as u64).ok()?;
    let (1, pending, sessions) = serde_json::from_slice::<Format>(&bytes).ok()? else {
        return None;
    };
    if sessions.len() > MAX_HISTORY {
        return None;
    }
    let pending = if let Some((time, rows, gaps)) = pending {
        if !local::valid_time(&time) || rows.is_empty() || rows.len() > MAX_ROWS {
            return None;
        }
        let mut s = Snapshot {
            time,
            gaps,
            ..Snapshot::default()
        };
        for (kind, address, stamp, summary) in rows {
            if !rules::clean_text(&address)
                || !stamp.is_empty() && !super::super::digest(&stamp)
                || s.rows
                    .insert(
                        address.to_lowercase(),
                        Row {
                            kind,
                            address,
                            stamp,
                            summary,
                        },
                    )
                    .is_some()
            {
                return None;
            }
        }
        Some(s)
    } else {
        None
    };
    let mut history = Vec::new();
    for (start, end, name, owner, decision, issues, rows) in sessions {
        if !local::valid_time(&start)
            || !local::valid_time(&end)
            || rows.len() > MAX_CHANGES
            || !owner.is_empty() && !super::super::digest(&owner)
        {
            return None;
        }
        let mut seen = BTreeSet::new();
        let mut changes = vec![];
        for (kind, address, state, before, after, proof, basis) in rows {
            if !rules::clean_text(&address)
                || !seen.insert(address.to_lowercase())
                || !matches!(state.as_str(), ADDED | REMOVED | CHANGED | UNKNOWN)
                || (!proof.is_empty()
                    && (state != ADDED || owner.is_empty() || !super::super::digest(&proof)))
            {
                return None;
            }
            changes.push(Change {
                kind,
                address,
                state,
                before,
                after,
                proof,
                basis,
            });
        }
        history.push(Session {
            start,
            end,
            name,
            owner,
            decision,
            issues,
            changes,
        });
    }
    Some(Book {
        pending,
        history,
        revision,
    })
}
fn lock() -> Result<local::WriteLock, String> {
    local::WriteLock::enter(
        r"Local\FoxUninstaller.InstallTracking1",
        "安装追踪正被另一窗口使用。",
    )
    .map_err(|e| e.to_string())
}
fn raw() -> io::Result<Option<Vec<u8>>> {
    local::read(local::KEY, VALUE, LIMIT)
}
pub(crate) fn revision() -> Result<Option<String>, String> {
    raw()
        .map_err(|e| e.to_string())?
        .as_deref()
        .map(local::sha256)
        .transpose()
}
pub(super) fn unchanged(revision: &Option<String>) -> bool {
    if revision.is_none() {
        return matches!(local::read(local::KEY, VALUE, 1), Ok(None));
    }
    raw().is_ok_and(|data| {
        data.as_deref()
            .map(local::sha256)
            .transpose()
            .is_ok_and(|v| &v == revision)
    })
}
pub(super) fn read() -> Result<Book, String> {
    match raw().map_err(|e| format!("无法读取安装追踪。{e}"))? {
        None => Ok(Book::default()),
        Some(bytes) => decode(bytes).ok_or_else(|| BAD.into()),
    }
}
pub(super) fn save(book: &mut Book) -> Result<(), String> {
    save_to(local::KEY, book)
}
fn save_to(key: &str, book: &mut Book) -> Result<(), String> {
    let bytes = encode(book)?;
    let next = local::sha256(&bytes)?;
    let _lock = lock()?;
    let current = local::read(key, VALUE, LIMIT).map_err(|e| e.to_string())?;
    if current.as_deref().map(local::sha256).transpose()? != book.revision {
        return Err(STALE.into());
    }
    local::write(key, VALUE, &bytes).map_err(|e| format!("无法保存安装追踪。{e}"))?;
    book.revision = Some(next);
    Ok(())
}
pub(super) fn clear(expected: &Option<String>) -> Result<(), String> {
    let _lock = lock()?;
    if !unchanged(expected) {
        return Err(STALE.into());
    }
    local::clear(local::KEY, VALUE).map_err(|e| format!("无法清除安装追踪。{e}"))
}

#[cfg(test)]
pub(super) fn test_round_trip(book: &Book) {
    let bytes = encode(book).unwrap();
    println!("encrypted snapshot {} bytes", bytes.len());
    let current = decode(bytes).unwrap();
    assert_eq!(book.pending(), current.pending());
    assert_eq!(book.history.len(), current.history.len());
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn volatile_registry_history_rejects_a_stale_writer() {
        use crate::cleanup::{TestKey, new_id};
        let key = format!(r"Software\FoxFixture{}", new_id().unwrap());
        let _fixture = TestKey::create(key.clone(), &[]);
        let mut first = Book::default();
        let mut s = Snapshot {
            time: local::timestamp(),
            ..Default::default()
        };
        for i in 0..9000 {
            let address = format!(r"E:\Programs\Example\Modules\Part-{i:05}.dll");
            s.rows.insert(
                address.to_lowercase(),
                Row {
                    kind: PROGRAM.into(),
                    address,
                    stamp: fingerprint(i),
                    summary: "程序文件".into(),
                },
            );
        }
        first.pending = Some(s);
        save_to(&key, &mut first).unwrap();
        let data = local::read(&key, VALUE, LIMIT).unwrap().unwrap();
        assert!(data.len() > 1024 * 1024);
        let mut live = decode(data).unwrap();
        assert_eq!(live.pending().unwrap().1, 9000);
        live.pending = None;
        save_to(&key, &mut live).unwrap();
        assert_eq!(save_to(&key, &mut first), Err(STALE.into()));
        assert!(
            decode(local::read(&key, VALUE, LIMIT).unwrap().unwrap())
                .unwrap()
                .pending()
                .is_none()
        );
    }

    #[test]
    fn encrypted_round_trip_rejects_damage_and_duplicate_addresses() {
        let mut s = Snapshot {
            time: local::timestamp(),
            ..Default::default()
        };
        let row = || Row {
            address: "Foo".into(),
            kind: START.into(),
            summary: "启动值".into(),
            stamp: fingerprint("demo"),
        };
        s.rows.insert("foo".into(), row());
        let mut record = Book {
            pending: Some(s),
            ..Default::default()
        };
        let mut data = encode(&record).unwrap();
        assert_eq!(decode(data.clone()).unwrap().pending().unwrap().1, 1);
        let middle = data.len() / 2;
        data[middle] ^= 1;
        assert!(decode(data).is_none());
        record
            .pending
            .as_mut()
            .unwrap()
            .rows
            .insert("foo2".into(), row());
        assert!(decode(encode(&record).unwrap()).is_none());
    }
}
