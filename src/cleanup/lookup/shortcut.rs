//! Read only a bounded local LinkInfo hint (MS-SHLLINK §2.1–2.3). Never ask
//! the shell to resolve the link, expand variables, read its icon or run its target.
//! https://learn.microsoft.com/openspecs/windows_protocols/ms-shllink/6813269d-0cc8-4be2-933f-e96e8e3412dc
pub(in crate::cleanup) mod git;
pub(in crate::cleanup) use git::git_pair;

use super::{MAX_PATH_UNITS, command, path_from};
use std::{
    fs::File,
    io::Read,
    os::windows::fs::{MetadataExt, OpenOptionsExt},
    path::{Path, PathBuf},
};
use windows_sys::Win32::{Globalization::*, Storage::FileSystem::*, UI::Shell::*};

const LIMIT: u64 = 1024 * 1024;
const HEADER: usize = 0x4c;
const LINK_CLSID: [u8; 16] = [1, 20, 2, 0, 0, 0, 0, 0, 192, 0, 0, 0, 0, 0, 0, 70];

fn device_name(name: &str) -> bool {
    let stem = name
        .split('.')
        .next()
        .unwrap_or_default()
        .trim_end()
        .to_ascii_lowercase();
    matches!(
        stem.as_str(),
        "aux" | "con" | "nul" | "prn" | "conin$" | "conout$"
    ) || ["com", "lpt"].iter().any(|p| {
        stem.strip_prefix(p).is_some_and(|rest| {
            rest.starts_with(|c: char| c.is_ascii_digit() || matches!(c, '¹' | '²' | '³'))
        })
    })
}

pub(in crate::cleanup) fn valid_path(path: &Path) -> bool {
    command::local_drive(path)
        && path.components().count() <= 128
        && path
            .to_str()
            .is_some_and(|raw| !raw.split('\\').any(device_name))
}

pub(in crate::cleanup) fn target(path: &Path) -> Option<PathBuf> {
    if !valid_path(path) {
        return None;
    }
    let _pins = crate::cleanup::pin_ancestors(path).ok()?;
    let file = File::options()
        .read(true)
        .share_mode(FILE_SHARE_READ)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_OPEN_NO_RECALL)
        .open(path)
        .ok()?;
    read_link(&file).map(|(path, _)| path)
}

fn read_link(file: &File) -> Option<(PathBuf, Vec<u8>)> {
    let meta = file.metadata().ok()?;
    if !meta.is_file()
        || meta.len() > LIMIT
        || meta.file_attributes()
            & (FILE_ATTRIBUTE_OFFLINE
                | FILE_ATTRIBUTE_REPARSE_POINT
                | FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS
                | FILE_ATTRIBUTE_RECALL_ON_OPEN)
            != 0
    {
        return None;
    }
    let mut bytes = Vec::new();
    file.take(LIMIT + 1).read_to_end(&mut bytes).ok()?;
    if bytes.len() as u64 != meta.len() {
        return None;
    }
    let target = parse(&bytes)?;
    command::local_drive(&target).then_some((target, bytes))
}

// Arguments may select another profile or another product in the same launcher.
// Preserve those links and any with an alternative target mechanism.
pub(in crate::cleanup) fn direct(file: &File) -> Option<(PathBuf, String)> {
    let (target, bytes) = read_link(file)?;
    let flags = dword(&bytes, 20)? as i32;
    if flags & (SLDF_HAS_ARGS | SLDF_HAS_EXP_SZ | SLDF_FORCE_UNCNAME) != 0 {
        return None;
    }
    Some((target, crate::local::sha256(&bytes).ok()?))
}

fn dword(bytes: &[u8], offset: usize) -> Option<usize> {
    Some(u32::from_le_bytes(bytes.get(offset..offset + 4)?.try_into().ok()?) as usize)
}

fn decode(bytes: &[u8], unicode: bool) -> Option<String> {
    if unicode {
        let units = bytes.as_chunks::<2>().0;
        let n = units.iter().position(|u| *u == [0, 0])?;
        if n > MAX_PATH_UNITS {
            return None;
        }
        let wide: Vec<_> = units[..n].iter().copied().map(u16::from_le_bytes).collect();
        return String::from_utf16(&wide).ok();
    }
    let n = bytes.iter().position(|b| *b == 0)?;
    if n == 0 {
        return Some(String::new());
    }
    if n > MAX_PATH_UNITS * 4 {
        return None;
    }
    let mut wide = vec![0u16; n];
    let count = unsafe {
        MultiByteToWideChar(
            CP_ACP,
            MB_ERR_INVALID_CHARS,
            bytes.as_ptr(),
            n as i32,
            wide.as_mut_ptr(),
            n as i32,
        )
    };
    if count <= 0 {
        return None;
    }
    String::from_utf16(&wide[..count as usize]).ok()
}

fn parse(bytes: &[u8]) -> Option<PathBuf> {
    if dword(bytes, 0)? != HEADER || bytes.get(4..20)? != LINK_CLSID {
        return None;
    }
    let flags = dword(bytes, 20)? as i32;
    if flags & SLDF_HAS_LINK_INFO == 0
        || flags & (SLDF_FORCE_NO_LINKINFO | SLDF_HAS_DARWINID | SLDF_PREFER_ENVIRONMENT_PATH) != 0
    {
        return None;
    }
    let mut info = bytes.get(HEADER..)?;
    if flags & SLDF_HAS_ID_LIST != 0 {
        let len = u16::from_le_bytes(info.get(..2)?.try_into().ok()?) as usize;
        info = info.get(2 + len..)?;
    }
    let info = info.get(..dword(info, 0)?)?;
    let header = dword(info, 4)?;
    // Accept only VolumeIDAndLocalBasePath, never a network or mixed target.
    if (header != 0x1c && header < 0x24)
        || header >= info.len()
        || dword(info, 8)? != 1
        || dword(info, 20)? != 0
    {
        return None;
    }
    let unicode = header >= 0x24;
    let (base, suffix) = if unicode { (28, 32) } else { (16, 24) };
    let start = dword(info, base)?;
    let end = dword(info, suffix)?;
    if start < header || end <= start || end >= info.len() {
        return None;
    }
    let mut raw = decode(&info[start..end], unicode)?;
    let suffix = decode(&info[end..], unicode)?;
    if raw.is_empty() || suffix.contains(':') {
        return None;
    }
    if !suffix.is_empty() {
        if !raw.ends_with(['\\', '/']) && !suffix.starts_with(['\\', '/']) {
            raw.push('\\');
        }
        raw.push_str(&suffix);
    }
    if raw.contains('"') || raw != raw.trim() {
        return None;
    }
    let path = path_from(&raw)?;
    if path
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("lnk"))
    {
        return None;
    }
    Some(path)
}

#[cfg(test)]
pub(in crate::cleanup) mod tests {
    use super::*;

    fn put(bytes: &mut [u8], offset: usize, n: u32) {
        bytes[offset..offset + 4].copy_from_slice(&n.to_le_bytes());
    }

    pub(in crate::cleanup) fn link(base: &str, suffix: &str, unicode: bool) -> Vec<u8> {
        let mut bytes = vec![0; HEADER];
        put(&mut bytes, 0, HEADER as u32);
        bytes[4..20].copy_from_slice(&LINK_CLSID);
        put(
            &mut bytes,
            20,
            (SLDF_HAS_LINK_INFO | SLDF_HAS_ID_LIST) as u32,
        );
        bytes.extend([2, 0, 0, 0]);
        let header = if unicode { 36 } else { 28 };
        let mut info = vec![0; header + 17];
        put(&mut info, 4, header as u32);
        put(&mut info, 8, 1);
        put(&mut info, 12, header as u32);
        put(&mut info, header, 17);
        for (offset, value) in [(16, base), (24, suffix)] {
            let n = info.len() as u32;
            put(&mut info, offset, n);
            info.extend(value.bytes().chain([0]));
        }
        if unicode {
            for (offset, value) in [(28, base), (32, suffix)] {
                let n = info.len() as u32;
                put(&mut info, offset, n);
                info.extend(crate::wide(value).into_iter().flat_map(u16::to_le_bytes));
            }
        }
        let n = info.len() as u32;
        put(&mut info, 0, n);
        bytes.extend(info);
        bytes
    }

    #[test]
    fn local_shortcut_offsets_are_bounded_and_arguments_are_ignored() {
        for (base, suffix, unicode, expected) in [
            (
                r"C:\Program Files\Studio\app.exe",
                "",
                false,
                r"C:\Program Files\Studio\app.exe",
            ),
            (
                r"D:\中文 目录",
                "画板 🦊.exe",
                true,
                r"D:\中文 目录\画板 🦊.exe",
            ),
        ] {
            let mut bytes = link(base, suffix, unicode);
            assert_eq!(parse(&bytes).unwrap(), Path::new(expected));
            for n in 0..bytes.len() {
                assert!(parse(&bytes[..n]).is_none());
            }
            bytes.extend_from_slice(br#"/open "D:\something-else\file""#);
            assert_eq!(parse(&bytes).unwrap(), Path::new(expected));
            put(
                &mut bytes,
                HEADER + 4 + if unicode { 28 } else { 16 },
                u32::MAX,
            );
            assert!(parse(&bytes).is_none());
        }
    }

    #[test]
    #[ignore = "Uses Windows PowerShell to save an inert shortcut to a temporary project file"]
    fn native_shortcut_uses_a_local_target_not_the_icon_or_arguments() {
        use std::{fs, os::windows::process::CommandExt, process::Command};
        let base = std::env::current_dir().unwrap().join("target");
        let dir = base.join(format!("FoxLookup-{}", crate::cleanup::new_id().unwrap()));
        fs::create_dir(&dir).unwrap();
        let link = dir.join("测试快捷方式.lnk");
        // WScript.Shell's TargetPath setter is limited to the system code page.
        // The UTF-16-only case is exercised by the binary fixture above.
        let dest = dir.join("sample file.txt");
        fs::write(&dest, b"test").unwrap();
        let shell = PathBuf::from(std::env::var_os("SystemRoot").unwrap())
            .join(r"System32\WindowsPowerShell\v1.0\powershell.exe");
        let status = Command::new(shell)
            .args(["-NoProfile","-NonInteractive","-Command",
                r#"$ErrorActionPreference='Stop';$s=(New-Object -ComObject WScript.Shell).CreateShortcut($env:FOX_TEST_LINK);$s.TargetPath=$env:FOX_TEST_FILE;$s.Arguments='--ignore';$s.Save()"#])
            .env("FOX_TEST_LINK",&link).env("FOX_TEST_FILE",&dest)
            .creation_flags(0x0800_0000)
            .status();
        let result = target(&link);
        assert_eq!(dir.parent(), Some(base.as_path()));
        if link.exists() {
            fs::remove_file(&link).unwrap();
        }
        fs::remove_file(&dest).unwrap();
        fs::remove_dir(dir).unwrap();
        assert!(status.unwrap().success());
        assert_eq!(result, Some(dest));
    }

    #[test]
    fn malformed_network_nested_and_ambiguous_links_do_not_resolve() {
        for base in [
            r"\\host\file",
            r"C:\Apps\test.lnk",
            r"C:\..\app.exe",
            r"C:\x.exe:ads",
            "relative",
        ] {
            assert!(parse(&link(base, "", false)).is_none(), "{base}");
        }
        let mut bytes = link(r"C:\Apps\Example.exe", "", false);
        put(&mut bytes, HEADER + 4 + 8, 3);
        assert!(parse(&bytes).is_none());
        for flag in [
            SLDF_FORCE_NO_LINKINFO,
            SLDF_PREFER_ENVIRONMENT_PATH,
            SLDF_HAS_DARWINID,
        ] {
            let mut bytes = link(r"C:\Apps\Example.exe", "", false);
            put(&mut bytes, 20, (flag | 3) as u32);
            assert!(parse(&bytes).is_none());
        }
        assert!(device_name("CoM1.lnk") && device_name("AUX .lnk"));
    }
}
