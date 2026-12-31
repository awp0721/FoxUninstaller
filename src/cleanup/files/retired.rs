//! Retired-program shortcuts keep the original program volume in the
//! encrypted journal. Never follow the link or act on the executable.
use super::{
    File, Path, PathBuf, Stamp, dispose, invalid, io, is_isolated, link_file, open_link, parents,
    pin_missing, rename, stamp,
};
use crate::{
    cleanup::{
        deep::retired::Link,
        lookup::shortcut::git::{self, Layout},
        rules::{Guard, known, reference_path},
    },
    registry,
};

// An isolated file has only a random backup name. Revalidate the same
// product-specific layout using its authenticated original menu location.
fn open_retired(path: &Path, original: &Path, write: bool) -> io::Result<(File, Stamp, PathBuf)> {
    let Some(layout) = git::switched_layout(original) else {
        return open_link(path, write);
    };
    let (file, mut stamp) = link_file(path, write)?;
    let (target, digest, _) = git::read(&file, original, layout).ok_or_else(invalid)?;
    stamp.identity.push_str(&digest);
    Ok((file, stamp, target))
}

pub(in crate::cleanup) fn retired_shortcut(path: &Path) -> io::Result<(Stamp, PathBuf)> {
    let _locks = parents(path)?;
    let (_, stamp, target) = open_retired(path, path, false)?;
    Ok((stamp, target))
}

// Called only for a target reconstructed from the original registration.
// Verify the IDList and tracking data against the live objects before the
// uninstaller runs. Later checks use the digest, never a shell resolver.
pub(in crate::cleanup) fn git_installed(path: &Path, target: &Path, expected: &Stamp) -> bool {
    verify_installed(path, target, expected, Layout::Git).is_some()
}

// Match each layout against one fixed path below the common Programs root.
// The stamp must still match the preceding passive read of the same file.
fn common(path: &Path, suffix: &str) -> bool {
    use windows_sys::Win32::UI::Shell::FOLDERID_CommonPrograms;
    known(&FOLDERID_CommonPrograms)
        .is_some_and(|root| root.join(suffix).as_os_str() == path.as_os_str())
}

pub(in crate::cleanup) fn bcut_installed(path: &Path, target: &Path, expected: &Stamp) -> bool {
    common(path, git::BCUT) && verify_installed(path, target, expected, Layout::Bcut).is_some()
}

pub(in crate::cleanup) fn vlc_installed(path: &Path, target: &Path, expected: &Stamp) -> bool {
    common(path, git::VLC) && verify_installed(path, target, expected, Layout::Vlc).is_some()
}

pub(in crate::cleanup) fn qq_installed(path: &Path, target: &Path, expected: &Stamp) -> bool {
    common(path, git::QQ) && verify_installed(path, target, expected, Layout::Qq).is_some()
}

pub(in crate::cleanup) fn xiberia_installed(path: &Path, target: &Path, expected: &Stamp) -> bool {
    common(path, git::XIBERIA)
        && verify_installed(path, target, expected, Layout::Xiberia).is_some()
}

pub(in crate::cleanup) fn inno_installed(path: &Path, target: &Path, expected: &Stamp) -> bool {
    verify_installed(path, target, expected, Layout::Inno).is_some()
}

fn verify_installed(path: &Path, target: &Path, expected: &Stamp, layout: Layout) -> Option<()> {
    use std::os::windows::{fs::MetadataExt, io::AsRawHandle};
    use windows_sys::Win32::System::{
        IO::DeviceIoControl,
        Ioctl::{FILE_OBJECTID_BUFFER, FSCTL_GET_OBJECT_ID},
        SystemInformation::{ComputerNameNetBIOS, GetComputerNameExA},
    };
    let _locks = parents(path).ok()?;
    let (file, mut current) = link_file(path, false).ok()?;
    let (program, digest, id) = git::read(&file, path, layout)?;
    current.identity.push_str(&digest);
    if &current != expected || program.as_os_str() != target.as_os_str() {
        return None;
    }
    let root = target.ancestors().find(|p| p.components().count() == 3)?;
    let (_drive, volume) = if matches!(layout, Layout::Inno) && id.dirs.len() > 2 {
        super::drive_volume(root.parent()?).ok()?
    } else {
        super::product_volume(root).ok()?
    };
    let (dirs, image, exe) = super::product::open_image(target)?;
    if dirs.len() != id.dirs.len() {
        return None;
    }
    for (dir, file_id) in dirs.iter().zip(&id.dirs) {
        if stamp(dir).ok()?.identity.get(8..24)? != format!("{file_id:016x}") {
            return None;
        }
    }
    let meta = image.metadata().ok()?;
    if !volume.eq_ignore_ascii_case(&id.volume)
        || exe.identity.get(8..24)? != format!("{:016x}", id.file)
        || meta.creation_time() != id.creation
        || meta.last_write_time() != id.modified
        || meta.len() != id.size
    {
        return None;
    }
    let mut machine = [0u8; 16];
    let mut n = machine.len() as u32;
    if unsafe { GetComputerNameExA(ComputerNameNetBIOS, machine.as_mut_ptr(), &mut n) } == 0
        || !machine.eq_ignore_ascii_case(&id.machine)
    {
        return None;
    }
    let mut object = FILE_OBJECTID_BUFFER::default();
    let size = size_of::<FILE_OBJECTID_BUFFER>() as u32;
    let mut returned = 0;
    // GET only, never CREATE_OR_GET. The caller has a pinned read handle.
    if unsafe {
        DeviceIoControl(
            image.as_raw_handle(),
            FSCTL_GET_OBJECT_ID,
            std::ptr::null(),
            0,
            std::ptr::from_mut(&mut object).cast(),
            size,
            &mut returned,
            std::ptr::null_mut(),
        )
    } == 0
        || returned != size
    {
        return None;
    }
    // The complete FILE_OBJECTID_BUFFER was filled by the synchronous query.
    let birth = unsafe { object.Anonymous.Anonymous };
    (object.ObjectId == id.object
        && birth.BirthVolumeId == id.birth_volume
        && birth.BirthObjectId == id.object
        && birth.DomainId == [0; 16]
        && super::identity(&image, false).ok()? == exe)
        .then_some(())
}

pub(in crate::cleanup) fn missing_on_volume(path: &Path, volume: u32) -> io::Result<Vec<File>> {
    let (parents, identity) = match pin_missing(path) {
        Ok(pins) if !pins.is_empty() => {
            let first = stamp(&pins[0])?;
            (pins, first.identity)
        }
        _ => {
            let (root, identity) = super::missing_product_root(path)?;
            (vec![root], identity)
        }
    };
    if !identity.starts_with(&format!("{volume:08x}")) {
        return Err(invalid());
    }
    Ok(parents)
}

pub(in crate::cleanup) fn change_retired(
    link: &Link,
    id: &str,
    expected: &Stamp,
    undo: bool,
    purge: bool,
    can_move: impl FnOnce(&Guard) -> bool,
) -> io::Result<()> {
    if !is_isolated(id)
        || purge && !undo
        || !link
            .path
            .extension()
            .is_some_and(|s| s.eq_ignore_ascii_case("lnk"))
        || !link.allowed()
    {
        return Err(invalid());
    }
    let _locks = parents(&link.path)?;
    let backup = link.path.with_file_name(id);
    let (from, to) = if undo {
        (&backup, &link.path)
    } else {
        (&link.path, &backup)
    };
    let (file, actual, direct) = open_retired(from, &link.path, true)?;
    if actual != *expected || !direct.as_os_str().eq_ignore_ascii_case(&link.program) {
        return Err(io::Error::other(
            "快捷方式内容、文件标识或目标路径已变化，已跳过。",
        ));
    }
    // Purging an already isolated copy cannot reactivate the old link.
    // It must not depend on the present occupant of its original target.
    if purge {
        return dispose(&file);
    }
    let current = registry::enumerate();
    let guard = Guard::new(current.items.iter().map(|row| &row.data));
    if current.skipped != 0
        || guard.claimed(&reference_path(&link.program))
        || guard.claimed(&reference_path(&link.path))
    {
        return Err(io::Error::other(
            "软件登记读取不完整，或其他登记已指向原程序或快捷方式，已跳过。",
        ));
    }
    if undo && !link.restore_allowed(&guard) {
        return Err(io::Error::other(
            "原产品目录已重新使用或无法确认程序已缺失，保留隔离记录。",
        ));
    }
    let _program_locks = missing_on_volume(&link.program, link.volume)
        .map_err(|_| io::Error::other("无法确认原磁盘上的入口目标仍然缺失，已跳过。"))?;
    if !undo && !can_move(&guard) {
        return Err(io::Error::other("原登记、程序或安装目录已变化，已跳过。"));
    }
    rename(&file, to)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cleanup::{files, lookup::shortcut::tests::link, new_id};
    use std::fs;

    #[test]
    fn the_skin_link_keeps_its_exact_switch_and_original_location_in_the_journal() {
        let root = std::env::current_dir()
            .unwrap()
            .join("target")
            .join(format!("FoxFixture{}", new_id().unwrap()));
        let original = root.join(git::VLC);
        let menu = original.parent().unwrap();
        fs::create_dir_all(menu).unwrap();
        let backup = menu.join(new_id().unwrap());
        fs::write(&original, git::tests::skin("-Iskins")).unwrap();
        assert!(files::shortcut(&original).is_err());
        let (stamp, target) = retired_shortcut(&original).unwrap();
        fs::rename(&original, &backup).unwrap();
        assert!(retired_shortcut(&backup).is_err());
        assert!(open_retired(&backup, &menu.join("VLC media player.lnk"), false).is_err());
        let (handle, after, direct) = open_retired(&backup, &original, false).unwrap();
        assert_eq!((stamp, target), (after, direct));
        drop(handle);
        fs::write(
            &backup,
            git::tests::skin("--reset-config --reset-plugins-cache vlc://quit"),
        )
        .unwrap();
        assert!(open_retired(&backup, &original, true).is_err());
        fs::remove_file(&backup).unwrap();
        fs::remove_dir(menu).unwrap();
        fs::remove_dir(&root).unwrap();
    }

    #[test]
    fn only_the_original_git_menu_name_can_validate_an_isolated_copy() {
        let root = std::env::current_dir()
            .unwrap()
            .join("target")
            .join(format!("FoxFixture{}", new_id().unwrap()));
        let menu = root.join("Git");
        fs::create_dir_all(&menu).unwrap();
        let original = menu.join("Git Bash.lnk");
        let backup = menu.join(new_id().unwrap());
        fs::write(
            &original,
            git::tests::synthetic("git-bash.exe", "--cd-to-home"),
        )
        .unwrap();
        assert!(files::shortcut(&original).is_err());
        let (stamp, target) = retired_shortcut(&original).unwrap();
        fs::rename(&original, &backup).unwrap();
        assert!(retired_shortcut(&backup).is_err());
        assert!(open_retired(&backup, &menu.join("Git CMD.lnk"), false).is_err());
        let (handle, actual, direct) = open_retired(&backup, &original, false).unwrap();
        assert_eq!((stamp, target), (actual, direct));
        drop(handle);
        fs::write(
            &backup,
            git::tests::synthetic("git-bash.exe", "--cd-to-home --other"),
        )
        .unwrap();
        assert!(open_retired(&backup, &original, true).is_err());
        fs::remove_file(&backup).unwrap();
        fs::remove_dir(&menu).unwrap();
        fs::remove_dir(&root).unwrap();
    }

    #[test]
    fn only_the_original_link_can_move_and_purge_never_touches_new_occupants() {
        let root = std::env::current_dir()
            .unwrap()
            .join("target")
            .join(format!("FoxFixture{}", new_id().unwrap()));
        fs::create_dir(&root).unwrap();
        let stamp = files::inspect(&root).unwrap();
        let volume = u32::from_str_radix(&stamp.identity[..8], 16).unwrap();
        let original = Link {
            path: root.join("Harbor Mail.lnk"),
            program: root.join("HarborMail.exe"),
            volume,
        };
        let bytes = link(original.program.to_str().unwrap(), "", true);
        fs::write(&original.path, &bytes).unwrap();
        let (reviewed, _) = files::shortcut(&original.path).unwrap();
        let id = new_id().unwrap();
        let backup = root.join(&id);
        let mut wrong = original.clone();
        wrong.volume ^= 1;
        assert!(change_retired(&wrong, &id, &reviewed, false, false, |_| true).is_err());
        wrong.volume = volume;
        wrong.program = root.join("Another.exe");
        assert!(change_retired(&wrong, &id, &reviewed, false, false, |_| true).is_err());
        assert!(change_retired(&original, &id, &reviewed, false, false, |_| false).is_err());
        assert!(original.path.exists() && !backup.exists());
        change_retired(&original, &id, &reviewed, false, false, |_| true).unwrap();
        assert_eq!(fs::read(&backup).unwrap(), bytes);
        change_retired(&original, &id, &reviewed, true, false, |_| true).unwrap();
        assert_eq!(fs::read(&original.path).unwrap(), bytes);
        change_retired(&original, &id, &reviewed, false, false, |_| true).unwrap();
        fs::write(&original.program, b"new program").unwrap();
        assert!(change_retired(&original, &id, &reviewed, true, false, |_| true).is_err());
        assert!(change_retired(&wrong, &id, &reviewed, true, true, |_| true).is_err());
        let mut stale = reviewed.clone();
        stale.revision ^= 1;
        assert!(change_retired(&original, &id, &stale, true, true, |_| true).is_err());
        fs::write(&original.path, b"new shortcut").unwrap();
        change_retired(&original, &id, &reviewed, true, true, |_| true).unwrap();
        assert!(!backup.exists());
        assert_eq!(fs::read(&original.path).unwrap(), b"new shortcut");
        assert_eq!(fs::read(&original.program).unwrap(), b"new program");
        fs::remove_file(&original.path).unwrap();
        fs::remove_file(&original.program).unwrap();
        fs::remove_dir(&root).unwrap();
    }
}
