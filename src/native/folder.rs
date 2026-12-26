//! Opening a directory is a read-only UI action. Never pass a registered
//! program file or uninstaller command to the shell as the open target.
use super::{Entry, command, local_drive, wide_path};
use crate::cleanup;
use std::{
    fmt,
    fs::{self, File},
    io,
    mem::size_of,
    os::windows::fs::{MetadataExt, OpenOptionsExt},
    path::{Path, PathBuf},
};
use windows_sys::Win32::{
    Foundation::*,
    Storage::FileSystem::*,
    UI::{Shell::*, WindowsAndMessaging::SW_SHOWNORMAL},
};

mod steam;
pub use steam::{is_steam_game, steam_install};

#[cfg(test)]
mod tests;

#[derive(Debug)]
enum Problem {
    Denied,
    Missing,
    NotDirectory,
    Unavailable,
    NotLocal,
    UnsafePath,
    Windows(io::Error),
}

impl From<io::Error> for Problem {
    fn from(error: io::Error) -> Self {
        match error.raw_os_error().map(|n| n as u32) {
            Some(ERROR_ACCESS_DENIED | ERROR_ELEVATION_REQUIRED | ERROR_PRIVILEGE_NOT_HELD) => {
                Self::Denied
            }
            Some(ERROR_FILE_NOT_FOUND | ERROR_PATH_NOT_FOUND) => Self::Missing,
            Some(ERROR_DIRECTORY) => Self::NotDirectory,
            Some(
                ERROR_INVALID_DRIVE
                | ERROR_NOT_READY
                | ERROR_NO_MEDIA_IN_DRIVE
                | ERROR_DEVICE_NOT_CONNECTED
                | ERROR_FILE_OFFLINE,
            ) => Self::Unavailable,
            Some(_) => Self::Windows(error),
            None => Self::UnsafePath,
        }
    }
}

impl Problem {
    fn can_fallback(&self) -> bool {
        matches!(self, Problem::Missing | Problem::NotDirectory)
    }
}

#[derive(Debug)]
pub struct FolderError {
    path: PathBuf,
    problem: Problem,
}

impl FolderError {
    pub fn access_denied(&self) -> bool {
        matches!(self.problem, Problem::Denied)
    }
    pub fn can_fallback(&self) -> bool {
        self.problem.can_fallback()
    }
}

impl fmt::Display for FolderError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let message = match &self.problem {
            Problem::Denied => "Windows 拒绝访问此目录。请检查当前账户的读取权限。",
            Problem::Missing => "找不到此目录。软件可能已移动，或安装登记已失效。",
            Problem::NotDirectory => "登记的位置是文件，无法作为目录打开。",
            Problem::Unavailable => "驱动器或文件当前不可用。请检查磁盘连接后重试。",
            Problem::NotLocal => "仅支持本地磁盘上的完整目录路径，无法打开网络位置。",
            Problem::UnsafePath => "路径含有目录链接或无效的上级目录，无法安全打开。",
            Problem::Windows(e) => {
                return write!(
                    f,
                    "Windows 未能打开目录。\n\n{}\n\n{e}",
                    self.path.display()
                );
            }
        };
        write!(f, "{message}\n\n{}", self.path.display())
    }
}

fn check_drive(path: &Path) -> Result<(), Problem> {
    let Some(text) = path.to_str().filter(|s| command::local_path(s).is_some()) else {
        return Err(Problem::NotLocal);
    };
    // Explorer can normalize trailing spaces or dots differently from the
    // filesystem. Don't hand it an ambiguous spelling of the checked path.
    if text
        .split(['\\', '/'])
        .any(|part| part.ends_with(['.', ' ']))
    {
        return Err(Problem::UnsafePath);
    }
    if !local_drive(path) {
        // Distinguish a mapped drive (DRIVE_REMOTE) from a missing volume.
        let root = [text.as_bytes()[0] as u16, b':' as u16, b'\\' as u16, 0];
        return Err(if unsafe { GetDriveTypeW(root.as_ptr()) } == 4 {
            Problem::NotLocal
        } else {
            Problem::Unavailable
        });
    }
    Ok(())
}

fn checked_directory(dir: &Path) -> Result<Vec<File>, Problem> {
    check_drive(dir)?;
    let mut pins = cleanup::pin_ancestors(dir)?;
    // A metadata-only probe can succeed even when listing is denied. Keep
    // the actual directory pinned across the shell call, just like its parents.
    let file = File::options()
        .access_mode(FILE_LIST_DIRECTORY | FILE_READ_ATTRIBUTES)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
        .open(dir)?;
    let meta = file.metadata()?;
    if meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
        return Err(Problem::UnsafePath);
    }
    if !meta.is_dir() {
        return Err(Problem::NotDirectory);
    }
    pins.push(file);
    Ok(pins)
}

#[cfg(test)]
thread_local! {
    pub(crate) static OPENED_FOLDER: std::cell::RefCell<Option<PathBuf>> = const { std::cell::RefCell::new(None) };
}

pub fn open_dir(parent: HWND, dir: &Path) -> Result<(), FolderError> {
    let failure = |problem| FolderError {
        path: dir.to_owned(),
        problem,
    };
    let _pins = checked_directory(dir).map_err(failure)?;
    let path = wide_path(dir);
    let mut action = SHELLEXECUTEINFOW {
        cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
        hwnd: parent,
        fMask: SEE_MASK_NOASYNC | SEE_MASK_FLAG_NO_UI,
        lpVerb: windows_sys::core::w!("open"),
        lpFile: path.as_ptr(),
        nShow: SW_SHOWNORMAL,
        ..Default::default()
    };
    if cfg!(test) {
        #[cfg(test)]
        OPENED_FOLDER.with(|slot| slot.replace(Some(dir.to_owned())));
        return Ok(());
    }
    if unsafe { ShellExecuteExW(&mut action) } == 0 {
        // The directory was verified and pinned above. A missing shell
        // handler does not mean the app moved to a different directory.
        let error = io::Error::last_os_error();
        let problem = match error.raw_os_error().map(|n| n as u32) {
            Some(ERROR_FILE_NOT_FOUND | ERROR_PATH_NOT_FOUND | ERROR_DIRECTORY) => {
                Problem::Windows(error)
            }
            _ => error.into(),
        };
        return Err(failure(problem));
    }
    Ok(())
}

/// Called while updating the toolbar. No filesystem probes on selection.
pub fn has_folder_candidate(entry: &Entry) -> bool {
    entry.location.is_some()
        || is_steam_game(entry)
        || cleanup::app_folder_candidates(entry).next().is_some()
}

/// Never replace a valid or inaccessible location with a guess. If different
/// registered files suggest conflicting directories, leave the choice unset.
pub fn folder_fallback(entry: &Entry) -> Option<PathBuf> {
    if let Some(dir) = entry.location.as_deref()
        && !checked_directory(dir).is_err_and(|error| error.can_fallback())
    {
        return None;
    }
    let mut result: Option<PathBuf> = None;
    for file in cleanup::app_folder_candidates(entry) {
        if check_drive(&file).is_err() {
            continue;
        }
        let Ok(_pins) = cleanup::pin_ancestors(&file) else {
            continue;
        };
        if fs::symlink_metadata(&file)
            .is_ok_and(|m| m.is_file() && m.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT == 0)
        {
            let dir = file.parent()?;
            if entry.location.as_ref() == Some(&file) {
                return Some(dir.to_owned());
            }
            if let Some(previous) = &result
                && !previous.as_os_str().eq_ignore_ascii_case(dir.as_os_str())
            {
                return None;
            }
            result = Some(dir.to_owned());
        }
    }
    result
}
