//! Strict local menu layouts. Only explicitly listed launchers can have one
//! literal switch. Never expand strings or relax the general direct() rule.
use super::{File, HEADER, Path, PathBuf, dword, path_from, read_link};
use crate::cleanup::deep::retired::inno;

const BASH: &str = r"Git\Git Bash.lnk";
const CMD: &str = r"Git\Git CMD.lnk";
pub(in crate::cleanup) const BCUT: &str = "必剪.lnk";
const BCUT_ICON: &str = "BCUT_Deskpic.ico";
pub(in crate::cleanup) const VLC: &str = r"VideoLAN\VLC media player skinned.lnk";
pub(in crate::cleanup) const QQ: &str = r"腾讯软件\QQ\QQ.lnk";
pub(in crate::cleanup) const XIBERIA: &str = r"USB Gaming Headset\XIBERIA Audio Center.lnk";

#[derive(Clone, Copy)]
pub(in crate::cleanup) enum Layout {
    Git,
    Bcut,
    Vlc,
    Qq,
    Xiberia,
    Inno,
}
const THIS_PC: [u8; 20] = [
    20, 0, 0x1f, 0x50, 0xe0, 0x4f, 0xd0, 0x20, 0xea, 0x3a, 0x69, 0x10, 0xa2, 0xd8, 8, 0, 0x2b,
    0x30, 0x30, 0x9d,
];
const VOLUME_FORMAT: [u8; 16] = [
    0xb1, 0x16, 0x6d, 0x44, 0xad, 0x8d, 0x70, 0x48, 0xa7, 0x48, 0x40, 0x2e, 0xa4, 0x3d, 0x78, 0x8c,
];
const WORK: &str = r"%HOMEDRIVE%%HOMEPATH%";
const SWITCH: &str = "--cd-to-home";
const ICON: &str = r"mingw64\share\git\git-for-windows.ico";

pub(in crate::cleanup) fn switched_layout(path: &Path) -> Option<Layout> {
    if path.ends_with(BASH) || path.ends_with(CMD) {
        Some(Layout::Git)
    } else if path.ends_with(VLC) {
        Some(Layout::Vlc)
    } else if inno::tool(path).is_some() {
        Some(Layout::Inno)
    } else {
        None
    }
}

fn canonical_pair(link: &Path, target: &Path, depth: usize) -> bool {
    let Some(raw) = target.to_str() else {
        return false;
    };
    let Some(name) = link.to_str() else {
        return false;
    };
    path_from(name).is_some_and(|p| p.as_os_str() == link.as_os_str())
        && path_from(raw).is_some_and(|p| p.as_os_str() == target.as_os_str())
        && target.components().count() == depth
}

pub(in crate::cleanup) fn git_pair(link: &Path, target: &Path) -> bool {
    canonical_pair(link, target, 4)
        && (link.ends_with(BASH) && target.ends_with(r"Git\git-bash.exe")
            || link.ends_with(CMD) && target.ends_with(r"Git\git-cmd.exe"))
}

pub(in crate::cleanup) fn vlc_pair(link: &Path, target: &Path) -> bool {
    canonical_pair(link, target, 4) && link.ends_with(VLC) && target.ends_with(r"VLC\vlc.exe")
}

pub(in crate::cleanup) struct Identity {
    pub dirs: Vec<u64>,
    pub file: u64,
    pub volume: String,
    pub machine: [u8; 16],
    pub birth_volume: [u8; 16],
    pub object: [u8; 16],
    pub creation: u64,
    pub modified: u64,
    pub size: u64,
}

pub(in crate::cleanup) fn read(
    file: &File,
    link: &Path,
    layout: Layout,
) -> Option<(PathBuf, String, Identity)> {
    let (target, bytes) = read_link(file)?;
    let identity = parse(&bytes, link, &target, layout)?;
    Some((target, crate::local::sha256(&bytes).ok()?, identity))
}

fn word(b: &[u8], i: usize) -> Option<usize> {
    Some(u16::from_le_bytes(b.get(i..i + 2)?.try_into().ok()?) as usize)
}
fn quad(b: &[u8], i: usize) -> Option<u64> {
    Some(u64::from_le_bytes(b.get(i..i + 8)?.try_into().ok()?))
}

fn take<'a>(b: &mut &'a [u8], n: usize) -> Option<&'a [u8]> {
    let (item, rest) = b.split_at_checked(n)?;
    *b = rest;
    Some(item)
}

fn counted(b: &mut &[u8], expected: &str) -> Option<()> {
    let len = word(take(b, 2)?, 0)?;
    let raw = take(b, len * 2)?;
    raw.iter()
        .copied()
        .eq(expected.encode_utf16().flat_map(u16::to_le_bytes))
        .then_some(())
}

// Only standard filesystem shell items with one v9 BEEF0004 extension.
// The DOS name, Unicode long name and reference number must all agree
// with the registered directory or program. Reject additional components.
fn item(b: &mut &[u8], name: &str, folder: bool, size: usize) -> Option<u64> {
    named_item(b, name, name, folder, size)
}
fn named_item(b: &mut &[u8], name: &str, short: &str, folder: bool, size: usize) -> Option<u64> {
    let len = word(b, 0)?;
    let data = take(b, len)?;
    let end = 14 + short.len();
    let start = (end + 2) & !1;
    let ext = data.get(start..)?;
    let mut wide = crate::wide(name);
    let program_files = folder && name == "Program Files";
    if program_files {
        wide.extend(crate::wide("@shell32.dll,-21781"));
    }
    if word(data, 2)? != if folder { 0x31 } else { 0x32 }
        || dword(data, 4)? != size
        || word(data, 12)?
            != if program_files {
                0x11
            } else if folder {
                0x10
            } else {
                0x20
            }
        || data.get(14..end)? != short.as_bytes()
        || data.get(end..start)?.iter().any(|x| *x != 0)
        || word(ext, 0)? != ext.len()
        || word(ext, 2)? != 9
        || dword(ext, 4)? != 0xbeef0004
        || word(ext, 16)? != 46
        || word(ext, 18)? != 0
        || word(ext, 36)? != if program_files { 74 } else { 0 }
        || ext.len() != 46 + wide.len() * 2 + 2
        || word(ext, ext.len() - 2)? != start
        || !ext[46..ext.len() - 2]
            .iter()
            .copied()
            .eq(wide.into_iter().flat_map(u16::to_le_bytes))
    {
        return None;
    }
    quad(ext, 20).filter(|n| *n != 0)
}

fn volume_id(b: &[u8], target: &str) -> Option<usize> {
    let start = dword(b, 16)?;
    let end = dword(b, 24)?;
    if dword(b, 0)? != b.len()
        || dword(b, 4)? != 28
        || dword(b, 8)? != 1
        || dword(b, 12)? != 28
        || dword(b, 20)? != 0
        || dword(b, 28)? != start.checked_sub(28)?
        || dword(b, 32)? != 3
        || dword(b, 40)? != 16
        || !(45..=173).contains(&start)
        || end != start + target.len() + 1
        || b.len() != end + 1
        || b.get(start - 1)? != &0
        || b.get(44..start - 1)?.contains(&0)
        || b.get(start..end - 1)? != target.as_bytes()
        || b.get(end - 1..)? != [0, 0]
    {
        return None;
    }
    dword(b, 36).filter(|v| *v != 0)
}

// QQ has one additional fixed property, System.AppUserModel.ID = "QQ".
// Reject additional records, strings, properties and out-of-bounds lengths.
const APP_MODEL: [u8; 16] = [
    0x55, 0x28, 0x4c, 0x9f, 0x79, 0x9f, 0x39, 0x4b, 0xa8, 0xd0, 0xe1, 0xd4, 0x2d, 0xe1, 0xd5, 0xf3,
];
fn volume_property(mut b: &[u8], serial: usize, layout: Layout) -> Option<String> {
    let header = take(&mut b, 8)?;
    if dword(header, 0)? != b.len() + 8 || dword(header, 4)? != 0xa0000009 {
        return None;
    }
    if matches!(layout, Layout::Qq) {
        let app = take(&mut b, 53)?;
        if dword(app, 0)? != 53
            || dword(app, 4)? != 0x53505331
            || app[8..24] != APP_MODEL
            || dword(app, 24)? != 25
            || dword(app, 28)? != 5
            || app[32] != 0
            || dword(app, 33)? != 31
            || dword(app, 37)? != 3
            || app[41..47] != [b'Q', 0, b'Q', 0, 0, 0]
            || app[47..] != [0; 6]
        {
            return None;
        }
    }
    // Volume GUID (property ID 104, VT_CLSID).
    if b.len() != 61
        || dword(b, 0)? != 57
        || dword(b, 4)? != 0x53505331
        || b[8..24] != VOLUME_FORMAT
        || dword(b, 24)? != 29
        || dword(b, 28)? != 104
        || b[32] != 0
        || dword(b, 33)? != 72
        || b[53..] != [0; 8]
    {
        return None;
    }
    let id = &b[37..53];
    Some(format!(
        "{serial:08x}{{{:08x}-{:04x}-{:04x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}}}",
        dword(id, 0)?,
        word(id, 4)?,
        word(id, 6)?,
        id[8],
        id[9],
        id[10],
        id[11],
        id[12],
        id[13],
        id[14],
        id[15]
    ))
}

fn parse(bytes: &[u8], link: &Path, target: &Path, layout: Layout) -> Option<Identity> {
    // read_link has already checked the Shell Link header and CLSID.
    let mut tool = None;
    let (flags, folder) = match layout {
        Layout::Inno => {
            let entry = inno::tool(link)?;
            let shape = match inno::pair(link, target)? {
                inno::Package::Rad => (if entry.argument.is_some() { 0xb7 } else { 0x97 }, "21.0"),
                inno::Package::Ofx => (0x9b, "Program Files"),
            };
            tool = Some(entry);
            shape
        }
        Layout::Git if git_pair(link, target) => (0xf3, "Git"),
        Layout::Vlc if vlc_pair(link, target) => (0xb3, "VLC"),
        Layout::Qq
            if canonical_pair(link, target, 4)
                && link.ends_with(QQ)
                && target.ends_with(r"qq\QQ.exe") =>
        {
            (0xd3, "qq")
        }
        Layout::Xiberia
            if canonical_pair(link, target, 5)
                && link.ends_with(XIBERIA)
                && target.ends_with(r"USB Gaming Headset\CPL\XIBERIA Audio Center_x64.exe") =>
        {
            (0x93, "USB Gaming Headset")
        }
        Layout::Bcut
            if canonical_pair(link, target, 4)
                && link.ends_with(BCUT)
                && target.ends_with(r"BcutBilibili\BCUT.exe") =>
        {
            (0xd3, "BcutBilibili")
        }
        _ => return None,
    };
    let ofx = tool
        .as_ref()
        .is_some_and(|t| t.package == inno::Package::Ofx);
    if bytes.len() > if ofx { 1536 } else { 1024 }
        || dword(bytes, 20)? != flags
        || dword(bytes, 24)? != 32
        || dword(bytes, 56)? != 0
        || dword(bytes, 60)? != 1
        || bytes.get(64..HEADER)? != [0; 12]
    {
        return None;
    }
    let size = dword(bytes, 52)?;
    let path = target.to_str()?;
    let mut b = bytes.get(HEADER..)?;
    let len = word(take(&mut b, 2)?, 0)?;
    let mut ids = take(&mut b, len)?;
    if take(&mut ids, 20)? != THIS_PC {
        return None;
    }
    let drive = take(&mut ids, 25)?;
    if drive[..3] != [25, 0, 0x2f] || drive[3..6] != path.as_bytes()[..3] || drive[6..] != [0; 19] {
        return None;
    }
    let mut dirs = vec![];
    let name = target.file_name()?.to_str()?;
    let file = if ofx {
        for part in target.parent()?.components().skip(2) {
            let name = part.as_os_str().to_str()?;
            let short = match name {
                "Program Files" => "PROGRA~1",
                "ContinuumOFX" => "CONTIN~1",
                "ParticleIllusion" => "PARTIC~1",
                _ => name,
            };
            dirs.push(named_item(&mut ids, name, short, true, 0)?);
        }
        let short = match name {
            "Particle Illusion.exe" => "PARTIC~1.EXE",
            "Title Studio.exe" => "TITLES~1.EXE",
            _ => return None,
        };
        named_item(&mut ids, name, short, false, size)?
    } else {
        dirs.push(item(&mut ids, folder, true, 0)?);
        if matches!(layout, Layout::Xiberia) {
            dirs.push(item(&mut ids, "CPL", true, 0)?);
        } else if tool.is_some() && target.parent()?.ends_with("bin") {
            dirs.push(item(&mut ids, "bin", true, 0)?);
        }
        item(&mut ids, name, false, size)?
    };
    if dirs.contains(&file)
        || dirs
            .iter()
            .enumerate()
            .any(|(i, id)| dirs[..i].contains(id))
        || ids != [0, 0]
    {
        return None;
    }
    let info_len = dword(b, 0)?;
    let serial = volume_id(take(&mut b, info_len)?, path)?;
    let dir = target.parent()?;
    if let Some(t) = &tool {
        if ofx {
            if link.parent()?.components().count() != 8
                || link.ancestors().last() != target.ancestors().last()
            {
                return None;
            }
            counted(&mut b, &format!(r"..\..\..\..\..\..\{}", path.get(3..)?))?;
        } else {
            counted(&mut b, t.description)?;
        }
    }
    counted(
        &mut b,
        if matches!(layout, Layout::Git) {
            WORK
        } else {
            dir.to_str()?
        },
    )?;
    match layout {
        Layout::Git => {
            counted(&mut b, SWITCH)?;
            counted(&mut b, dir.join(ICON).to_str()?)?;
        }
        Layout::Bcut => counted(&mut b, dir.join(BCUT_ICON).to_str()?)?,
        Layout::Vlc => counted(&mut b, "-Iskins")?,
        Layout::Qq => counted(&mut b, path)?,
        Layout::Xiberia => {}
        Layout::Inno => {
            if let Some(argument) = tool?.argument {
                counted(&mut b, argument)?;
            }
        }
    }
    let tracker = take(&mut b, 96)?;
    if dword(tracker, 0)? != 96
        || dword(tracker, 4)? != 0xa0000003
        || dword(tracker, 8)? != 88
        || dword(tracker, 12)? != 0
        || tracker[32..64] != tracker[64..96]
        || tracker[32..48] == [0; 16]
        || tracker[48..64] == [0; 16]
    {
        return None;
    }
    let properties = if matches!(layout, Layout::Qq) {
        122
    } else {
        69
    };
    let volume = volume_property(take(&mut b, properties)?, serial, layout)?;
    if b != [0; 4] {
        return None;
    }
    Some(Identity {
        dirs,
        file,
        volume,
        size: size as u64,
        creation: quad(bytes, 28)?,
        modified: quad(bytes, 44)?,
        machine: tracker[16..32].try_into().ok()?,
        birth_volume: tracker[32..48].try_into().ok()?,
        object: tracker[48..64].try_into().ok()?,
    })
}

#[cfg(test)]
pub(in crate::cleanup) mod tests {
    use super::*;

    fn put(b: &mut [u8], i: usize, v: u32) {
        b[i..i + 4].copy_from_slice(&v.to_le_bytes());
    }

    fn component(name: &str, folder: bool) -> Vec<u8> {
        let mut item = vec![0; 14];
        item[2] = if folder { 0x31 } else { 0x32 };
        item[12] = if folder { 0x10 } else { 0x20 };
        item.extend(name.as_bytes());
        item.push(0);
        if !item.len().is_multiple_of(2) {
            item.push(0);
        }
        let pos = item.len() as u16;
        let mut ext = vec![0; 46];
        ext[2] = 9;
        put(&mut ext, 4, 0xbeef0004);
        ext[16] = 46;
        ext[20] = if name == "CPL" || name == "bin" {
            3
        } else if folder {
            1
        } else {
            2
        };
        ext.extend(crate::wide(name).into_iter().flat_map(u16::to_le_bytes));
        ext.extend(pos.to_le_bytes());
        ext[0] = ext.len() as u8;
        item.extend(ext);
        item[0] = item.len() as u8;
        item
    }

    pub(in crate::cleanup) fn synthetic(exe: &str, args: &str) -> Vec<u8> {
        fixture("Git", exe, 0xf3, &[WORK, args, &format!(r"C:\Git\{ICON}")])
    }

    #[test]
    fn rad_compares_the_complete_argument_and_menu_target() {
        let path = Path::new(r"C:\21.0\bin\bds.exe");
        let link = Path::new(r"C:\Programs\Embarcadero RAD Studio 10.4\Delphi 10.4.lnk");
        let sample = |arg: &str| {
            fixture(
                r"21.0\bin",
                "bds.exe",
                0xb7,
                &["This will run the Delphi 10.4 Program", r"C:\21.0\bin", arg],
            )
        };
        let bytes = sample("-pDelphi");
        let layout = switched_layout(link).unwrap();
        assert!(parse(&bytes, link, path, layout).is_some());
        for arg in [
            "",
            "-pdelphi",
            "-pDelphi ",
            "-pDelphi extra",
            "-pDelphi\0extra",
            "-pDelphi.exe",
        ] {
            assert!(parse(&sample(arg), link, path, layout).is_none());
        }
        assert!(
            parse(
                &bytes,
                Path::new(r"C:\Desktop\Delphi 10.4.lnk"),
                path,
                layout
            )
            .is_none()
        );
        assert!(
            parse(
                &bytes,
                link,
                Path::new(r"C:\other\21.0\bin\bds.exe"),
                layout
            )
            .is_none()
        );
        assert!(parse(&bytes, &link.with_file_name("XML Mapper.lnk"), path, layout).is_none());
        for n in 0..bytes.len() {
            assert!(parse(&bytes[..n], link, path, layout).is_none());
        }
    }

    pub(in crate::cleanup) fn skin(args: &str) -> Vec<u8> {
        fixture("VLC", "vlc.exe", 0xb3, &[r"C:\VLC", args])
    }

    fn fixture(folder: &str, exe: &str, flags: u32, fields: &[&str]) -> Vec<u8> {
        let mut bytes = vec![0; HEADER];
        put(&mut bytes, 0, HEADER as u32);
        bytes[4..20].copy_from_slice(&super::super::LINK_CLSID);
        put(&mut bytes, 20, flags);
        put(&mut bytes, 24, 32);
        put(&mut bytes, 60, 1);
        let mut ids = THIS_PC.to_vec();
        ids.extend([25, 0, 0x2f, b'C', b':', b'\\']);
        ids.extend([0; 19]);
        for part in folder.split('\\') {
            ids.extend(component(part, true));
        }
        ids.extend(component(exe, false));
        ids.extend([0; 2]);
        bytes.extend((ids.len() as u16).to_le_bytes());
        bytes.extend(ids);
        let path = format!(r"C:\{folder}\{exe}");
        let mut info = vec![0; 45];
        for (i, n) in [
            (4, 28),
            (8, 1),
            (12, 28),
            (16, 45),
            (28, 17),
            (32, 3),
            (36, 0x1234),
            (40, 16),
        ] {
            put(&mut info, i, n);
        }
        info.extend(path.as_bytes());
        info.extend([0; 2]);
        let n = info.len() as u32;
        put(&mut info, 0, n);
        put(&mut info, 24, n - 1);
        bytes.extend(info);
        for field in fields {
            bytes.extend((field.encode_utf16().count() as u16).to_le_bytes());
            bytes.extend(field.encode_utf16().flat_map(u16::to_le_bytes));
        }
        let mut tracker = [0; 96];
        put(&mut tracker, 0, 96);
        put(&mut tracker, 4, 0xa0000003);
        put(&mut tracker, 8, 88);
        tracker[32..].fill(1);
        bytes.extend(tracker);
        let mut prop = [0; 69];
        for (i, n) in [
            (0, 69),
            (4, 0xa0000009),
            (8, 57),
            (12, 0x53505331),
            (32, 29),
            (36, 104),
            (41, 72),
        ] {
            put(&mut prop, i, n);
        }
        prop[16..32].copy_from_slice(&VOLUME_FORMAT);
        prop[45..61].copy_from_slice(&VOLUME_FORMAT);
        bytes.extend(prop);
        bytes.extend([0; 4]);
        bytes
    }

    #[test]
    fn skin_only_accepts_one_literal_non_reset_switch_in_the_right_menu() {
        let link = Path::new(r"C:\Programs").join(VLC);
        let reset = link.with_file_name("VLC media player - reset preferences and cache files.lnk");
        let bytes = skin("-Iskins");
        let path = super::super::parse(&bytes).unwrap();
        assert!(matches!(switched_layout(&link), Some(Layout::Vlc)));
        assert!(switched_layout(&reset).is_none());
        assert!(parse(&bytes, &link, &path, Layout::Vlc).is_some());
        assert!(parse(&bytes, &reset, &path, Layout::Vlc).is_none());
        assert!(parse(&bytes, &link, &path, Layout::Git).is_none());
        for other in [
            "-Iskins ",
            " -Iskins",
            "-Iskins\0",
            "-Iskins --other",
            "-I skins",
            "--reset-config --reset-plugins-cache vlc://quit",
            "",
        ] {
            assert!(parse(&skin(other), &link, &path, Layout::Vlc).is_none());
        }
    }

    #[test]
    fn qq_requires_the_fixed_app_id_and_only_the_volume_after_it() {
        let link = Path::new(r"C:\Programs").join(QQ);
        let mut bytes = fixture("qq", "QQ.exe", 0xd3, &[r"C:\qq", r"C:\qq\QQ.exe"]);
        let path = super::super::parse(&bytes).unwrap();
        assert!(parse(&bytes, &link, &path, Layout::Qq).is_none());
        let start = bytes.len() - 69 - 4;
        let mut app = [0; 53];
        for (i, n) in [
            (0, 53),
            (4, 0x53505331),
            (24, 25),
            (28, 5),
            (33, 31),
            (37, 3),
        ] {
            put(&mut app, i, n);
        }
        app[8..24].copy_from_slice(&APP_MODEL);
        app[41..47].copy_from_slice(&[b'Q', 0, b'Q', 0, 0, 0]);
        put(&mut bytes, start, 122);
        bytes.splice(start + 8..start + 8, app);
        let id = parse(&bytes, &link, &path, Layout::Qq).unwrap();
        assert_eq!(id.volume, "00001234{446d16b1-8dad-4870-a748-402ea43d788c}");
        assert!(parse(&bytes, &link.with_file_name("other.lnk"), &path, Layout::Qq).is_none());
        for offset in [0, 8, 16, 32, 36, 40, 41, 45, 49, 51, 53, 60, 61, 69, 97] {
            let mut altered = bytes.clone();
            altered[start + offset] ^= 1;
            assert!(
                parse(&altered, &link, &path, Layout::Qq).is_none(),
                "offset {offset}"
            );
        }
    }

    #[test]
    fn headset_requires_both_directory_ids_and_a_parameter_free_menu_link() {
        let link = Path::new(r"C:\Programs").join(XIBERIA);
        let make = |folder, work| fixture(folder, "XIBERIA Audio Center_x64.exe", 0x93, &[work]);
        let work = r"C:\USB Gaming Headset\CPL";
        let bytes = make(r"USB Gaming Headset\CPL", work);
        let path = super::super::parse(&bytes).unwrap();
        let id = parse(&bytes, &link, &path, Layout::Xiberia).unwrap();
        assert_eq!((id.dirs, id.file), (vec![1, 3], 2));
        for other in [
            make(r"USB Gaming Headset\CPL", r"C:\USB Gaming Headset"),
            make(r"USB Gaming Headset\CCL", work),
            make("USB Gaming Headset", work),
        ] {
            assert!(parse(&other, &link, &path, Layout::Xiberia).is_none());
        }
        let mut other = bytes.clone();
        put(&mut other, 20, 0xb3);
        assert!(parse(&other, &link, &path, Layout::Xiberia).is_none());
        for n in 0..bytes.len() {
            assert!(parse(&bytes[..n], &link, &path, Layout::Xiberia).is_none());
        }
    }

    #[test]
    fn exact_terminal_pair_and_only_the_fixed_literal_switch() {
        for (name, exe) in [(BASH, "git-bash.exe"), (CMD, "git-cmd.exe")] {
            let link = Path::new(r"C:\Programs").join(name);
            let bytes = synthetic(exe, SWITCH);
            let path = super::super::parse(&bytes).unwrap();
            let id = parse(&bytes, &link, &path, Layout::Git).unwrap();
            assert_eq!(id.volume, "00001234{446d16b1-8dad-4870-a748-402ea43d788c}");
            assert_eq!((id.dirs, id.file), (vec![1], 2));
            assert!(!git_pair(&link.with_file_name("Git.lnk"), &path));
            assert!(!git_pair(&link, &Path::new(r"C:\Shared\Git").join(exe)));
            assert!(!git_pair(&link, &path.with_file_name("cmd.exe")));
            assert!(!git_pair(
                &link,
                &path.with_file_name(if name == BASH {
                    "git-cmd.exe"
                } else {
                    "git-bash.exe"
                })
            ));
            for argv in [
                "",
                " --cd-to-home",
                "--cd-to-home ",
                "--cd-to-home --extra",
                "--cd-to-home\0",
                "--CD-TO-HOME",
                "--cd-to-home\t",
                "--cd=~",
            ] {
                assert!(parse(&synthetic(exe, argv), &link, &path, Layout::Git).is_none());
            }
        }
    }

    #[test]
    fn reject_mixed_id_list_link_info_strings_and_extra_blocks() {
        let link = Path::new(r"C:\Programs\Git\Git Bash.lnk");
        let bytes = synthetic("git-bash.exe", SWITCH);
        let path = super::super::parse(&bytes).unwrap();
        let info = HEADER + 2 + word(&bytes, HEADER).unwrap();
        let strings = info + dword(&bytes, info).unwrap();
        let tail = bytes.len() - 96 - 69 - 4;
        for i in [
            20,
            21,
            60,
            78,
            101,
            137,
            211,
            271,
            info + 8,
            info + 45,
            strings + 2,
            strings + 72,
            tail + 4,
            tail + 32,
            tail + 96 + 16,
            tail + 96 + 41,
            bytes.len() - 1,
        ] {
            let mut other = bytes.clone();
            other[i] ^= 1;
            assert!(
                parse(&other, link, &path, Layout::Git).is_none(),
                "offset {i}"
            );
        }
        for n in 0..bytes.len() {
            assert!(parse(&bytes[..n], link, &path, Layout::Git).is_none());
        }
        let mut extra = bytes;
        extra.extend([0; 4]);
        assert!(parse(&extra, link, &path, Layout::Git).is_none());
    }

    #[test]
    fn bcut_requires_the_exact_parameter_free_layout() {
        let link = Path::new(r"C:\Programs\必剪.lnk");
        let work = r"C:\BcutBilibili";
        let icon = r"C:\BcutBilibili\BCUT_Deskpic.ico";
        let make = |flags, fields: &[&str]| fixture("BcutBilibili", "BCUT.exe", flags, fields);
        let bytes = make(0xd3, &[work, icon]);
        let path = super::super::parse(&bytes).unwrap();
        let id = parse(&bytes, link, &path, Layout::Bcut).unwrap();
        assert_eq!((id.dirs, id.file), (vec![1], 2));
        assert!(parse(&bytes, link, &path, Layout::Git).is_none());
        assert!(
            parse(
                &bytes,
                &link.with_file_name("BCUT.lnk"),
                &path,
                Layout::Bcut
            )
            .is_none()
        );
        assert!(
            parse(
                &bytes,
                link,
                &path.with_file_name("Other.exe"),
                Layout::Bcut
            )
            .is_none()
        );
        for other in [
            make(0xf3, &[work, SWITCH, icon]),
            make(0xd3, &[work, SWITCH, icon]),
            make(0xd3, &[WORK, icon]),
            make(0xd3, &[work, r"C:\Other\BCUT_Deskpic.ico"]),
            make(0xd3, &[work, icon, ""]),
        ] {
            assert!(parse(&other, link, &path, Layout::Bcut).is_none());
        }
    }
}
