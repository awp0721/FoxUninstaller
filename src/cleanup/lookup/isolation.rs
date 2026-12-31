//! A dropped folder may select a journal entry, never supply a restore path.
//! Resolve the exact journal token first. Check location and directory ID before
//! displaying a match, then recheck against a fresh recovery list on navigation.
use crate::cleanup::{self, PREFIX, Record, Roots, Target, Vault, files};
use std::{
    fs, io,
    path::{Path, PathBuf},
};

pub struct Isolation {
    pub record: Record,
    pub folder: PathBuf,
    pub occupied: Option<bool>,
}

impl Isolation {
    pub fn name(&self) -> &str {
        &self.record.name
    }
    pub fn date(&self) -> &str {
        &self.record.date
    }

    #[cfg(test)]
    pub(crate) fn sample() -> Self {
        let dir = PathBuf::from(r"C:\Users\Example\AppData\Roaming\Harbor Mail");
        let id = ".FoxUndo-0123456789abcdef0123456789abcdef".to_owned();
        Self {
            folder: dir.with_file_name(&id),
            occupied: Some(true),
            record: Record {
                id,
                date: "2026-12-25 16:48:23".into(),
                name: "Harbor Mail".into(),
                target: Target::Folder(dir),
                stamp: cleanup::Stamp {
                    identity: String::new(),
                    revision: 0,
                },
            },
        }
    }
}

pub(super) fn reserved(name: &str) -> bool {
    name.get(..PREFIX.len())
        .is_some_and(|p| p.eq_ignore_ascii_case(PREFIX))
}

pub(super) fn is_folder_name(path: &Path) -> bool {
    path.file_name()
        .and_then(|n| n.to_str())
        .is_some_and(reserved)
}

const UNVERIFIED: &str = "这个名称类似卸载狐的隔离目录，但未能核对当前账户的恢复清单、目录位置或文件标识。请打开恢复中心检查，勿直接删除。";

pub(super) fn read(path: &Path) -> Result<Isolation, &'static str> {
    let vault = Vault::system(false).map_err(|_| UNVERIFIED)?;
    inspect(path, &vault, &Roots::system()).ok_or(UNVERIFIED)
}

impl Record {
    pub fn is_folder(&self) -> bool {
        self.folder().is_some()
    }

    pub(in crate::cleanup) fn folder(&self) -> Option<&Path> {
        match &self.target {
            Target::Folder(dir) | Target::VerifiedFolder(dir, _) => Some(dir),
            _ => None,
        }
    }

    pub(in crate::cleanup) fn folder_identity(&self) -> &str {
        match self.target {
            Target::VerifiedFolder(..) => self.stamp.identity.get(..40).unwrap_or_default(),
            _ => &self.stamp.identity,
        }
    }

    pub fn is_live_folder(&self) -> bool {
        self.folder()
            .is_some_and(|dir| same_folder(&dir.with_file_name(self.id()), self))
    }
}

pub fn measure(
    expected: &Record,
    cancelled: &impl Fn() -> bool,
) -> Result<super::Found, &'static str> {
    let vault = Vault::system(false).map_err(|_| UNVERIFIED)?;
    measure_in(expected, &vault, &Roots::system(), cancelled).ok_or(UNVERIFIED)
}

pub(in crate::cleanup) fn measure_in(
    expected: &Record,
    vault: &Vault,
    roots: &Roots,
    cancelled: &impl Fn() -> bool,
) -> Option<super::Found> {
    if cancelled() || !expected.is_folder() {
        return None;
    }
    vault.verify(expected, roots).ok()?;
    let size = cleanup::estimate::measure_isolation(expected, cancelled);
    if cancelled() {
        return None;
    }
    // A restore, purge or replacement in a second instance invalidates the
    // whole report, even when the directory enumeration already finished.
    let path = expected.folder()?.with_file_name(expected.id());
    let item = inspect(&path, vault, roots)?;
    (item.record == *expected).then(|| super::Found::Measured(Box::new(item), size))
}

fn same_folder(folder: &Path, record: &Record) -> bool {
    let Ok(_parents) = files::parents(folder) else {
        return false;
    };
    files::dir(folder, false, true)
        .and_then(|handle| files::stamp(&handle))
        .is_ok_and(|stamp| stamp.identity == record.folder_identity())
}

pub(in crate::cleanup) fn inspect(path: &Path, vault: &Vault, roots: &Roots) -> Option<Isolation> {
    let name = path.file_name()?.to_str()?;
    if !reserved(name) {
        return None;
    }
    let id = format!("{}{}", PREFIX, name[PREFIX.len()..].to_ascii_lowercase());
    if !cleanup::is_isolated(&id) {
        return None;
    }
    let record = vault.read(&id, roots).ok()?;
    let original = record.folder()?;
    let folder = original.with_file_name(record.id());
    if !path.to_str()?.eq_ignore_ascii_case(folder.to_str()?) {
        return None;
    }
    let _pins = files::parents(&folder).ok()?;
    if !same_folder(path, &record) || (path != folder && !record.is_live_folder()) {
        return None;
    }
    let occupied = match fs::symlink_metadata(original) {
        Ok(_) => Some(true),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Some(false),
        _ => None,
    };
    Some(Isolation {
        record,
        folder,
        occupied,
    })
}
