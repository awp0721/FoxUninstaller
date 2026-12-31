//! All moves stay on one volume. Open the source itself, refuse reparse points,
//! check its volume + file ID, and ask Windows to rename without replacing any file.
pub(super) mod private;
pub(super) mod product;
mod retired;
pub(super) mod signer;
use super::{Stamp, is_isolated};
pub(super) use retired::{
    bcut_installed, change_retired, git_installed, inno_installed, missing_on_volume, qq_installed,
    retired_shortcut, vlc_installed, xiberia_installed,
};
use std::{
    collections::HashMap,
    fs::{self, File},
    io,
    mem::{offset_of, size_of},
    os::windows::{
        ffi::OsStrExt,
        fs::{MetadataExt, OpenOptionsExt},
        io::AsRawHandle,
    },
    path::{Path, PathBuf},
};
use windows_sys::Win32::{Foundation::FILETIME, Storage::FileSystem::*};

fn time(t: FILETIME) -> u64 {
    (t.dwHighDateTime as u64) << 32 | t.dwLowDateTime as u64
}
fn invalid() -> io::Error {
    io::Error::other("路径、文件标识或链接不符合安全条件。")
}

pub(super) fn dir(path: &Path, write: bool, lock: bool) -> io::Result<File> {
    let file = File::options()
        // An attribute-only handle is exempt from Windows share checks. Request directory
        // read access while pinning so FILE_SHARE_DELETE being absent actually blocks swaps.
        .access_mode(
            FILE_READ_ATTRIBUTES
                | if lock { FILE_LIST_DIRECTORY } else { 0 }
                | if write { DELETE } else { 0 },
        )
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE | if lock { 0 } else { FILE_SHARE_DELETE })
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)?;
    let meta = file.metadata()?;
    if !meta.is_dir() || meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
        return Err(invalid());
    }
    Ok(file)
}

pub(super) fn fixed(root: &Path) -> bool {
    root.to_str()
        .is_some_and(|name| unsafe { GetDriveTypeW(crate::wide(name).as_ptr()) } == 3)
}

// Only a product directly below a fixed, local drive can use a drive anchor.
// The root may legitimately have the SYSTEM attribute. Read attributes only,
// and require the open handle to resolve to the volume itself, not a subfolder.
pub(super) fn product_volume(home: &Path) -> io::Result<(File, String)> {
    let root = home.parent().ok_or_else(invalid)?;
    if !super::shared::specific_folder(&super::rules::reference_path(home), super::rules::segment) {
        return Err(invalid());
    }
    drive_volume(root)
}

fn drive_volume(root: &Path) -> io::Result<(File, String)> {
    let drive = root.to_str().ok_or_else(invalid)?;
    if !matches!(drive.as_bytes(), [letter, b':', b'\\'] if letter.is_ascii_alphabetic())
        || !fixed(root)
    {
        return Err(invalid());
    }
    let file = dir(root, false, false)?;
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) } == 0
        || info.dwVolumeSerialNumber == 0
        || info.dwFileAttributes
            & (FILE_ATTRIBUTE_REPARSE_POINT
                | FILE_ATTRIBUTE_OFFLINE
                | FILE_ATTRIBUTE_RECALL_ON_OPEN
                | FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS)
            != 0
    {
        return Err(invalid());
    }
    let mut name = [0u16; 64];
    let n = unsafe {
        GetFinalPathNameByHandleW(
            file.as_raw_handle(),
            name.as_mut_ptr(),
            name.len() as u32,
            VOLUME_NAME_GUID,
        )
    } as usize;
    if n == 0 || n >= name.len() {
        return Err(invalid());
    }
    let name = String::from_utf16(&name[..n]).map_err(|_| invalid())?;
    let guid = name
        .strip_prefix(r"\\?\Volume")
        .map(|s| s.strip_suffix('\\').unwrap_or(s))
        .filter(|s| crate::command::valid_id(s))
        .ok_or_else(invalid)?;
    Ok((file, format!("{:08x}{guid}", info.dwVolumeSerialNumber)))
}

// The ordinary orphan check must still reject a missing first parent.
// Only the registered home and supported targets of a retired product may
// fall back to its drive. Require explicit absence of the entire home.
fn missing_product_root(path: &Path) -> io::Result<(File, String)> {
    if super::lookup::path_from(path.to_str().ok_or_else(invalid)?)
        .is_none_or(|p| p.as_os_str() != path.as_os_str())
    {
        return Err(invalid());
    }
    let home = path
        .ancestors()
        .find(|p| p.components().count() == 3)
        .ok_or_else(invalid)?;
    if path != home {
        let parent = path.parent().ok_or_else(invalid)?;
        let ext = path.extension().ok_or_else(invalid)?;
        let supported = if parent == home {
            ["exe", "chm", "txt"]
                .iter()
                .any(|s| ext.eq_ignore_ascii_case(s))
                || path.ends_with(r"Git\ReleaseNotes.html")
        } else {
            super::deep::retired::headset::home(path) == Some(home)
                || parent.parent() == Some(home)
                    && ext.eq_ignore_ascii_case("exe")
                    && parent.file_name().is_some_and(|s| {
                        s.eq_ignore_ascii_case("bin")
                            || s.eq_ignore_ascii_case("cmd")
                                && path
                                    .file_name()
                                    .is_some_and(|f| f.eq_ignore_ascii_case("git-gui.exe"))
                    })
        };
        if !supported {
            return Err(invalid());
        }
    }
    let volume = product_volume(home)?;
    if !dir(home, false, false).is_err_and(|e| e.kind() == io::ErrorKind::NotFound)
        || !fs::symlink_metadata(path).is_err_and(|e| e.kind() == io::ErrorKind::NotFound)
        || !fs::symlink_metadata(home).is_err_and(|e| e.kind() == io::ErrorKind::NotFound)
        || product_volume(home)?.1 != volume.1
    {
        return Err(invalid());
    }
    Ok(volume)
}

// Only local fixed disks. A missing volume, access denial, offline file
// or directory link is never positive evidence of an orphan.
pub(super) fn pin_missing(image: &Path) -> io::Result<Vec<File>> {
    let mut dirs = image.ancestors().skip(1).collect::<Vec<_>>();
    let root = dirs.pop().ok_or_else(invalid)?;
    if !fixed(root) {
        return Err(invalid());
    }
    let mut pins = Vec::new();
    for parent in dirs.into_iter().rev() {
        match dir(parent, false, true) {
            Ok(handle) => pins.push(handle),
            Err(e)
                if e.kind() == io::ErrorKind::NotFound
                    && !pins.is_empty()
                    && fs::symlink_metadata(parent)
                        .is_err_and(|e| e.kind() == io::ErrorKind::NotFound) =>
            {
                break;
            }
            _ => return Err(invalid()),
        }
    }
    if fs::symlink_metadata(image).is_err_and(|e| e.kind() == io::ErrorKind::NotFound) {
        Ok(pins)
    } else {
        Err(invalid())
    }
}

/// Keep every ancestor pinned against rename while carrying out an operation.
pub fn parents(path: &Path) -> io::Result<Vec<File>> {
    let mut locks = Vec::new();
    for part in path
        .ancestors()
        .skip(1)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
    {
        if part.components().count() > 2 {
            locks.push(dir(part, false, true)?)
        }
    }
    Ok(locks)
}

pub(super) fn stamp(f: &File) -> io::Result<Stamp> {
    identity(f, true)
}

// A registration can outlive its binary. For supplemental ownership checks
// accept either an absent file on a reachable fixed disk, or a single regular
// file with no redirected ancestors. Never load the executable or its icon.
pub(super) fn plain_or_missing(path: &Path) -> bool {
    let Some(root) = path.ancestors().last() else {
        return false;
    };
    if !fixed(root) {
        return false;
    }
    let Ok(_pins) = parents(path) else {
        return pin_missing(path).is_ok();
    };
    match File::options()
        .access_mode(FILE_READ_ATTRIBUTES)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_OPEN_NO_RECALL)
        .open(path)
    {
        Ok(f) => {
            identity(&f, false).is_ok()
                && f.metadata().is_ok_and(|m| {
                    m.is_file()
                        && m.file_attributes()
                            & (FILE_ATTRIBUTE_OFFLINE
                                | FILE_ATTRIBUTE_RECALL_ON_OPEN
                                | FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS)
                            == 0
                })
        }
        Err(e) => e.kind() == io::ErrorKind::NotFound && pin_missing(path).is_ok(),
    }
}

fn identity(f: &File, directory: bool) -> io::Result<Stamp> {
    let mut i = BY_HANDLE_FILE_INFORMATION::default();
    if unsafe { GetFileInformationByHandle(f.as_raw_handle(), &mut i) } == 0 {
        return Err(io::Error::last_os_error());
    }
    if i.dwFileAttributes & (FILE_ATTRIBUTE_REPARSE_POINT | FILE_ATTRIBUTE_SYSTEM) != 0
        || (i.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY != 0) != directory
        || (!directory && i.nNumberOfLinks != 1)
        || (i.nFileIndexHigh == 0 && i.nFileIndexLow == 0)
    {
        return Err(invalid());
    }
    Ok(Stamp {
        identity: format!(
            "{:08x}{:08x}{:08x}{:016x}",
            i.dwVolumeSerialNumber,
            i.nFileIndexHigh,
            i.nFileIndexLow,
            time(i.ftCreationTime)
        ),
        revision: time(i.ftLastWriteTime),
    })
}
/// The cache is local to one read-only scan. Mutations re-open and pin the complete chain.
#[derive(Default)]
pub struct Probe {
    parents: HashMap<PathBuf, Result<(), io::ErrorKind>>,
}
impl Probe {
    pub fn inspect(&mut self, path: &Path) -> io::Result<Stamp> {
        for ancestor in path
            .ancestors()
            .skip(1)
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
        {
            if ancestor.components().count() <= 2 {
                continue;
            }
            let status = self
                .parents
                .entry(ancestor.to_path_buf())
                .or_insert_with(|| {
                    fs::symlink_metadata(ancestor)
                        .map_err(|e| e.kind())
                        .and_then(|meta| {
                            if !meta.is_dir()
                                || meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
                            {
                                Err(io::ErrorKind::InvalidInput)
                            } else {
                                Ok(())
                            }
                        })
                });
            if let Err(kind) = status {
                return Err((*kind).into());
            }
        }
        stamp(&dir(path, false, false)?)
    }
}
pub fn inspect(path: &Path) -> io::Result<Stamp> {
    Probe::default().inspect(path)
}

fn link_file(path: &Path, write: bool) -> io::Result<(File, Stamp)> {
    if !super::lookup::shortcut::valid_path(path) {
        return Err(invalid());
    }
    let file = File::options()
        .access_mode(FILE_GENERIC_READ | if write { DELETE } else { 0 })
        .share_mode(FILE_SHARE_READ)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_OPEN_NO_RECALL)
        .open(path)?;
    let stamp = identity(&file, false)?;
    Ok((file, stamp))
}

fn open_link(path: &Path, write: bool) -> io::Result<(File, Stamp, PathBuf)> {
    let (file, mut stamp) = link_file(path, write)?;
    let (target, digest) = super::lookup::shortcut::direct(&file).ok_or_else(invalid)?;
    stamp.identity.push_str(&digest);
    Ok((file, stamp, target))
}

pub(super) fn shortcut(path: &Path) -> io::Result<(Stamp, PathBuf)> {
    let _locks = parents(path)?;
    let (_, stamp, target) = open_link(path, false)?;
    Ok((stamp, target))
}

/// The only handle opened with DELETE is the shortcut itself. Its target
/// is never opened, moved or removed, even when purging from recovery.
pub(super) fn change_link(
    original: &Path,
    id: &str,
    expected: &Stamp,
    undo: bool,
    purge: bool,
) -> io::Result<()> {
    if !is_isolated(id)
        || (purge && !undo)
        || !original
            .extension()
            .is_some_and(|s| s.eq_ignore_ascii_case("lnk"))
    {
        return Err(invalid());
    }
    let _locks = parents(original)?;
    let backup = original.with_file_name(id);
    move_link(original, &backup, expected, undo, purge)
}

pub(super) fn move_link(
    original: &Path,
    backup: &Path,
    expected: &Stamp,
    undo: bool,
    purge: bool,
) -> io::Result<()> {
    if !isolated(backup)
        || (purge && !undo)
        || !original
            .extension()
            .is_some_and(|s| s.eq_ignore_ascii_case("lnk"))
    {
        return Err(invalid());
    }
    let (from, to) = if undo {
        (backup, original)
    } else {
        (original, backup)
    };
    let (file, actual, _) = open_link(from, true)?;
    if actual != *expected {
        return Err(io::Error::other("快捷方式已发生变化，已跳过。"));
    }
    if purge {
        dispose(&file)
    } else {
        rename(&file, to)
    }
}

pub(crate) fn rename(f: &File, to: &Path) -> io::Result<()> {
    let name: Vec<_> = to.as_os_str().encode_wide().collect();
    if name.len() > 32760 || name.contains(&0) {
        return Err(invalid());
    }
    let bytes = name.len() * size_of::<u16>();
    let len = size_of::<FILE_RENAME_INFO>() + bytes;
    let mut data = vec![0u64; len.div_ceil(8)];
    // The zeroed union sets ReplaceIfExists to FALSE. The buffer is aligned and includes the
    // variable-length UTF-16 tail. Pass an absolute path, with no terminating null in its length.
    unsafe {
        let ptr = data.as_mut_ptr().cast::<FILE_RENAME_INFO>();
        (*ptr).FileNameLength = bytes as u32;
        std::ptr::copy_nonoverlapping(
            name.as_ptr(),
            data.as_mut_ptr()
                .cast::<u8>()
                .add(offset_of!(FILE_RENAME_INFO, FileName))
                .cast::<u16>(),
            name.len(),
        );
        if SetFileInformationByHandle(f.as_raw_handle(), FileRenameInfo, ptr.cast(), len as u32)
            == 0
        {
            return Err(io::Error::last_os_error());
        }
    }
    Ok(())
}

fn isolated(path: &Path) -> bool {
    path.file_name()
        .and_then(|s| s.to_str())
        .is_some_and(is_isolated)
}

// An open descendant can transiently block a directory rename on Windows.
// Only retry the non-replacing rename on the same pinned handle. Never
// retry opening for DELETE, change permissions or retry a purge.
fn rename_folder(
    f: &File,
    to: &Path,
    reviewed: &Stamp,
    recheck: impl Fn() -> io::Result<Stamp>,
) -> io::Result<()> {
    let mut result = rename(f, to);
    for ms in [20, 60, 120] {
        if !matches!(
            result.as_ref().err().and_then(io::Error::raw_os_error),
            Some(5 | 32 | 33)
        ) || !fs::symlink_metadata(to).is_err_and(|e| e.kind() == io::ErrorKind::NotFound)
        {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(ms));
        if recheck()? != *reviewed {
            return Err(io::Error::other(
                "等待目录解除占用时内容已变化，已停止处理。",
            ));
        }
        result = rename(f, to);
    }
    result
}

pub fn relocate(from: &Path, to: &Path, expected: &Stamp, undo: bool) -> io::Result<()> {
    if from.parent() != to.parent() || isolated(from) != undo || isolated(to) == undo {
        return Err(invalid());
    }
    let _locks = parents(from)?;
    let f = dir(from, true, true)?;
    let actual = stamp(&f)?;
    if actual.identity != expected.identity || (!undo && actual.revision != expected.revision) {
        return Err(io::Error::other("目录已发生变化，请重新扫描。"));
    }
    rename_folder(&f, to, &actual, || stamp(&f))
}

pub fn purge(path: &Path, expected: &Stamp) -> io::Result<()> {
    if !isolated(path) {
        return Err(invalid());
    }
    let _locks = parents(path)?;
    let f = dir(path, true, true)?;
    if stamp(&f)?.identity != expected.identity {
        return Err(invalid());
    }
    // The verified root cannot be replaced while open. Rust's Windows remove_dir_all
    // uses handle-relative traversal and does not follow junctions or symlinks.
    for item in fs::read_dir(path)? {
        let child = item?;
        let meta = fs::symlink_metadata(child.path())?;
        if meta.file_attributes() & FILE_ATTRIBUTE_DIRECTORY != 0 {
            if meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
                fs::remove_dir(child.path())?
            } else {
                fs::remove_dir_all(child.path())?
            }
        } else {
            fs::remove_file(child.path())?
        }
    }
    dispose(&f)
}
fn dispose(f: &File) -> io::Result<()> {
    let info = FILE_DISPOSITION_INFO { DeleteFile: true };
    if unsafe {
        SetFileInformationByHandle(
            f.as_raw_handle(),
            FileDispositionInfo,
            (&info as *const FILE_DISPOSITION_INFO).cast(),
            size_of::<FILE_DISPOSITION_INFO>() as u32,
        )
    } == 0
    {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}
