//! Validate a release without loading it. The running image stays mapped after
//! the rename, and the next launch uses the new file at the original path.
use super::{MAX_EXE, version};
use crate::cleanup::{pin_ancestors, rename_handle};
use std::{
    fs::File,
    io::{self, Read, Seek, Write},
    os::windows::{
        fs::{MetadataExt, OpenOptionsExt},
        io::AsRawHandle,
    },
    path::{Path, PathBuf},
    ptr::{null, null_mut},
};
use windows_sys::Win32::{Security::Cryptography::*, Storage::FileSystem::*};

fn sha256(bytes: &[u8]) -> Result<String, String> {
    let len = u32::try_from(bytes.len()).map_err(|_| "更新包过大。")?;
    let mut hash = [0u8; 32];
    if unsafe {
        BCryptHash(
            BCRYPT_SHA256_ALG_HANDLE,
            null(),
            0,
            bytes.as_ptr(),
            len,
            hash.as_mut_ptr(),
            32,
        )
    } < 0
    {
        return Err("系统无法计算 SHA-256。".into());
    }
    use std::fmt::Write;
    let mut result = String::from("sha256:");
    for byte in hash {
        write!(result, "{byte:02x}").unwrap();
    }
    Ok(result)
}

// All PE offsets originate in 16/32-bit fields. On our x64 target the sums
// fit in usize. Keep every read bounded by its containing slice.
fn word(data: &[u8], at: usize) -> Option<usize> {
    Some(u16::from_le_bytes(*data.get(at..)?.first_chunk()?) as usize)
}
fn dword(data: &[u8], at: usize) -> Option<usize> {
    Some(u32::from_le_bytes(*data.get(at..)?.first_chunk()?) as usize)
}

fn version_resource(image: &[u8]) -> Option<&[u8]> {
    let pe = image.get(dword(image, 0x3c)?..)?;
    let opt_len = word(pe, 20)?;
    let opt = pe.get(24..24 + opt_len)?;
    if !image.starts_with(b"MZ")
        || !pe.starts_with(b"PE\0\0")
        || word(pe, 4)? != 0x8664 // AMD64
        || word(pe, 22)? & 0x2002 != 2 // executable, not a DLL
        || word(opt, 0)? != 0x20b // PE32+
        || word(opt, 68)? != 2 // Windows GUI
        || dword(opt, 108)? < 3
    {
        return None;
    }
    let rva = dword(opt, 128)?;
    let size = dword(opt, 132)?;
    let sections = word(pe, 6)?;
    if !(1..=96).contains(&sections) {
        return None;
    }
    let table = pe.get(24 + opt_len..)?.get(..40 * sections)?;
    let resources = table.as_chunks::<40>().0.iter().find_map(|section| {
        let offset = rva.checked_sub(dword(section, 12)?)?;
        if offset + size > dword(section, 16)? {
            return None;
        }
        let start = dword(section, 20)? + offset;
        image.get(start..start + size)
    })?;

    // RT_VERSION / resource 1 / language. Follow exactly three levels.
    let mut node = 0;
    for wanted in [Some(16), Some(1), None] {
        let first = node + 16 + word(resources, node + 12)? * 8;
        let end = first + word(resources, node + 14)? * 8;
        let row = resources
            .get(first..end)?
            .as_chunks::<8>()
            .0
            .iter()
            .find(|row| wanted.is_none() || dword(*row, 0) == wanted)?;
        let link = dword(row, 4)?;
        if (link & 0x8000_0000 != 0) != wanted.is_some() {
            return None;
        }
        node = link & 0x7fff_ffff;
    }
    let start = dword(resources, node)?.checked_sub(rva)?;
    resources.get(start..start + dword(resources, node + 4)?)
}

fn fox_version(bytes: &[u8]) -> Option<[u32; 3]> {
    let data = version_resource(bytes)?;
    let data = data.get(..word(data, 0)?)?;
    let utf16 = |text: &str| {
        text.encode_utf16()
            .flat_map(u16::to_le_bytes)
            .collect::<Vec<_>>()
    };
    if word(data, 2)? != 52
        || word(data, 4)? != 0
        || !data.get(6..)?.starts_with(&utf16("VS_VERSION_INFO\0"))
    {
        return None;
    }
    let fixed = data.get(40..92)?;
    let name = utf16("OriginalFilename\0FoxUninstaller.exe\0");
    if dword(fixed, 0)? != 0xfeef04bd || dword(fixed, 36)? != 1
        || fixed[8..16] != fixed[16..24] // FileVersion must agree with ProductVersion.
        || word(fixed, 12)? != 0
        || !data[92..].windows(name.len()).step_by(2).any(|s| s == name)
    {
        return None;
    }
    Some([
        word(fixed, 10)? as u32,
        word(fixed, 8)? as u32,
        word(fixed, 14)? as u32,
    ])
}

pub(super) fn verify(
    bytes: &[u8],
    size: usize,
    digest: &str,
    expected: [u32; 3],
) -> Result<(), String> {
    if bytes.len() != size || !(1..=MAX_EXE).contains(&size) {
        return Err("更新包大小与发布记录不符。".into());
    }
    if !sha256(bytes)?.eq_ignore_ascii_case(digest) {
        return Err("更新包 SHA-256 与 GitHub 发布记录不符。".into());
    }
    if fox_version(bytes) != Some(expected) {
        return Err("更新包的程序标识、架构或版本与发布记录不符。".into());
    }
    Ok(())
}

fn nonce() -> Result<u64, String> {
    let mut buf = [0u8; 8];
    if unsafe {
        BCryptGenRandom(
            null_mut(),
            buf.as_mut_ptr(),
            8,
            BCRYPT_USE_SYSTEM_PREFERRED_RNG,
        )
    } < 0
    {
        return Err("无法生成更新文件名。".into());
    }
    Ok(u64::from_le_bytes(buf))
}

fn switch(current: &Path, backup: &Path, old: &File, staged: &File) -> Result<(), String> {
    rename_handle(old, backup).map_err(|e| format!("无法保留旧版本。{e}"))?;
    if let Err(e) = rename_handle(staged, current) {
        if rename_handle(old, current).is_err() {
            return Err(format!(
                "更新中断，原位置无法恢复。旧版保留在「{}」。{e}",
                backup.display()
            ));
        }
        return Err(format!("更新失败，已恢复原版本。{e}"));
    }
    Ok(())
}

fn replace(current: &Path, bytes: &[u8], running: [u32; 3]) -> Result<PathBuf, String> {
    if !crate::command::local_drive(current)
        || !current
            .extension()
            .is_some_and(|s| s.eq_ignore_ascii_case("exe"))
    {
        return Err("仅支持更新本地磁盘上的 EXE。".into());
    }
    let _pins = pin_ancestors(current).map_err(|e| format!("无法锁定程序目录，请手动更新。{e}"))?;
    // Deny write and delete sharing before reading the on-disk version. An old
    // instance may have survived another instance's successful update.
    let old = File::options()
        .read(true)
        .access_mode(FILE_GENERIC_READ | DELETE)
        .share_mode(FILE_SHARE_READ)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(current)
        .map_err(|e| format!("无法锁定原程序，请关闭其他实例或手动更新。{e}"))?;
    let meta = old.metadata().map_err(|e| e.to_string())?;
    if !meta.is_file()
        || meta.len() > MAX_EXE as u64
        || meta.file_attributes()
            & (FILE_ATTRIBUTE_REPARSE_POINT | FILE_ATTRIBUTE_READONLY | FILE_ATTRIBUTE_SYSTEM)
            != 0
    {
        return Err("原程序为只读文件、链接或无法识别。请手动更新。".into());
    }
    let mut previous = Vec::with_capacity(meta.len() as usize);
    (&old)
        .take(MAX_EXE as u64 + 1)
        .read_to_end(&mut previous)
        .map_err(|e| e.to_string())?;
    if fox_version(&previous) != Some(running) {
        return Err("磁盘上的程序已变化，请重新启动后检查更新。".into());
    }
    drop(previous);
    let suffix = nonce()?;
    let [major, minor, patch] = running;
    let backup = current.with_file_name(format!(
        "FoxUninstaller-v{major}.{minor}.{patch}-{suffix:016x}.bak"
    ));
    let temp = current.with_file_name(format!(".FoxUpdate-{suffix:016x}.tmp"));
    let mut staged = File::options()
        .read(true)
        .write(true)
        .create_new(true)
        .access_mode(FILE_GENERIC_READ | FILE_GENERIC_WRITE | DELETE)
        .share_mode(0)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(&temp)
        .map_err(|e| format!("无法在程序目录写入更新，请手动更新。{e}"))?;
    let result = write_checked(&mut staged, bytes)
        .map_err(|e| format!("写入更新包失败。{e}"))
        .and_then(|()| switch(current, &backup, &old, &staged));
    if let Err(e) = result {
        // Delete only the newly created staging file, by its open handle.
        let info = FILE_DISPOSITION_INFO { DeleteFile: true };
        if unsafe {
            SetFileInformationByHandle(
                staged.as_raw_handle(),
                FileDispositionInfo,
                (&info as *const FILE_DISPOSITION_INFO).cast(),
                size_of::<FILE_DISPOSITION_INFO>() as u32,
            )
        } == 0
        {
            return Err(format!(
                "{e}\n临时文件未能清理，位置为「{}」。",
                temp.display()
            ));
        }
        return Err(e);
    }
    Ok(backup)
}

fn write_checked(file: &mut File, bytes: &[u8]) -> io::Result<()> {
    file.write_all(bytes)?;
    file.sync_all()?;
    file.rewind()?;
    let mut buf = [0u8; 8192];
    for chunk in bytes.chunks(buf.len()) {
        let next = &mut buf[..chunk.len()];
        file.read_exact(next)?;
        if next != chunk {
            return Err(io::Error::other("写入后校验失败。"));
        }
    }
    Ok(())
}

pub(super) fn install(
    bytes: &[u8],
    size: usize,
    digest: &str,
    expected: [u32; 3],
) -> Result<PathBuf, String> {
    let running = version(env!("CARGO_PKG_VERSION")).ok_or("无法识别当前版本。")?;
    if expected <= running {
        return Err("仅允许更新到更高版本。".into());
    }
    verify(bytes, size, digest, expected)?;
    let current = std::env::current_exe().map_err(|e| e.to_string())?;
    replace(&current, bytes, running)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    // A code-free resource fixture with only the fields read by our verifier.
    fn image(major: u16) -> Vec<u8> {
        let mut b = vec![0u8; 1024];
        b[..2].copy_from_slice(b"MZ");
        b[60] = 128;
        b[128..136].copy_from_slice(b"PE\0\0\x64\x86\x01\x00");
        b[148] = 240;
        b[150] = 2;
        b[152..154].copy_from_slice(&0x20bu16.to_le_bytes());
        b[152 + 68] = 2;
        b[152 + 108] = 16;
        for (index, value) in [
            (152 + 128, 0x2000u32),
            (152 + 132, 512),
            (392 + 12, 0x2000),
            (392 + 16, 512),
            (392 + 20, 512),
            (512 + 16, 16),
            (512 + 20, 0x8000_0018),
            (536 + 16, 1),
            (536 + 20, 0x8000_0030),
            (560 + 16, 1033),
            (560 + 20, 72),
            (584, 0x2000 + 88),
            (588, 208),
            (640, 0xfeef04bd),
            (676, 1),
        ] {
            b[index..index + 4].copy_from_slice(&value.to_le_bytes());
        }
        for i in [512, 536, 560] {
            b[i + 14] = 1;
        }
        b[600] = 208;
        b[602] = 52;
        for i in [650, 658] {
            b[i..i + 2].copy_from_slice(&major.to_le_bytes());
        }
        for (i, text) in [
            (606, "VS_VERSION_INFO\0"),
            (704, "OriginalFilename\0FoxUninstaller.exe\0"),
        ] {
            for (dst, src) in b[i..]
                .iter_mut()
                .zip(text.encode_utf16().flat_map(u16::to_le_bytes))
            {
                *dst = src;
            }
        }
        b
    }

    #[test]
    fn verifies_size_digest_and_release_identity() {
        assert_eq!(
            sha256(b"abc").unwrap(),
            "sha256:ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        let original = image(2);
        let digest = sha256(&original).unwrap();
        let correct = [2, 0, 0];
        verify(&original, original.len(), &digest, correct).unwrap();
        assert!(verify(&original, original.len() + 1, &digest, correct).is_err());
        assert!(verify(&original, original.len(), &digest, [1, 0, 0]).is_err());
        for pos in [0, 132, 152, 220, 532, 640, 650, 658, 740] {
            let mut bad = original.clone();
            bad[pos] ^= 1;
            assert!(verify(&bad, bad.len(), &digest, correct).is_err());
            assert!(
                verify(&bad, bad.len(), &sha256(&bad).unwrap(), correct).is_err(),
                "offset {pos}"
            );
        }
        for n in 0..808 {
            assert!(fox_version(&original[..n]).is_none());
        }
    }

    struct Temp(PathBuf);
    impl Temp {
        fn new() -> Self {
            let root = std::env::current_dir()
                .unwrap()
                .join("target")
                .join(format!("FoxUpdate-测试-{:016x}", nonce().unwrap()));
            fs::create_dir(&root).unwrap();
            Self(root)
        }
    }
    impl Drop for Temp {
        fn drop(&mut self) {
            assert_eq!(
                self.0.parent().unwrap(),
                std::env::current_dir().unwrap().join("target")
            );
            fs::remove_dir_all(&self.0).unwrap();
        }
    }

    #[test]
    #[ignore = "requires the v0.2.1 portable distribution and this release build"]
    fn upgrade_a_running_portable_copy() {
        use std::process::Command;
        let original = fs::read(r"dist\FoxUninstaller.exe").unwrap();
        verify(
            &original,
            574464,
            "sha256:bf1afa1742b4428ee52a97f138fc1b2952d2b4e088ff6ec41a3e706a89f9f1dd",
            [0, 2, 1],
        )
        .unwrap();
        let new = fs::read(r"target\x86_64-pc-windows-msvc\release\FoxUninstaller.exe").unwrap();
        let expected = version(env!("CARGO_PKG_VERSION")).unwrap();
        verify(&new, new.len(), &sha256(&new).unwrap(), expected).unwrap();
        let temp = Temp::new();
        let path = temp.0.join("卸载狐 测试副本.exe");
        fs::write(&path, &original).unwrap();
        // Exercise the real Windows image lock. Neither process gets a normal
        // startup, and the only files touched are in the fixture directory.
        let mut old = Command::new(&path).arg("--check").spawn().unwrap();
        let result = replace(&path, &new, [0, 2, 1]);
        let still_running = old.try_wait().unwrap().is_none();
        assert!(old.wait().unwrap().success());
        let backup = result.unwrap();
        assert!(still_running);
        assert_eq!(fs::read(&backup).unwrap(), original);
        assert_eq!(fs::read(&path).unwrap(), new);
        assert!(
            Command::new(&path)
                .arg("--check")
                .status()
                .unwrap()
                .success()
        );
    }

    #[test]
    fn retains_old_file_and_rejects_an_outdated_process() {
        let temp = Temp::new();
        let path = temp.0.join("卸载狐 副本.exe");
        fs::write(&path, image(1)).unwrap();
        let backup = replace(&path, &image(2), [1, 0, 0]).unwrap();
        assert_eq!(fs::read(&backup).unwrap(), image(1));
        assert!(replace(&path, &image(3), [1, 0, 0]).is_err());
        assert_eq!(fs::read(&path).unwrap(), image(2));
        assert_eq!(fs::read_dir(&temp.0).unwrap().count(), 2);
    }

    #[test]
    fn backup_collision_and_switch_failure_leave_original_intact() {
        let temp = Temp::new();
        let path = temp.0.join("sample.exe");
        let backup = temp.0.join("existing.bak");
        let staged = temp.0.join("staging.tmp");
        fs::write(&path, b"original").unwrap();
        fs::write(&backup, b"existing").unwrap();
        fs::write(&staged, b"test").unwrap();
        let old = File::options()
            .read(true)
            .access_mode(FILE_GENERIC_READ | DELETE)
            .open(&path)
            .unwrap();
        // Without DELETE access this handle cannot rename the staging file.
        let locked = File::open(&staged).unwrap();
        assert!(switch(&path, &backup, &old, &locked).is_err());
        assert_eq!(fs::read(&backup).unwrap(), b"existing");
        let fresh = temp.0.join("fresh.bak");
        assert!(switch(&path, &fresh, &old, &locked).is_err());
        assert!(!fresh.exists());
        drop(old);
        assert_eq!(fs::read(&path).unwrap(), b"original");
    }
}
