//! A Run key is shared. Transfer one named value to a non-executable, per-hive
//! backup in a registry transaction. Never rename, delete or recreate the Run key.
use super::transaction::{Change, Transaction};
use super::*;
use crate::{cleanup::deep::verified, local};
use std::path::PathBuf;

pub(in crate::cleanup) const RUN: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
const LIMIT: u32 = 4096;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::cleanup) struct RunValue {
    pub user: bool,
    pub view: u32,
    pub name: String,
}

impl RunValue {
    pub fn valid(&self) -> bool {
        (self.view == KEY_WOW64_64KEY || !self.user && self.view == KEY_WOW64_32KEY)
            && rules::segment(&self.name)
            && !self.name.starts_with(['!', '*'])
    }

    fn key(&self, path: &str) -> KeyPath {
        KeyPath {
            user: self.user,
            view: self.view,
            path: path.into(),
            registration: false,
        }
    }

    pub fn decode(&self, bytes: &[u8]) -> io::Result<(Stamp, PathBuf)> {
        let text = registry::decode_text(REG_SZ, bytes).ok_or_else(invalid)?;
        if !self.valid()
            || bytes.len() > 522
            || bytes.len() != 2 * (text.encode_utf16().count() + 1)
        {
            return Err(invalid());
        }
        let target = verified::run_program(&text).ok_or_else(invalid)?;
        let mut bound = format!("{}\n{}\n{}\n", self.user, self.view, self.name).into_bytes();
        bound.extend_from_slice(bytes);
        Ok((
            Stamp {
                identity: local::sha256(&bound).map_err(io::Error::other)?,
                revision: 0,
            },
            target,
        ))
    }

    fn original(&self, key: &Key) -> io::Result<Vec<u8>> {
        let Some((REG_SZ, bytes)) = key.bounded_value(&self.name, 522)? else {
            return Err(invalid());
        };
        Ok(bytes)
    }

    pub fn inspect(&self) -> io::Result<(Stamp, PathBuf)> {
        let key = Key::open(&self.key(RUN), KEY_QUERY_VALUE)?;
        self.decode(&self.original(&key)?)
    }

    fn transfer(
        &self,
        run: &str,
        archive: &str,
        id: &str,
        stamp: &Stamp,
        change: Change,
    ) -> io::Result<()> {
        if !self.valid() || !is_isolated(id) || !stamp.is_digest() {
            return Err(invalid());
        }
        Transaction::apply(|tx| {
            let backup = tx.key(&self.key(archive), change == Change::Isolate)?;
            match change {
                Change::Isolate => {
                    if backup.bounded_value(id, LIMIT)?.is_some() {
                        return Err(invalid());
                    }
                    let source = tx.key(&self.key(run), false)?;
                    let bytes = self.original(&source)?;
                    if self.decode(&bytes)?.0 != *stamp {
                        return Err(invalid());
                    }
                    let mut saved = id.as_bytes().to_vec();
                    saved.extend_from_slice(&bytes);
                    backup.set(id, REG_BINARY, &local::protect(saved, true, LIMIT as u64)?)?;
                    // A disappeared value is a conflict, not a successful isolation.
                    result(unsafe { RegDeleteValueW(source.0, wide(&self.name).as_ptr()) })
                }
                Change::Restore | Change::Purge => {
                    let Some((REG_BINARY, saved)) = backup.bounded_value(id, LIMIT)? else {
                        return Err(invalid());
                    };
                    let raw = local::protect(saved, false, LIMIT as u64)?;
                    let bytes = raw.strip_prefix(id.as_bytes()).ok_or_else(invalid)?;
                    if self.decode(bytes)?.0 != *stamp {
                        return Err(invalid());
                    }
                    if change == Change::Restore {
                        let dest = tx.key(&self.key(run), false)?;
                        if dest.bounded_value(&self.name, LIMIT)?.is_some() {
                            return Err(io::ErrorKind::AlreadyExists.into());
                        }
                        dest.set(&self.name, REG_SZ, bytes)?;
                    }
                    result(unsafe { RegDeleteValueW(backup.0, wide(id).as_ptr()) })
                }
            }
        })
    }

    pub fn isolate(&self, id: &str, stamp: &Stamp) -> io::Result<()> {
        self.transfer(RUN, local::KEY, id, stamp, Change::Isolate)
    }
    pub fn finish(&self, id: &str, stamp: &Stamp, purge: bool) -> io::Result<()> {
        self.transfer(
            RUN,
            local::KEY,
            id,
            stamp,
            if purge {
                Change::Purge
            } else {
                Change::Restore
            },
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cleanup::{TestKey, new_id, test_settings_key};

    fn value() -> RunValue {
        RunValue {
            user: true,
            view: KEY_WOW64_64KEY,
            name: "Harbor Mail".into(),
        }
    }

    #[test]
    fn single_value_transfer_is_atomic_reversible_and_preserves_siblings() {
        let (base, _root) = test_settings_key();
        let run = format!(r"{base}\MockStartup");
        let backup = format!(r"{base}\MockRecovery");
        let raw = r#""C:\Apps\Harbor Mail\HarborMail.exe" --autostart"#;
        let _src = TestKey::create(
            run.clone(),
            &[("Harbor Mail", raw.into()), ("Calendar", "other".into())],
        );
        let _dest = TestKey::create(backup.clone(), &[]);
        let v = value();
        let read = |path: &str| Key::open(&v.key(path), KEY_READ | KEY_WRITE).unwrap();
        let data = v.original(&read(&run)).unwrap();
        let (stamp, _) = v.decode(&data).unwrap();
        let id = new_id().unwrap();
        let change = |op| v.transfer(&run, &backup, &id, &stamp, op);
        let sibling = read(&run).value("Calendar").unwrap().unwrap();
        change(Change::Isolate).unwrap();
        assert_eq!(read(&run).value(&v.name).unwrap(), None);
        assert_eq!(read(&run).value("Calendar").unwrap(), Some(sibling.clone()));
        let encrypted = read(&backup).bounded_value(&id, LIMIT).unwrap().unwrap();
        assert_eq!(encrypted.0, REG_BINARY);
        assert!(!encrypted.1.windows(data.len()).any(|window| window == data));
        read(&run).set(&v.name, REG_SZ, &sibling.1).unwrap();
        assert_eq!(
            change(Change::Restore).unwrap_err().kind(),
            io::ErrorKind::AlreadyExists
        );
        assert_eq!(read(&run).value(&v.name).unwrap(), Some(sibling.clone()));
        read(&run).remove(&v.name).unwrap();
        change(Change::Restore).unwrap();
        assert_eq!(v.original(&read(&run)).unwrap(), data);
        assert!(read(&backup).value(&id).unwrap().is_none());
        change(Change::Isolate).unwrap();
        read(&backup).set(&id, REG_BINARY, b"changed").unwrap();
        assert!(change(Change::Restore).is_err() && change(Change::Purge).is_err());
        read(&backup).set(&id, REG_BINARY, &encrypted.1).unwrap();
        read(&run).set(&v.name, REG_SZ, &sibling.1).unwrap();
        change(Change::Purge).unwrap();
        assert_eq!(read(&run).value("Calendar").unwrap(), Some(sibling.clone()));
        assert_eq!(read(&run).value(&v.name).unwrap(), Some(sibling));
        assert!(change(Change::Isolate).is_err());
        assert!(read(&backup).value(&id).unwrap().is_none());
    }

    #[test]
    fn interrupted_transaction_does_not_publish_partial_writes() {
        let (base, _root) = test_settings_key();
        let path = value().key(&base);
        let err = Transaction::apply(|tx| {
            tx.key(&path, false)?.set("NeverCommit", REG_BINARY, &[1])?;
            Err(io::Error::other("simulated failure"))
        })
        .unwrap_err();
        assert_eq!(err.to_string(), "simulated failure");
        assert!(
            Key::open(&path, KEY_READ)
                .unwrap()
                .value("NeverCommit")
                .unwrap()
                .is_none()
        );
    }
}
