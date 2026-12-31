//! Never move a shared registry key. A cache entry's optional publisher
//! and its title share one transaction, digest and encrypted backup.
mod settings;
use super::{
    transaction::{Change, Transaction},
    *,
};
use crate::{
    cleanup::{
        deep::components::{Binding, Slot},
        files,
    },
    local,
};
#[cfg(test)]
mod tests;

const LIMIT: u32 = 16384;
const MAX_VALUE: u32 = 4096;

fn text(bytes: &[u8]) -> io::Result<String> {
    let s = registry::decode_text(REG_SZ, bytes).ok_or_else(invalid)?;
    if bytes.len() != 2 * (s.encode_utf16().count() + 1) {
        return Err(invalid());
    }
    Ok(s)
}

fn parent(path: &KeyPath) -> io::Result<KeyPath> {
    let (base, _) = path.path.rsplit_once('\\').ok_or_else(invalid)?;
    Ok(KeyPath {
        path: base.into(),
        ..path.clone()
    })
}

fn shape(key: &Key, child: Option<&str>, fields: &[&str]) -> io::Result<()> {
    let first = key.name(0, false)?;
    if first.as_deref().map(str::to_ascii_lowercase) != child.map(str::to_ascii_lowercase)
        || child.is_some() && key.name(1, false)?.is_some()
    {
        return Err(invalid());
    }
    for i in 0..=fields.len() {
        let Some(name) = key.name(i as u32, true)? else {
            return Ok(());
        };
        if !fields
            .iter()
            .any(|allowed| name.eq_ignore_ascii_case(allowed))
        {
            return Err(invalid());
        }
    }
    Err(invalid())
}

fn optional_string(key: &Key, name: &str) -> io::Result<Option<String>> {
    match key.bounded_value(name, MAX_VALUE)? {
        Some((REG_SZ, data)) => text(&data).map(Some),
        None => Ok(None),
        _ => Err(invalid()),
    }
}

impl Binding {
    fn value(&self) -> io::Result<(String, u32)> {
        let file = self.file.to_str().ok_or_else(invalid)?;
        Ok(match self.slot {
            Slot::Shared => (file.into(), REG_DWORD),
            Slot::Layers => (file.into(), REG_SZ),
            Slot::Display => (self.title_field(), REG_SZ),
            _ => (String::new(), REG_SZ),
        })
    }

    fn validate_bytes<'a>(&self, data: &'a [u8]) -> io::Result<settings::Contents<'a>> {
        let fields = self.fields(data)?;
        let bytes = fields.primary;
        let file = self.file.to_str().ok_or_else(invalid)?;
        let valid = match self.slot {
            Slot::Layers => settings::safe_layers(&text(bytes)?),
            Slot::Display => self.cache_title(bytes)?,
            Slot::Shared => bytes == [0; 4],
            Slot::Inproc => text(bytes)? == file,
            Slot::Local => {
                let raw = text(bytes)?;
                raw == format!(r#""{file}""#) || !file.contains(char::is_whitespace) && raw == file
            }
            Slot::ProgId | Slot::Application => {
                let raw = text(bytes)?;
                ["%1", "%L"]
                    .iter()
                    .any(|arg| raw == format!(r#""{file}" "{arg}""#))
            }
        };
        if valid { Ok(fields) } else { Err(invalid()) }
    }

    fn original(&self, key: &Key) -> io::Result<Vec<u8>> {
        let (name, ty) = self.value()?;
        let (kind, data) = key.bounded_value(&name, MAX_VALUE)?.ok_or_else(invalid)?;
        if kind != ty {
            return Err(invalid());
        }
        let data = self.with_company(key, data)?;
        self.validate_bytes(&data)?;
        Ok(data)
    }

    // Only a plain one-server class or a single open verb is eligible. Any
    // parameters, delegate, protocol flag, other actions or child keys veto it.
    fn metadata(&self, key: &Key, path: &KeyPath, tx: Option<&Transaction>) -> io::Result<String> {
        let open = |p: &KeyPath| match tx {
            Some(tx) => tx.open(p, KEY_READ, false),
            None => Key::open(p, KEY_READ),
        };
        let product = rules::compact(self.product().ok_or_else(invalid)?);
        let mut fields = Vec::new();
        match self.slot {
            Slot::Shared | Slot::Layers => {}
            Slot::Display => self.cache_layout(key)?,
            Slot::Inproc | Slot::Local => {
                let clsid = open(&parent(path)?)?;
                shape(&clsid, Some(path.leaf()?), &[""])?;
                let label = optional_string(&clsid, "")?.ok_or_else(invalid)?;
                if !rules::clean_text(&label)
                    || !rules::compact(&label)
                        .strip_prefix(&product)
                        .is_some_and(|s| matches!(s, "" | "class" | "com" | "comclass" | "server"))
                {
                    return Err(invalid());
                }
                fields.push(label);
                if self.slot == Slot::Inproc {
                    shape(key, None, &["", "ThreadingModel"])?;
                    if let Some(model) = optional_string(key, "ThreadingModel")? {
                        if !matches!(model.as_str(), "Apartment" | "Both" | "Free" | "Neutral") {
                            return Err(invalid());
                        }
                        fields.push(model);
                    }
                } else {
                    shape(key, None, &[""])?
                }
            }
            Slot::Application | Slot::ProgId => {
                shape(key, None, &[""])?;
                let verb = parent(path)?;
                let shell = parent(&verb)?;
                shape(&open(&verb)?, Some("command"), &[])?;
                shape(&open(&shell)?, Some("open"), &[])?;
                let root = open(&parent(&shell)?)?;
                shape(&root, Some("shell"), &["", "FriendlyAppName"])?;
                for field in ["", "FriendlyAppName"] {
                    if let Some(label) = optional_string(&root, field)? {
                        if !rules::clean_text(&label)
                            || !rules::compact(&label)
                                .strip_prefix(&product)
                                .is_some_and(|s| matches!(s, "" | "file"))
                        {
                            return Err(invalid());
                        }
                        fields.push(format!("{field}={label}"));
                    }
                }
            }
        }
        local::sha256(fields.join("\n").as_bytes()).map_err(io::Error::other)
    }

    fn stamp(&self, meta: &str, data: &[u8]) -> io::Result<Stamp> {
        if !crate::cleanup::digest(meta) {
            return Err(invalid());
        }
        let mut bound =
            format!("{}\n{}\n{}\n{meta}\n", self.user, self.view, self.encode()).into_bytes();
        bound.extend_from_slice(data);
        Ok(Stamp {
            identity: local::sha256(&bound).map_err(io::Error::other)?,
            revision: 0,
        })
    }

    fn inspect_at(&self, path: &KeyPath) -> io::Result<Stamp> {
        if !self.valid() {
            return Err(invalid());
        }
        let key = Key::open(path, KEY_READ)?;
        self.stamp(&self.metadata(&key, path, None)?, &self.original(&key)?)
    }

    pub fn inspect(&self) -> io::Result<Stamp> {
        self.inspect_at(&self.path())
    }

    fn transfer(
        &self,
        path: &KeyPath,
        archive: &str,
        id: &str,
        expected: &Stamp,
        change: Change,
    ) -> io::Result<()> {
        if !self.valid() || !is_isolated(id) || !expected.is_digest() || expected.revision != 0 {
            return Err(invalid());
        }
        let backup_path = KeyPath {
            path: archive.into(),
            ..path.clone()
        };
        let (name, ty) = self.value()?;
        Transaction::apply(|tx| {
            let backup = tx.key(&backup_path, change == Change::Isolate)?;
            if change == Change::Isolate {
                if backup.bounded_value(id, LIMIT)?.is_some() {
                    return Err(invalid());
                }
                let key = tx.open(path, KEY_READ | KEY_SET_VALUE, false)?;
                let data = self.original(&key)?;
                let meta = self.metadata(&key, path, Some(tx))?;
                if self.stamp(&meta, &data)? != *expected {
                    return Err(invalid());
                }
                let mut payload = format!("binding1\n{id}\n{meta}\n").into_bytes();
                payload.extend_from_slice(&data);
                backup.set(
                    id,
                    REG_BINARY,
                    &local::protect(payload, true, LIMIT as u64)?,
                )?;
                result(unsafe { RegDeleteValueW(key.0, wide(&name).as_ptr()) })?;
                if self.paired() {
                    result(unsafe {
                        RegDeleteValueW(key.0, wide(&self.company_field()).as_ptr())
                    })?;
                }
                Ok(())
            } else {
                let Some((REG_BINARY, sealed)) = backup.bounded_value(id, LIMIT)? else {
                    return Err(invalid());
                };
                let payload = local::protect(sealed, false, LIMIT as u64)?;
                let mut parts = payload
                    .strip_prefix(format!("binding1\n{id}\n").as_bytes())
                    .ok_or_else(invalid)?
                    .splitn(2, |b| *b == b'\n');
                let meta = std::str::from_utf8(parts.next().ok_or_else(invalid)?)
                    .map_err(|_| invalid())?;
                let data = parts.next().ok_or_else(invalid)?;
                let fields = self.validate_bytes(data)?;
                if self.stamp(meta, data)? != *expected {
                    return Err(invalid());
                }
                if change == Change::Restore {
                    let key = tx.open(path, KEY_READ | KEY_SET_VALUE, false)?;
                    if key.bounded_value(&name, MAX_VALUE)?.is_some()
                        || self.slot == Slot::Display
                            && key
                                .bounded_value(&self.company_field(), MAX_VALUE)?
                                .is_some()
                    {
                        return Err(io::ErrorKind::AlreadyExists.into());
                    }
                    if self.metadata(&key, path, Some(tx))? != meta {
                        return Err(invalid());
                    }
                    key.set(&name, ty, fields.primary)?;
                    if let Some(company) = fields.company {
                        key.set(&self.company_field(), REG_SZ, company)?;
                    }
                }
                // Permanent cleanup can only remove the encrypted backup.
                result(unsafe { RegDeleteValueW(backup.0, wide(id).as_ptr()) })
            }
        })
    }

    fn change(&self, id: &str, stamp: &Stamp, change: Change) -> io::Result<()> {
        if !self.valid() {
            return Err(invalid());
        }
        if change == Change::Purge {
            return self.transfer(&self.path(), local::KEY, id, stamp, change);
        }
        let _pins = files::pin_missing(&self.file)
            .map_err(|_| io::Error::other("目标文件已出现或无法确认缺失，已保留当前配置。"))?;
        self.unreferenced().map_err(io::Error::other)?;
        let _recheck = files::pin_missing(&self.file)?;
        self.transfer(&self.path(), local::KEY, id, stamp, change)
    }
    pub fn isolate(&self, id: &str, stamp: &Stamp) -> io::Result<()> {
        self.change(id, stamp, Change::Isolate)
    }
    pub fn finish(&self, id: &str, stamp: &Stamp, purge: bool) -> io::Result<()> {
        self.change(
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
