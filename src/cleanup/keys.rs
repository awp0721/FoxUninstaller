//! Only rename explicitly reviewed registry keys. Never follow registry symbolic links.
use super::{KeyPath, Stamp, is_isolated, rules};
use crate::{registry, wide};
use std::{
    io,
    ptr::{null, null_mut},
};
use windows_sys::Win32::{
    Foundation::{ERROR_FILE_NOT_FOUND, ERROR_NO_MORE_ITEMS, ERROR_SUCCESS, FILETIME},
    Storage::FileSystem::DELETE,
    System::Registry::*,
};

const MARKER: &str = "FoxUninstaller.RecoveryId";
const HIDDEN: &str = "SystemComponent";
fn result(rc: u32) -> io::Result<()> {
    if rc == ERROR_SUCCESS {
        Ok(())
    } else {
        Err(io::Error::from_raw_os_error(rc as i32))
    }
}
fn invalid() -> io::Error {
    io::Error::other("注册表项的标识或内容发生变化，已跳过。")
}

struct Key(HKEY);
impl Drop for Key {
    fn drop(&mut self) {
        unsafe {
            RegCloseKey(self.0);
        }
    }
}
impl Key {
    fn child(root: HKEY, name: &str, access: u32, view: u32) -> io::Result<Self> {
        let mut ptr = null_mut();
        result(unsafe {
            RegOpenKeyExW(
                root,
                wide(name).as_ptr(),
                REG_OPTION_OPEN_LINK,
                access | view,
                &mut ptr,
            )
        })?;
        let k = Self(ptr);
        let mut kind = 0;
        let rc = unsafe {
            RegQueryValueExW(
                k.0,
                wide("SymbolicLinkValue").as_ptr(),
                null_mut(),
                &mut kind,
                null_mut(),
                null_mut(),
            )
        };
        if rc != ERROR_FILE_NOT_FOUND {
            result(rc)?;
            if kind == REG_LINK {
                return Err(invalid());
            }
        }
        Ok(k)
    }
    fn open(k: &KeyPath, access: u32) -> io::Result<Self> {
        let mut parent = None;
        let mut segments = k.path.split('\\').peekable();
        while let Some(part) = segments.next() {
            let root = parent
                .as_ref()
                .map_or_else(|| registry::hive(k.user), |p: &Self| p.0);
            let rights = if segments.peek().is_some() {
                KEY_READ
            } else {
                access
            };
            parent = Some(Self::child(root, part, rights, k.view)?);
        }
        parent.ok_or_else(invalid)
    }
    fn value(&self, name: &str) -> io::Result<Option<(u32, Vec<u8>)>> {
        let (mut kind, mut len) = (0, 256u32);
        let mut data = vec![0u8; len as usize];
        let rc = unsafe {
            RegQueryValueExW(
                self.0,
                wide(name).as_ptr(),
                null_mut(),
                &mut kind,
                data.as_mut_ptr(),
                &mut len,
            )
        };
        if rc == ERROR_FILE_NOT_FOUND {
            return Ok(None);
        }
        result(rc)?;
        data.truncate(len as usize);
        Ok(Some((kind, data)))
    }
    fn set(&self, name: &str, kind: u32, data: &[u8]) -> io::Result<()> {
        result(unsafe {
            RegSetValueExW(
                self.0,
                wide(name).as_ptr(),
                0,
                kind,
                data.as_ptr(),
                data.len() as u32,
            )
        })
    }
    fn remove(&self, name: &str) -> io::Result<()> {
        let rc = unsafe { RegDeleteValueW(self.0, wide(name).as_ptr()) };
        if rc == ERROR_FILE_NOT_FOUND {
            Ok(())
        } else {
            result(rc)
        }
    }
    fn rename(&self, new_name: &str) -> io::Result<()> {
        result(unsafe { RegRenameKey(self.0, null(), wide(new_name).as_ptr()) })
    }
    fn stamp(&self, registration: bool) -> io::Result<Stamp> {
        if self.value(MARKER)?.is_some() {
            return Err(invalid());
        }
        let identity = if !registration {
            "prefs"
        } else {
            match self.value(HIDDEN)? {
                None => "absent",
                Some((REG_DWORD, v)) if v == [0, 0, 0, 0] => "zero",
                _ => return Err(invalid()),
            }
        };
        let mut ft = FILETIME::default();
        result(unsafe {
            RegQueryInfoKeyW(
                self.0,
                null_mut(),
                null_mut(),
                null(),
                null_mut(),
                null_mut(),
                null_mut(),
                null_mut(),
                null_mut(),
                null_mut(),
                null_mut(),
                &mut ft,
            )
        })?;
        Ok(Stamp {
            identity: identity.to_owned(),
            revision: ((ft.dwHighDateTime as u64) << 32) | ft.dwLowDateTime as u64,
        })
    }
    fn verified(&self, id: &str) -> io::Result<()> {
        if self.value(MARKER)? == Some((REG_BINARY, id.as_bytes().to_vec())) {
            Ok(())
        } else {
            Err(invalid())
        }
    }
}

impl KeyPath {
    fn leaf(&self) -> io::Result<&str> {
        self.path
            .rsplit_once('\\')
            .map(|(_, s)| s)
            .ok_or_else(invalid)
    }
    fn sibling(&self, id: &str) -> io::Result<Self> {
        if !is_isolated(id) || !rules::valid_key(self) {
            return Err(invalid());
        }
        let (base, _) = self.path.rsplit_once('\\').ok_or_else(invalid)?;
        Ok(Self {
            path: format!(r"{base}\{id}"),
            ..self.clone()
        })
    }
}

pub fn inspect(k: &KeyPath) -> io::Result<Stamp> {
    if !rules::valid_key(k) {
        return Err(invalid());
    }
    Key::open(k, KEY_READ)?.stamp(k.registration)
}
pub fn isolate(k: &KeyPath, id: &str, expected: &Stamp) -> io::Result<()> {
    k.sibling(id)?;
    let key = Key::open(k, KEY_READ | KEY_WRITE | DELETE)?;
    if key.stamp(k.registration)? != *expected {
        return Err(invalid());
    }
    key.set(MARKER, REG_BINARY, id.as_bytes())?;
    if let Err(e) = key.rename(id) {
        let _ = key.remove(MARKER);
        return Err(e);
    }
    if k.registration
        && let Err(e) = key.set(HIDDEN, REG_DWORD, &1u32.to_le_bytes())
    {
        if key.rename(k.leaf()?).is_ok() {
            let _ = key.remove(MARKER);
        }
        return Err(e);
    }
    Ok(())
}
pub fn restore(k: &KeyPath, id: &str, expected: &Stamp) -> io::Result<()> {
    let from = k.sibling(id)?;
    let key = Key::open(&from, KEY_READ | KEY_WRITE | DELETE)?;
    key.verified(id)?;
    if k.registration && !matches!(expected.identity.as_str(), "zero" | "absent") {
        return Err(invalid());
    }
    // RegRenameKey fails on a name collision. Leave the original backup intact on conflict.
    key.rename(k.leaf()?)?;
    if k.registration {
        let visible = if expected.identity == "zero" {
            key.set(HIDDEN, REG_DWORD, &0u32.to_le_bytes())
        } else {
            key.remove(HIDDEN)
        };
        if let Err(e) = visible {
            let _ = key.rename(id);
            return Err(e);
        }
    }
    key.remove(MARKER)
}

fn delete_children(key: &Key, view: u32, depth: usize) -> io::Result<()> {
    if depth > 128 {
        return Err(invalid());
    }
    // Delete through a verified parent handle, so links cannot redirect traversal.
    loop {
        let mut name = [0u16; 512];
        let mut len = name.len() as u32;
        let rc = unsafe {
            RegEnumKeyExW(
                key.0,
                0,
                name.as_mut_ptr(),
                &mut len,
                null_mut(),
                null_mut(),
                null_mut(),
                null_mut(),
            )
        };
        if rc == ERROR_NO_MORE_ITEMS {
            return Ok(());
        }
        result(rc)?;
        let part = String::from_utf16(&name[..len as usize]).map_err(|_| invalid())?;
        if part.is_empty() || part.contains(['\\', '\0']) {
            return Err(invalid());
        }
        let child = Key::child(key.0, &part, KEY_READ | KEY_WRITE | DELETE, view)?;
        delete_children(&child, view, depth + 1)?;
        result(unsafe { RegDeleteKeyExW(key.0, wide(&part).as_ptr(), view, 0) })?;
    }
}
pub fn purge(k: &KeyPath, id: &str) -> io::Result<()> {
    let from = k.sibling(id)?;
    let (base, _) = from.path.rsplit_once('\\').ok_or_else(invalid)?;
    let parent = Key::open(
        &KeyPath {
            path: base.into(),
            ..from.clone()
        },
        KEY_READ | KEY_WRITE,
    )?;
    let key = Key::child(parent.0, id, KEY_READ | KEY_WRITE | DELETE, k.view)?;
    key.verified(id)?;
    delete_children(&key, k.view, 0)?;
    key.verified(id)?;
    result(unsafe { RegDeleteKeyExW(parent.0, wide(id).as_ptr(), k.view, 0) })
}

pub fn backup_exists(k: &KeyPath, id: &str) -> io::Result<()> {
    Key::open(&k.sibling(id)?, KEY_READ)?.verified(id)
}
