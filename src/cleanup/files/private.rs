//! Supplemental directories always use a bounded, nonrecursive manifest.
//! No unknown child may be moved or purged through a parent selection.
use super::*;
use crate::cleanup::rules;
use std::io::Read;
use windows_sys::Win32::Foundation::ERROR_HANDLE_EOF;

const LIMIT: u64 = 8 * 1024 * 1024;
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(in crate::cleanup) enum Contents {
    Cache,
    Child,
    Menu,
    Vacated,
    VacatedPublic,
    Empty,
}
const SKIP: u32 = FILE_ATTRIBUTE_REPARSE_POINT
    | FILE_ATTRIBUTE_SYSTEM
    | FILE_ATTRIBUTE_HIDDEN
    | FILE_ATTRIBUTE_READONLY
    | FILE_ATTRIBUTE_OFFLINE
    | FILE_ATTRIBUTE_RECALL_ON_OPEN
    | FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS;

// Inspect the same pinned object. Reject alternate data streams, including
// those on the directory itself, and filesystems that cannot enumerate them.
fn basic_stream(file: &File, directory: bool) -> io::Result<()> {
    let mut data = [0u64; 64];
    let ok = unsafe {
        GetFileInformationByHandleEx(
            file.as_raw_handle(),
            FileStreamInfo,
            data.as_mut_ptr().cast(),
            size_of_val(&data) as u32,
        )
    };
    if ok == 0 {
        let err = io::Error::last_os_error();
        if directory && err.raw_os_error() == Some(ERROR_HANDLE_EOF as i32) {
            return Ok(());
        }
        return Err(err);
    }
    let info = unsafe { &*data.as_ptr().cast::<FILE_STREAM_INFO>() };
    let default = "::$DATA".encode_utf16().collect::<Vec<_>>();
    if directory || info.NextEntryOffset != 0 || info.StreamNameLength as usize != default.len() * 2
    {
        return Err(invalid());
    }
    // StreamName is a variable-length tail. Derive the slice from the full
    // backing allocation, not the one-element array in the C declaration.
    let name = unsafe {
        let start = data
            .as_ptr()
            .cast::<u8>()
            .add(offset_of!(FILE_STREAM_INFO, StreamName));
        std::slice::from_raw_parts(start.cast::<u16>(), default.len())
    };
    if name != default {
        return Err(invalid());
    }
    Ok(())
}

fn snapshot(
    dir: &File,
    from: &Path,
    original: &Path,
    purge: bool,
    contents: Contents,
    inventory_only: bool,
    mut verify: impl FnMut(&Path, &Path) -> bool,
) -> io::Result<(Stamp, Vec<File>)> {
    let mut result = stamp(dir)?;
    if dir.metadata()?.file_attributes() & SKIP != 0 {
        return Err(invalid());
    }
    basic_stream(dir, true)?;
    let product_dir = if contents == Contents::Child {
        original.parent().ok_or_else(invalid)?
    } else {
        original
    };
    let product = rules::compact(
        product_dir
            .file_name()
            .and_then(|s| s.to_str())
            .ok_or_else(invalid)?,
    );
    let mut remaining = LIMIT;
    let mut files = Vec::new();
    let mut manifest = Vec::new();
    for child in fs::read_dir(from)? {
        let child = child?;
        let path = child.path();
        let name = path
            .file_name()
            .and_then(|s| s.to_str())
            .ok_or_else(invalid)?;
        let stem = path
            .file_stem()
            .and_then(|s| s.to_str())
            .ok_or_else(invalid)?;
        let allowed = match contents {
            Contents::Empty | Contents::Vacated | Contents::VacatedPublic => false,
            Contents::Child => {
                rules::compact(stem) == product
                    && path.extension().is_some_and(|ext| {
                        original.file_name().is_some_and(|n| {
                            n.eq_ignore_ascii_case("Cache") && ext.eq_ignore_ascii_case("cache")
                                || n.eq_ignore_ascii_case("Logs") && ext.eq_ignore_ascii_case("log")
                        })
                    })
            }
            Contents::Menu => {
                path.extension()
                    .is_some_and(|s| s.eq_ignore_ascii_case("lnk"))
                    && !is_isolated(name)
                    && crate::cleanup::lookup::shortcut::valid_path(&path)
            }
            Contents::Cache => {
                rules::compact(stem) == product
                    && path.extension().is_some_and(|s| {
                        s.eq_ignore_ascii_case("log") || s.eq_ignore_ascii_case("cache")
                    })
            }
        };
        // This reserved name is only usable for *reading* the preflight
        // manifest. Moving a nonempty public menu is never supported.
        let reserved = inventory_only
            && contents == Contents::Menu
            && path.ends_with(r"FileZilla FTP Client\Uninstall.lnk");
        if !allowed
            || files.len() >= 32
            || !rules::segment(name)
            || !reserved && !rules::segment(stem)
            || child.metadata()?.file_attributes() & (SKIP | FILE_ATTRIBUTE_DIRECTORY) != 0
        {
            return Err(invalid());
        }
        let file = File::options()
            .access_mode(FILE_GENERIC_READ | if purge { DELETE } else { 0 })
            .share_mode(FILE_SHARE_READ)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_OPEN_NO_RECALL)
            .open(&path)?;
        let info = identity(&file, false)?;
        let meta = file.metadata()?;
        if !meta.is_file() || meta.file_attributes() & SKIP != 0 || meta.len() > remaining {
            return Err(invalid());
        }
        basic_stream(&file, false)?;
        let hash = if contents == Contents::Menu {
            let (target, hash) =
                crate::cleanup::lookup::shortcut::direct(&file).ok_or_else(invalid)?;
            if !verify(&path, &target) {
                return Err(invalid());
            }
            hash
        } else {
            let mut bytes = Vec::new();
            (&file).take(remaining + 1).read_to_end(&mut bytes)?;
            if bytes.len() as u64 != meta.len() {
                return Err(invalid());
            }
            crate::local::sha256(&bytes).map_err(io::Error::other)?
        };
        if identity(&file, false)? != info {
            return Err(invalid());
        }
        remaining -= meta.len();
        manifest.push(format!(
            "{name}\t{}\t{}\t{hash}",
            info.identity, info.revision
        ));
        files.push(file);
    }
    if stamp(dir)? != result || contents == Contents::Menu && files.is_empty() {
        return Err(invalid());
    }
    manifest.sort_unstable();
    result
        .identity
        .push_str(&crate::local::sha256(manifest.join("\n").as_bytes()).map_err(io::Error::other)?);
    Ok((result, files))
}

pub(in crate::cleanup) fn inspect(path: &Path) -> io::Result<Stamp> {
    inspect_as(path, Contents::Cache, |_, _| true)
}

pub(in crate::cleanup) fn inspect_as(
    path: &Path,
    contents: Contents,
    verify: impl FnMut(&Path, &Path) -> bool,
) -> io::Result<Stamp> {
    let _pins = parents(path)?;
    let f = dir(path, false, true)?;
    snapshot(&f, path, path, false, contents, false, verify).map(|(stamp, _)| stamp)
}

pub(in crate::cleanup) fn public_menu_members(
    path: &Path,
    verify: impl FnMut(&Path, &Path) -> bool,
) -> io::Result<Stamp> {
    let _pins = parents(path)?;
    let f = dir(path, false, true)?;
    snapshot(&f, path, path, false, Contents::Menu, true, verify).map(|(stamp, _)| stamp)
}

#[cfg(test)]
pub(in crate::cleanup) fn change(
    original: &Path,
    id: &str,
    expected: &Stamp,
    undo: bool,
    purge: bool,
) -> io::Result<()> {
    change_as(original, id, expected, undo, purge, Contents::Cache)
}

pub(in crate::cleanup) fn change_as(
    original: &Path,
    id: &str,
    expected: &Stamp,
    undo: bool,
    purge: bool,
    contents: Contents,
) -> io::Result<()> {
    if !is_isolated(id) || (purge && !undo) || isolated(original) {
        return Err(invalid());
    }
    let backup = original.with_file_name(id);
    let (from, to) = if undo {
        (backup.as_path(), original)
    } else {
        (original, backup.as_path())
    };
    let _pins = parents(from)?;
    let f = dir(from, true, true)?;
    let snapshot =
        |path: &Path, purge| snapshot(&f, path, original, purge, contents, false, |_, _| true);
    let (actual, files) = snapshot(from, purge)?;
    if actual.identity != expected.identity || (!undo && actual.revision != expected.revision) {
        return Err(io::Error::other("目录或文件内容已变化，已停止处理。"));
    }
    if purge {
        // Only the handles included in this exact manifest can be disposed.
        // If a new child appears Windows refuses to remove the nonempty root.
        for file in files {
            dispose(&file)?;
        }
        return dispose(&f);
    }
    // Windows may reject a directory rename with open descendants.
    drop(files);
    rename_folder(&f, to, &actual, || snapshot(from, false).map(|(s, _)| s))?;
    if !snapshot(to, false).is_ok_and(|(s, _)| s.identity == expected.identity) {
        rename(&f, from)?;
        return Err(io::Error::other("移动期间目录内容发生变化，已撤回。"));
    }
    Ok(())
}
