//! Read only the documented uninstall registrations; do not use Win32_Product.
use crate::{
    catalog::{Entry, Item, Source, display_date},
    command::local_path,
    wide,
};
use std::{collections::HashSet, ptr::null_mut};
use windows_sys::Win32::{
    Foundation::{ERROR_FILE_NOT_FOUND, ERROR_NO_MORE_ITEMS, ERROR_SUCCESS},
    System::{Environment::ExpandEnvironmentStringsW, Registry::*},
};

pub(crate) const ROOT: &str = r"SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall";
struct Key(HKEY);
impl Drop for Key {
    fn drop(&mut self) {
        unsafe {
            RegCloseKey(self.0);
        }
    }
}

impl Key {
    fn open(root: HKEY, path: &str, view: u32) -> Result<Self, u32> {
        let mut key = null_mut();
        let rc = unsafe { RegOpenKeyExW(root, wide(path).as_ptr(), 0, KEY_READ | view, &mut key) };
        if rc == ERROR_SUCCESS {
            Ok(Self(key))
        } else {
            Err(rc)
        }
    }

    fn bytes(&self, name: &str) -> Option<(u32, Vec<u8>)> {
        let name = wide(name);
        let (mut kind, mut len) = (0, 0);
        unsafe {
            if RegQueryValueExW(
                self.0,
                name.as_ptr(),
                null_mut(),
                &mut kind,
                null_mut(),
                &mut len,
            ) != ERROR_SUCCESS
                || len == 0
                || len > 131072
            {
                return None;
            }
            let mut bytes = vec![0u8; len as usize];
            if RegQueryValueExW(
                self.0,
                name.as_ptr(),
                null_mut(),
                &mut kind,
                bytes.as_mut_ptr(),
                &mut len,
            ) != ERROR_SUCCESS
            {
                return None;
            }
            bytes.truncate(len as usize);
            Some((kind, bytes))
        }
    }

    fn text(&self, name: &str) -> String {
        self.bytes(name)
            .and_then(|(kind, bytes)| {
                if !matches!(kind, REG_EXPAND_SZ | REG_SZ) || bytes.len() % 2 != 0 {
                    return None;
                }
                let mut units: Vec<u16> = bytes
                    .as_chunks::<2>()
                    .0
                    .iter()
                    .map(|p| u16::from_le_bytes([p[0], p[1]]))
                    .collect();
                while units.last() == Some(&0) {
                    units.pop();
                }
                if units.contains(&0) {
                    return None;
                }
                if kind == REG_EXPAND_SZ {
                    units.push(0);
                    let len = unsafe { ExpandEnvironmentStringsW(units.as_ptr(), null_mut(), 0) };
                    if !(1..=32768).contains(&len) {
                        return None;
                    }
                    let mut target = vec![0u16; len as usize];
                    let count = unsafe {
                        ExpandEnvironmentStringsW(units.as_ptr(), target.as_mut_ptr(), len)
                    };
                    if count == 0 || count > len {
                        return None;
                    }
                    target.truncate((count - 1) as usize);
                    units = target;
                }
                String::from_utf16(&units).ok()
            })
            .unwrap_or_default()
            .trim()
            .to_owned()
    }

    fn number(&self, name: &str) -> Option<u64> {
        let (kind, bytes) = self.bytes(name)?;
        match kind {
            REG_DWORD => Some(u32::from_le_bytes(bytes.try_into().ok()?) as u64),
            REG_QWORD => Some(u64::from_le_bytes(bytes.try_into().ok()?)),
            REG_SZ => self.text(name).parse().ok(),
            _ => None,
        }
    }

    fn read(&self, source: Source) -> Option<Entry> {
        let name = self.text("DisplayName");
        if name.is_empty() {
            return None;
        }
        let release = self.text("ReleaseType").to_lowercase();
        let component = self.number("SystemComponent") == Some(1)
            || self.number("NoRemove") == Some(1)
            || !self.text("ParentKeyName").is_empty()
            || matches!(
                release.as_str(),
                "update" | "security update" | "hotfix" | "update rollup" | "service pack"
            );
        let location = local_path(self.text("InstallLocation").trim_matches('"'));
        Some(Entry {
            source,
            name,
            location,
            component,
            publisher: self.text("Publisher"),
            version: self.text("DisplayVersion"),
            kib: self
                .number("EstimatedSize")
                .filter(|&n| n > 0 && n != u32::MAX as u64),
            date: display_date(&self.text("InstallDate")),
            command: self.text("UninstallString"),
            installer: self.number("WindowsInstaller") == Some(1),
            icon: self.text("DisplayIcon"),
        })
    }
}

pub(crate) fn hive(user: bool) -> HKEY {
    if user {
        HKEY_CURRENT_USER
    } else {
        HKEY_LOCAL_MACHINE
    }
}

/// Revalidate the record at confirmation time, including if an app updated in the background.
pub fn unchanged(entry: &Entry) -> bool {
    let source = &entry.source;
    let Ok(key) = Key::open(
        hive(source.user),
        &format!(r"{ROOT}\{}", source.key),
        source.view,
    ) else {
        return false;
    };
    key.read(source.clone()).as_ref() == Some(entry)
}

/// Only a definite "not found" permits automatic post-uninstall cleanup.
pub fn absent(source: &Source) -> bool {
    matches!(
        Key::open(
            hive(source.user),
            &format!(r"{ROOT}\{}", source.key),
            source.view
        ),
        Err(ERROR_FILE_NOT_FOUND | windows_sys::Win32::Foundation::ERROR_PATH_NOT_FOUND)
    )
}
pub struct Snapshot {
    pub items: Vec<Item>,
    pub skipped: usize,
}

pub fn enumerate() -> Snapshot {
    let mut scan = Snapshot {
        items: Vec::new(),
        skipped: 0,
    };
    let mut seen = HashSet::new();
    for user in [true, false] {
        for view in [KEY_WOW64_64KEY, KEY_WOW64_32KEY] {
            let root = match Key::open(hive(user), ROOT, view) {
                Ok(k) => k,
                Err(ERROR_FILE_NOT_FOUND) => continue,
                Err(_) => {
                    scan.skipped += 1;
                    continue;
                }
            };
            for idx in 0..100_000u32 {
                let mut name = [0u16; 512];
                let mut len = name.len() as u32;
                let rc = unsafe {
                    RegEnumKeyExW(
                        root.0,
                        idx,
                        name.as_mut_ptr(),
                        &mut len,
                        null_mut(),
                        null_mut(),
                        null_mut(),
                        null_mut(),
                    )
                };
                if rc == ERROR_NO_MORE_ITEMS {
                    break;
                }
                if rc != ERROR_SUCCESS {
                    scan.skipped += 1;
                    break;
                }
                let Ok(key) = String::from_utf16(&name[..len as usize]) else {
                    scan.skipped += 1;
                    continue;
                };
                if crate::cleanup::is_isolated(&key) {
                    continue;
                }
                let Ok(sub) = Key::open(root.0, &key, view) else {
                    scan.skipped += 1;
                    continue;
                };
                let Some(entry) = sub.read(Source { user, view, key }) else {
                    continue;
                };
                // HKCU can be shared by Windows' two views. Never merge different scopes or versions.
                if seen.insert((
                    user,
                    entry.source.key.to_lowercase(),
                    entry.name.clone(),
                    entry.version.clone(),
                    entry.command.clone(),
                    entry.location.clone(),
                )) {
                    scan.items.push(Item::new(entry))
                }
            }
        }
    }
    scan
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn real_snapshot_is_readable_and_deduplicated() {
        let scan = enumerate();
        let mut seen = HashSet::new();
        for item in &scan.items {
            let d = &item.data;
            assert!(seen.insert((
                &d.source.user,
                &d.source.key,
                &d.name,
                &d.version,
                &d.command,
                &d.location
            )));
            assert!(!d.name.trim().is_empty());
        }
        let visible: Vec<_> = scan
            .items
            .iter()
            .map(|i| &i.data)
            .filter(|d| !d.component)
            .collect();
        let mut rejected = std::collections::BTreeMap::new();
        let (mut valid, mut missing, mut msi, mut icons, mut locations) = (0, 0, 0, 0, 0);
        for item in visible {
            if item.location.is_some() {
                locations += 1;
            }
            if crate::command::icon_location(&item.icon).is_some() {
                icons += 1;
            }
            match crate::command::plan(item) {
                Ok(p) => {
                    if p.file.ends_with("msiexec.exe") {
                        msi += 1;
                    }
                    if crate::command::local_drive(&p.file) && p.file.is_file() {
                        valid += 1;
                    } else {
                        missing += 1;
                    }
                }
                Err(reason) => {
                    *rejected.entry(reason).or_insert(0) += 1;
                }
            }
        }
        println!(
            "Uninstall paths: {valid} present, {missing} missing, {msi} MSI. Registered locations: {locations}, icon paths: {icons}. Skipped: {rejected:?}"
        );
        let rechecked = scan
            .items
            .iter()
            .take(8)
            .filter(|item| unchanged(&item.data))
            .count();
        println!(
            "Read {} desktop entries ({} visible), {} inaccessible, {} revalidated",
            scan.items.len(),
            scan.items
                .iter()
                .filter(|item| !item.data.component)
                .count(),
            scan.skipped,
            rechecked
        );
        if !scan.items.is_empty() {
            assert!(rechecked > 0);
        }
    }
}
