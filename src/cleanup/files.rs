//! All moves stay in one directory. Open the source itself, refuse reparse points,
//! check its volume + file ID, and ask Windows to rename without replacing any file.
use super::{Stamp, is_isolated};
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
    let mut i = BY_HANDLE_FILE_INFORMATION::default();
    if unsafe { GetFileInformationByHandle(f.as_raw_handle(), &mut i) } == 0 {
        return Err(io::Error::last_os_error());
    }
    if i.dwFileAttributes & (FILE_ATTRIBUTE_REPARSE_POINT | FILE_ATTRIBUTE_SYSTEM) != 0
        || i.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY == 0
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
    rename(&f, to)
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
