//! Read-only access for supplemental evidence. Each path component is
//! opened separately so an intermediate registry link is rejected too.
use super::*;
use windows_sys::Win32::Foundation::ERROR_MORE_DATA;

pub(in crate::cleanup) struct Reader {
    key: Key,
    view: u32,
}

impl Reader {
    pub fn last_write(&self) -> io::Result<u64> {
        self.key.last_write()
    }

    // Service configuration must be checked before any environment expansion.
    pub fn raw(&self, name: &str) -> io::Result<Option<(u32, Vec<u8>)>> {
        self.key.bounded_value(name, 16 * 1024)
    }

    // Evidence used to authorize an action must be a literal string with
    // exactly one terminator. Do not expand variables or trim bad storage.
    pub fn strict_string(&self, name: &str) -> io::Result<String> {
        let Some((REG_SZ, bytes)) = self.key.bounded_value(name, 4096)? else {
            return Err(invalid());
        };
        let text = registry::decode_text(REG_SZ, &bytes).ok_or_else(invalid)?;
        if bytes.len() != 2 * (text.encode_utf16().count() + 1) {
            return Err(invalid());
        }
        Ok(text)
    }

    pub fn run_value(&self, name: &str) -> io::Result<Vec<u8>> {
        let Some((REG_SZ, bytes)) = self.key.bounded_value(name, 522)? else {
            return Err(invalid());
        };
        Ok(bytes)
    }

    pub fn open(user: bool, view: u32, path: &str) -> io::Result<Self> {
        if path
            .split('\\')
            .any(|s| s.is_empty() || s.contains('\0') || is_isolated(s))
        {
            return Err(invalid());
        }
        let key = Key::open(
            &KeyPath {
                user,
                view,
                path: path.into(),
                registration: false,
            },
            KEY_READ,
        )?;
        Ok(Self { key, view })
    }

    pub fn child(&self, part: &str) -> io::Result<Self> {
        self.open_child(part, KEY_READ)
    }

    // Query one named value. Retain the registry-link check even on a
    // restricted handle, never request enumeration or write access here.
    pub fn query_child(&self, part: &str) -> io::Result<Self> {
        self.open_child(part, KEY_QUERY_VALUE)
    }

    fn open_child(&self, part: &str, access: u32) -> io::Result<Self> {
        if part.is_empty() || part.contains(['\\', '\0']) || is_isolated(part) {
            return Err(invalid());
        }
        let key = Key::child(self.key.0, part, access, self.view)?;
        Ok(Self {
            key,
            view: self.view,
        })
    }

    pub fn name(&self, index: u32, values: bool) -> io::Result<Option<String>> {
        self.key.name(index, values)
    }
}

impl Key {
    pub(super) fn name(&self, index: u32, values: bool) -> io::Result<Option<String>> {
        let mut buf = [0u16; 1024];
        let mut len = buf.len() as u32;
        let rc = unsafe {
            if values {
                RegEnumValueW(
                    self.0,
                    index,
                    buf.as_mut_ptr(),
                    &mut len,
                    null_mut(),
                    null_mut(),
                    null_mut(),
                    null_mut(),
                )
            } else {
                RegEnumKeyExW(
                    self.0,
                    index,
                    buf.as_mut_ptr(),
                    &mut len,
                    null_mut(),
                    null_mut(),
                    null_mut(),
                    null_mut(),
                )
            }
        };
        if rc == ERROR_NO_MORE_ITEMS {
            return Ok(None);
        }
        result(rc)?;
        let name = String::from_utf16(&buf[..len as usize]).map_err(|_| invalid())?;
        if name.contains('\0') {
            return Err(invalid());
        }
        Ok(Some(name))
    }
}

impl Reader {
    pub fn number(&self, name: &str) -> io::Result<Option<u32>> {
        match self.key.value(name)? {
            Some((REG_DWORD, b)) => Ok(Some(u32::from_le_bytes(
                b.try_into().map_err(|_| invalid())?,
            ))),
            None => Ok(None),
            _ => Err(invalid()),
        }
    }

    pub fn text(&self, name: &str) -> io::Result<Option<String>> {
        let mut kind = 0;
        let mut len = 0;
        let name = wide(name);
        let query = |data, len: &mut u32, kind: &mut u32| unsafe {
            RegQueryValueExW(self.key.0, name.as_ptr(), null_mut(), kind, data, len)
        };
        match query(null_mut(), &mut len, &mut kind) {
            ERROR_FILE_NOT_FOUND => return Ok(None),
            rc => result(rc)?,
        }
        if !matches!(kind, REG_SZ | REG_EXPAND_SZ) || len == 0 {
            return Ok(None);
        }
        if len > 65536 {
            return Err(io::Error::from_raw_os_error(ERROR_MORE_DATA as i32));
        }
        let mut buf = vec![0; len as usize];
        result(query(buf.as_mut_ptr(), &mut len, &mut kind))?;
        buf.truncate(len as usize);
        registry::decode_text(kind, &buf)
            .map(Some)
            .ok_or_else(invalid)
    }
}
