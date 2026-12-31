//! Shared Windows user protection for local records. Each record type sets its own size limit.
use std::{
    io,
    ptr::{null, null_mut},
};
use windows_sys::Win32::{
    Foundation::{
        CloseHandle, ERROR_FILE_NOT_FOUND, ERROR_PATH_NOT_FOUND, ERROR_SUCCESS, HANDLE, LocalFree,
        SYSTEMTIME, WAIT_ABANDONED, WAIT_OBJECT_0,
    },
    Security::Cryptography::*,
    System::{
        Registry::*,
        SystemInformation::GetLocalTime,
        Threading::{CreateMutexW, ReleaseMutex, WaitForSingleObject},
    },
};

pub const KEY: &str = r"Software\FoxUninstaller";

pub(crate) fn sha256(bytes: &[u8]) -> Result<String, String> {
    let len = u32::try_from(bytes.len()).map_err(|_| "待校验的内容过大。")?;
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

// Serialize the read-modify-write cycle across portable copies in this session.
// The brief lock never wraps a dialog, uninstaller or filesystem operation.
pub struct WriteLock(HANDLE);
impl WriteLock {
    pub fn enter(name: &str, busy: &'static str) -> io::Result<Self> {
        unsafe {
            let h = CreateMutexW(null(), 0, crate::wide(name).as_ptr());
            if h.is_null() {
                return Err(io::Error::last_os_error());
            }
            if !matches!(WaitForSingleObject(h, 2500), WAIT_OBJECT_0 | WAIT_ABANDONED) {
                CloseHandle(h);
                return Err(io::Error::other(busy));
            }
            Ok(Self(h))
        }
    }
}
impl Drop for WriteLock {
    fn drop(&mut self) {
        unsafe {
            ReleaseMutex(self.0);
            CloseHandle(self.0);
        }
    }
}

// Read a single value with a hard bound. Do not follow a length read with
// an unbounded allocation or mistake an unreadable value for a new profile.
pub fn read(key: &str, value: &str, limit: usize) -> io::Result<Option<Vec<u8>>> {
    let mut len: u32 = limit.try_into().map_err(|_| invalid())?;
    let mut bytes = vec![0; limit];
    let rc = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            crate::wide(key).as_ptr(),
            crate::wide(value).as_ptr(),
            RRF_RT_REG_BINARY,
            null_mut(),
            bytes.as_mut_ptr().cast(),
            &mut len,
        )
    };
    match rc {
        ERROR_FILE_NOT_FOUND | ERROR_PATH_NOT_FOUND => Ok(None),
        ERROR_SUCCESS => {
            bytes.truncate(len as usize);
            Ok(Some(bytes))
        }
        _ => Err(io::Error::from_raw_os_error(rc as i32)),
    }
}

pub fn write(key: &str, value: &str, bytes: &[u8]) -> io::Result<()> {
    let len = bytes.len().try_into().map_err(|_| invalid())?;
    let rc = unsafe {
        RegSetKeyValueW(
            HKEY_CURRENT_USER,
            crate::wide(key).as_ptr(),
            crate::wide(value).as_ptr(),
            REG_BINARY,
            bytes.as_ptr().cast(),
            len,
        )
    };
    if rc == ERROR_SUCCESS {
        Ok(())
    } else {
        Err(io::Error::from_raw_os_error(rc as i32))
    }
}

pub fn clear(key: &str, value: &str) -> io::Result<()> {
    match unsafe {
        RegDeleteKeyValueW(
            HKEY_CURRENT_USER,
            crate::wide(key).as_ptr(),
            crate::wide(value).as_ptr(),
        )
    } {
        ERROR_SUCCESS | ERROR_FILE_NOT_FOUND | ERROR_PATH_NOT_FOUND => Ok(()),
        rc => Err(io::Error::from_raw_os_error(rc as i32)),
    }
}

pub fn valid_time(time: &str) -> bool {
    let Some((date, clock)) = time.split_once(' ') else {
        return false;
    };
    let part = |s: &str, limit| {
        s.len() == 2
            && s.bytes().all(|b| b.is_ascii_digit())
            && s.parse::<u8>().is_ok_and(|v| v < limit)
    };
    let mut parts = clock.split(':');
    !date.is_empty()
        && crate::catalog::display_date(date) == date
        && parts.next().is_some_and(|p| part(p, 24))
        && parts.next().is_some_and(|p| part(p, 60))
        && parts.next().is_none_or(|p| part(p, 60))
        && parts.next().is_none()
}

fn invalid() -> io::Error {
    io::Error::other("本地记录为空、超出限制或无法读取。")
}

pub fn protect(mut bytes: Vec<u8>, seal: bool, limit: u64) -> io::Result<Vec<u8>> {
    if bytes.is_empty() || bytes.len() as u64 > limit {
        return Err(invalid());
    }
    let input = CRYPT_INTEGER_BLOB {
        cbData: bytes.len() as u32,
        pbData: bytes.as_mut_ptr(),
    };
    let mut output = CRYPT_INTEGER_BLOB::default();
    let ok = unsafe {
        if seal {
            CryptProtectData(
                &input,
                null(),
                null(),
                null(),
                null(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut output,
            )
        } else {
            CryptUnprotectData(
                &input,
                null_mut(),
                null(),
                null(),
                null(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut output,
            )
        }
    };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    if output.pbData.is_null() {
        return Err(invalid());
    }
    let result =
        unsafe { std::slice::from_raw_parts(output.pbData, output.cbData as usize).to_vec() };
    unsafe {
        LocalFree(output.pbData.cast());
    }
    if result.is_empty() || result.len() as u64 > limit {
        return Err(invalid());
    }
    Ok(result)
}
pub fn timestamp() -> String {
    let mut t = SYSTEMTIME::default();
    unsafe { GetLocalTime(&mut t) }
    format!(
        "{:04}-{:02}-{:02} {:02}:{:02}:{:02}",
        t.wYear, t.wMonth, t.wDay, t.wHour, t.wMinute, t.wSecond
    )
}
