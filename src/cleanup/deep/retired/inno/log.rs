//! Narrow reader for the Unicode uninstall records of two installer builds.
//! Verify framing and checksums before accepting any record. CRC only checks
//! integrity. Ownership also needs live binary, registration and link checks.
use super::{Package, Path};

fn u32_at(b: &[u8], offset: usize) -> Option<u32> {
    Some(u32::from_le_bytes(
        b.get(offset..offset + 4)?.try_into().ok()?,
    ))
}

fn take<'a>(b: &mut &'a [u8], n: usize) -> Option<&'a [u8]> {
    let (head, rest) = b.split_at_checked(n)?;
    *b = rest;
    Some(head)
}

fn crc(bytes: &[u8]) -> u32 {
    let mut v = u32::MAX;
    for &b in bytes {
        v ^= u32::from(b);
        for _ in 0..8 {
            v = (v >> 1) ^ (0xedb88320 & 0u32.wrapping_sub(v & 1));
        }
    }
    !v
}

fn field(bytes: &[u8], expected: &str) -> bool {
    bytes
        .strip_prefix(expected.as_bytes())
        .is_some_and(|tail| !tail.is_empty() && tail.iter().all(|&b| b == 0))
}

pub(super) fn confirm(pkg: Package, mut bytes: &[u8], link: &Path, image: &Path) -> Option<()> {
    let len = bytes.len();
    let header = take(&mut bytes, 448)?;
    let (format, title, flags, program_flags) = match pkg {
        Package::Rad => (
            "Inno Setup Uninstall Log (b)",
            "Embarcadero Delphi 10.4 Lite v16.0",
            53,
            0,
        ),
        Package::Ofx => (
            "Inno Setup Uninstall Log (b) 64-bit",
            "Boris FX Continuum 2024 Plug-ins for OpenFX",
            161,
            2048,
        ),
    };
    let count = u32_at(header, 324)?;
    if !field(&header[..64], format)
        || !field(&header[64..192], pkg.key().strip_suffix("_is1")?)
        || !field(&header[192..320], title)
        || u32_at(header, 320)? != 1048
        || !(2..=50000).contains(&count)
        || u32_at(header, 328)? as usize != len
        || u32_at(header, 332)? != flags
        || header[336..444].iter().any(|&b| b != 0)
        || crc(&header[..444]) != u32_at(header, 444)?
    {
        return None;
    }
    let mut stream = Vec::with_capacity(len);
    while !bytes.is_empty() {
        let block = take(&mut bytes, 12)?;
        let n = u32_at(block, 0)?;
        if !(1..=4096).contains(&n) || u32_at(block, 4)? != !n {
            return None;
        }
        let part = take(&mut bytes, n as usize)?;
        if crc(part) != u32_at(block, 8)? {
            return None;
        }
        stream.extend_from_slice(part);
    }
    let mut records = stream.as_slice();
    let mut menu = false;
    let mut file = false;
    for _ in 0..count {
        let rec = take(&mut records, 10)?;
        let op = u16::from_le_bytes(rec[..2].try_into().ok()?);
        let flags = u32_at(rec, 2)?;
        let mut data = take(&mut records, u32_at(rec, 6)? as usize)?;
        if op != 0x82 {
            continue;
        }
        // A DeleteFile record begins with a counted Unicode string. A
        // substring in a command, registry payload or second field is inert.
        if take(&mut data, 1)? != [0xfe] {
            return None;
        }
        let size = (u32_at(take(&mut data, 4)?, 0)? as i32).checked_neg()?;
        if !(2..=65534).contains(&size) || size % 2 != 0 {
            return None;
        }
        let path = String::from_utf16(
            &take(&mut data, size as usize)?
                .as_chunks::<2>()
                .0
                .iter()
                .copied()
                .map(u16::from_le_bytes)
                .collect::<Vec<_>>(),
        )
        .ok()?;
        if path.contains('\0') || data.last() != Some(&0xff) {
            return None;
        }
        if path.eq_ignore_ascii_case(link.to_str()?) {
            if menu || flags != 32 || data != [0xff] {
                return None;
            }
            menu = true;
        } else if path.eq_ignore_ascii_case(image.to_str()?) {
            if file
                || flags != program_flags
                || data
                    != [
                        0xfe, 0, 0, 0, 0, 0xfe, 0, 0, 0, 0, 0xfe, 0, 0, 0, 0, 0xfe, 0, 0, 0, 0,
                        0xff,
                    ]
            {
                return None;
            }
            file = true;
        }
    }
    (menu && file && records.is_empty()).then_some(())
}

#[cfg(test)]
mod tests {
    use super::*;
    const MENU: &str = r"C:\Programs\Tool.lnk";
    const IMAGE: &str = r"D:\21.0\UninsHs.exe";
    fn record(s: &str, flags: u32) -> Vec<u8> {
        let path: Vec<_> = s.encode_utf16().flat_map(u16::to_le_bytes).collect();
        let mut data = vec![0xfe];
        data.extend((-(path.len() as i32)).to_le_bytes());
        data.extend(path);
        if flags == 0 {
            data.extend([0xfe, 0, 0, 0, 0].repeat(4));
        }
        data.push(0xff);
        let mut bytes = vec![0x82, 0];
        bytes.extend(flags.to_le_bytes());
        bytes.extend((data.len() as u32).to_le_bytes());
        bytes.extend(data);
        bytes
    }
    fn sample(records: &[Vec<u8>]) -> Vec<u8> {
        let mut b = vec![0; 448];
        for (off, s) in [
            (0, "Inno Setup Uninstall Log (b)"),
            (64, Package::Rad.key().strip_suffix("_is1").unwrap()),
            (192, "Embarcadero Delphi 10.4 Lite v16.0"),
        ] {
            b[off..off + s.len()].copy_from_slice(s.as_bytes());
        }
        for chunk in records.concat().chunks(31) {
            let n = chunk.len() as u32;
            b.extend(n.to_le_bytes());
            b.extend((!n).to_le_bytes());
            b.extend(crc(chunk).to_le_bytes());
            b.extend(chunk);
        }
        for (off, n) in [
            (320, 1048u32),
            (324, records.len() as u32),
            (328, b.len() as u32),
            (332, 53),
        ] {
            b[off..off + 4].copy_from_slice(&n.to_le_bytes());
        }
        let sum = crc(&b[..444]);
        b[444..448].copy_from_slice(&sum.to_le_bytes());
        b
    }
    #[test]
    fn exact_unique_records_across_blocks_only() {
        assert_eq!(crc(b"123456789"), 0xcbf43926);
        let matches =
            |b: &[u8]| confirm(Package::Rad, b, Path::new(MENU), Path::new(IMAGE)).is_some();
        let good = sample(&[record(IMAGE, 0), record(MENU, 32)]);
        assert!(matches(&good));
        assert!(confirm(Package::Ofx, &good, Path::new(MENU), Path::new(IMAGE)).is_none());
        for i in 0..good.len() {
            assert!(!matches(&good[..i]));
            let mut bad = good.clone();
            bad[i] ^= 1;
            assert!(!matches(&bad));
        }
        let mut wrong = record(MENU, 32);
        wrong[0] = 0x81;
        for bad in [
            wrong,
            record(MENU, 1),
            record(&format!("{MENU}.old"), 32),
            record(&format!("{MENU}\0"), 32),
        ] {
            assert!(!matches(&sample(&[record(IMAGE, 0), bad])));
        }
        assert!(!matches(&sample(&[
            record(IMAGE, 0),
            record(MENU, 32),
            record(&MENU.to_lowercase(), 32)
        ])));
    }
}
