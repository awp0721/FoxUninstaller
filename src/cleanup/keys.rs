//! Rename reviewed keys or transfer a single reviewed value. Never follow registry symbolic links.
mod component;
mod leaf;
pub(super) mod pair;
mod read;
mod startup;
mod transaction;
use super::{KeyPath, Stamp, is_isolated, rules};
use crate::{registry, wide};
pub(super) use leaf::{Values, alias_parts, inspect_leaf};
pub(super) use read::Reader;
pub(super) use startup::{RUN, RunValue};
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
                windows_sys::w!("SymbolicLinkValue"),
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
        // HKCU\Software\Classes is itself a Windows registry link. Address
        // only the documented physical hive for our token, never its link target.
        let classes = r"Software\Classes";
        let (mut parent, path) =
            if k.user && (k.path == classes || k.path.starts_with(r"Software\Classes\")) {
                let sid = super::account::current_sid().ok_or_else(invalid)?;
                let key = Self::child(HKEY_USERS, &format!("{sid}_Classes"), KEY_READ, k.view)
                    .map_err(|_| invalid())?;
                if k.path == classes {
                    return Ok(key);
                }
                (Some(key), &k.path[classes.len() + 1..])
            } else {
                (None, k.path.as_str())
            };
        let mut segments = path.split('\\').peekable();
        while let Some(part) = segments.next() {
            let root = parent
                .as_ref()
                .map_or_else(|| registry::hive(k.user), |p: &Self| p.0);
            let rights = if segments.peek().is_some() {
                KEY_READ
            } else {
                access
            };
            parent = Some(Self::child(root, part, rights, k.physical_view())?);
        }
        parent.ok_or_else(invalid)
    }
    fn value(&self, name: &str) -> io::Result<Option<(u32, Vec<u8>)>> {
        self.bounded_value(name, 256)
    }
    fn bounded_value(&self, name: &str, mut len: u32) -> io::Result<Option<(u32, Vec<u8>)>> {
        let mut kind = 0;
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
        Ok(Stamp {
            identity: identity.to_owned(),
            revision: self.last_write()?,
        })
    }
    fn last_write(&self) -> io::Result<u64> {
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
        Ok(((ft.dwHighDateTime as u64) << 32) | ft.dwLowDateTime as u64)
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
        if !is_isolated(id) || !(rules::valid_key(self) || rules::app_path(self)) {
            return Err(invalid());
        }
        let (base, _) = self.path.rsplit_once('\\').ok_or_else(invalid)?;
        Ok(Self {
            path: format!(r"{base}\{id}"),
            view: self.physical_view(),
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
    let (registry, image) = leaf::split_stamp(k, expected)?;
    let expected = registry.as_ref();
    let key = Key::open(k, KEY_READ | KEY_WRITE | DELETE)?;
    let mut actual = key.stamp(k.registration)?;
    let _pin = if expected.is_digest() && rules::valid_leaf(k) {
        let (digest, values) = key.leaf_values(true)?;
        actual.identity = digest;
        if rules::app_path(k) {
            // New transfers must include file evidence, even for a missing EXE.
            let id = image.ok_or_else(invalid)?;
            Some(super::deep::verified::pin_alias(k, &values, Some(id)).ok_or_else(invalid)?)
        } else {
            None
        }
    } else if rules::app_path(k) {
        return Err(invalid());
    } else {
        None
    };
    if actual != *expected {
        return Err(invalid());
    }
    key.set(MARKER, REG_BINARY, id.as_bytes())?;
    let rename = || {
        if expected.is_digest() {
            key.matches_leaf(expected)?;
        }
        key.verified(id)?;
        key.rename(id)
    };
    if let Err(e) = rename() {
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
pub fn restore(k: &KeyPath, id: &str, expected: &Stamp, product: Option<&str>) -> io::Result<()> {
    let from = k.sibling(id)?;
    let (registry, image) = leaf::split_stamp(k, expected)?;
    let expected = registry.as_ref();
    let key = Key::open(&from, KEY_READ | KEY_WRITE | DELETE)?;
    key.verified(id)?;
    if expected.is_digest() || rules::app_path(k) {
        key.matches_leaf(expected)?;
    }
    if k.registration && !matches!(expected.identity.as_str(), "zero" | "absent") {
        return Err(invalid());
    }
    let _pin = if rules::app_path(k) {
        let name = product.ok_or_else(invalid)?;
        let (digest, values) = key.leaf_values(false)?;
        if digest != expected.identity {
            return Err(invalid());
        }
        let pin = super::deep::verified::pin_alias(k, &values, image).ok_or_else(|| {
            io::Error::other("应用路径的原程序已变化或无法确认身份，已保留备份。")
        })?;
        let require_owner = image.is_none() && pin.id != "missing";
        if !super::deep::verified::restore_alias(k, name, &values, require_owner)
            || !super::deep::verified::unshadowed(k.user, k.leaf()?)
        {
            return Err(io::Error::other(
                "启动名称或程序路径已有其他使用者，或无法核实登记，已保留备份。",
            ));
        }
        if pin.id == "missing"
            && super::deep::verified::pin_alias(k, &values, Some("missing")).is_none()
        {
            return Err(invalid());
        }
        key.verified(id)?;
        key.matches_leaf(expected)?;
        Some(pin)
    } else {
        None
    };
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
pub fn purge(k: &KeyPath, id: &str, expected: &Stamp) -> io::Result<()> {
    let from = k.sibling(id)?;
    // Purging an isolated alias only checks its backup, never the live file.
    let (registry, _) = leaf::split_stamp(k, expected)?;
    let expected = registry.as_ref();
    let (base, _) = from.path.rsplit_once('\\').ok_or_else(invalid)?;
    let parent = Key::open(
        &KeyPath {
            path: base.into(),
            ..from.clone()
        },
        KEY_READ | KEY_WRITE,
    )?;
    let key = Key::child(parent.0, id, KEY_READ | KEY_WRITE | DELETE, from.view)?;
    key.verified(id)?;
    if expected.is_digest() || rules::app_path(k) {
        // RegDeleteKeyEx also refuses a child created after this check.
        key.matches_leaf(expected)?;
    } else {
        delete_children(&key, from.view, 0)?;
    }
    key.verified(id)?;
    result(unsafe { RegDeleteKeyExW(parent.0, wide(id).as_ptr(), from.view, 0) })
}

pub fn backup_exists(k: &KeyPath, id: &str) -> io::Result<()> {
    Key::open(&k.sibling(id)?, KEY_READ)?.verified(id)
}
