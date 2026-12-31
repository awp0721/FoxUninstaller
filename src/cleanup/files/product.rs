//! Read-only corroboration for an already registered local program. Version
//! strings never supply paths, commands or candidates. They are not signatures.
use super::*;
use std::ptr::null_mut;

#[derive(Default)]
pub(in crate::cleanup) struct Product {
    pub company: String,
    pub name: String,
    pub description: String,
    pub original: String,
    pub version: String,
}

pub(in crate::cleanup) fn read(path: &Path) -> Option<Product> {
    identified(path).map(|(info, _)| info)
}

pub(in crate::cleanup) fn open_image(path: &Path) -> Option<(Vec<File>, File, Stamp)> {
    let pins = parents(path).ok()?;
    let file = File::options()
        .read(true)
        .share_mode(FILE_SHARE_READ)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_OPEN_NO_RECALL)
        .open(path)
        .ok()?;
    let before = identity(&file, false).ok()?;
    if file.metadata().ok()?.file_attributes()
        & (FILE_ATTRIBUTE_OFFLINE
            | FILE_ATTRIBUTE_RECALL_ON_OPEN
            | FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS)
        != 0
    {
        return None;
    }
    Some((pins, file, before))
}

pub(in crate::cleanup) fn image_id(s: &Stamp) -> Option<String> {
    crate::local::sha256(format!("{}\n{}", s.identity, s.revision).as_bytes()).ok()
}

// Keep all handles open through the registry rename. A missing program is
// a distinct state, never permission to accept a new file in its place.
pub(in crate::cleanup) struct PinnedImage {
    _parents: Vec<File>,
    _file: Option<File>,
    pub id: String,
}

pub(in crate::cleanup) fn pin_image(path: &Path) -> Option<PinnedImage> {
    if !fixed(path.ancestors().last()?) {
        return None;
    }
    if let Some((dirs, file, stamp)) = open_image(path) {
        return Some(PinnedImage {
            _parents: dirs,
            _file: Some(file),
            id: image_id(&stamp)?,
        });
    }
    Some(PinnedImage {
        _parents: pin_missing(path).ok()?,
        _file: None,
        id: "missing".into(),
    })
}

pub(in crate::cleanup) fn identified(path: &Path) -> Option<(Product, Stamp)> {
    let (_pins, file, before) = open_image(path)?;
    let raw = crate::wide(path.to_str()?);
    // No language fallback to a separate MUI. Both calls use the same flags
    // and complete filename while the file and each parent are pinned.
    let size = unsafe { GetFileVersionInfoSizeExW(0, raw.as_ptr(), null_mut()) };
    if size == 0 || size > 1024 * 1024 {
        return None;
    }
    let mut data = vec![0u32; (size as usize).div_ceil(4)];
    let base = data.as_mut_ptr().cast();
    if unsafe { GetFileVersionInfoExW(0, raw.as_ptr(), 0, size, base) } == 0 {
        return None;
    }
    // Translation lengths count bytes. String lengths count UTF-16 code
    // units. Bounds-check the returned subrange before using either.
    let field = |key: &str, unit: usize| -> Option<&[u16]> {
        let mut ptr = null_mut();
        let mut len = 0;
        if unsafe { VerQueryValueW(base, crate::wide(key).as_ptr(), &mut ptr, &mut len) } == 0 {
            return None;
        }
        let offset = (ptr as usize).checked_sub(base as usize)?;
        let bytes = (len as usize).checked_mul(unit)?;
        if offset % 2 != 0
            || bytes % 2 != 0
            || bytes > 2048
            || offset.checked_add(bytes)? > size as usize
        {
            return None;
        }
        // The allocation is DWORD-aligned, initialized and still live.
        Some(unsafe {
            std::slice::from_raw_parts(data.as_ptr().cast::<u8>().add(offset).cast(), bytes / 2)
        })
    };
    // Do not pick a convenient language out of conflicting resource tables.
    let &[lang, cp] = field(r"\VarFileInfo\Translation", 1)? else {
        return None;
    };
    let string = |name: &str| -> Option<String> {
        let key = format!(r"\StringFileInfo\{lang:04x}{cp:04x}\{name}");
        let chars = field(&key, 2)?.strip_suffix(&[0])?;
        let value = String::from_utf16(chars).ok()?;
        super::super::rules::clean_text(&value).then_some(value)
    };
    let info = Product {
        company: string("CompanyName").unwrap_or_default(),
        name: string("ProductName").unwrap_or_default(),
        description: string("FileDescription").unwrap_or_default(),
        original: string("OriginalFilename").unwrap_or_default(),
        version: string("ProductVersion").unwrap_or_default(),
    };
    (identity(&file, false).ok()? == before).then_some((info, before))
}
