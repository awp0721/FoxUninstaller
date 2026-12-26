//! Synchronous WinHTTP calls for the update worker. No launch-time network I/O.
use super::{MAX_EXE, version};
use crate::wide;
use std::{
    ffi::c_void,
    mem::{size_of, size_of_val},
    ptr::{from_mut, from_ref, null, null_mut},
    time::{Duration, Instant},
};
use windows_sys::{
    Win32::{Foundation::GetLastError, Networking::WinHttp::*},
    core::w,
};

const MAX_FEED: usize = 2 * 1024 * 1024;
const BAD_REDIRECT: &str = "GitHub 返回了不受支持的下载地址，已停止更新。";
const TIMEOUT: &str = "连接 GitHub 超时，请稍后重试。";

pub(super) fn releases() -> Result<Vec<u8>, String> {
    get(
        "api.github.com",
        "/repos/awp0721/FoxUninstaller/releases?per_page=15".into(),
        None,
        &mut |_| {},
    )
}

pub(super) fn latest() -> Result<Vec<u8>, String> {
    get(
        "api.github.com",
        "/repos/awp0721/FoxUninstaller/releases/latest".into(),
        None,
        &mut |_| {},
    )
}

pub(super) fn download(
    tag: &str,
    size: usize,
    progress: &mut dyn FnMut(usize),
) -> Result<Vec<u8>, String> {
    let Some([a, b, c]) = version(tag) else {
        return Err("更新版本号无效。".into());
    };
    if tag != format!("v{a}.{b}.{c}") || !(1..=MAX_EXE).contains(&size) {
        return Err("更新版本号或文件大小无效。".into());
    }
    get(
        "github.com",
        format!("/awp0721/FoxUninstaller/releases/download/{tag}/FoxUninstaller.exe"),
        Some(size),
        progress,
    )
}

struct Handle(*mut c_void);

impl Drop for Handle {
    fn drop(&mut self) {
        unsafe {
            WinHttpCloseHandle(self.0);
        }
    }
}

fn network_error() -> String {
    match unsafe { GetLastError() } {
        ERROR_WINHTTP_TIMEOUT => TIMEOUT.into(),
        ERROR_WINHTTP_SECURE_FAILURE | ERROR_WINHTTP_SECURE_FAILURE_PROXY => {
            "无法验证安全连接，请检查系统时间和证书。".into()
        }
        code => format!("无法连接 GitHub，请检查网络或代理设置（WinHTTP {code}）。"),
    }
}

fn check(result: i32) -> Result<(), String> {
    if result == 0 {
        Err(network_error())
    } else {
        Ok(())
    }
}

impl Handle {
    fn new(raw: *mut c_void) -> Result<Self, String> {
        if raw.is_null() {
            Err(network_error())
        } else {
            Ok(Self(raw))
        }
    }

    fn status(&self) -> Result<u32, String> {
        let mut status = 0u32;
        let mut size = size_of::<u32>() as u32;
        check(unsafe {
            WinHttpQueryHeaders(
                self.0,
                WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
                null(),
                from_mut(&mut status).cast(),
                &mut size,
                null_mut(),
            )
        })?;
        Ok(status)
    }

    fn redirect(&self) -> Result<(&'static str, String), String> {
        // Keep signed resource URLs in memory only. Never expose tokens in errors.
        let mut buf = [0u16; 8192];
        let mut size = size_of_val(&buf) as u32;
        if unsafe {
            WinHttpQueryHeaders(
                self.0,
                WINHTTP_QUERY_LOCATION,
                null(),
                buf.as_mut_ptr().cast(),
                &mut size,
                null_mut(),
            )
        } == 0
        {
            return Err(BAD_REDIRECT.into());
        }
        let location = String::from_utf16(&buf[..size as usize / 2]).map_err(|_| BAD_REDIRECT)?;
        asset_destination(&location).ok_or_else(|| BAD_REDIRECT.into())
    }
}

// Each hop from the fixed repository URL must stay on GitHub's release storage.
// Pass a constant host and a separate origin-form path to WinHTTP.
fn asset_destination(url: &str) -> Option<(&'static str, String)> {
    let rest = url.strip_prefix("https://")?;
    let (host, path) = rest.split_at(rest.find('/')?);
    let trusted = [
        "release-assets.githubusercontent.com",
        "objects.githubusercontent.com",
        "github-releases.githubusercontent.com",
    ]
    .into_iter()
    .find(|h| h.eq_ignore_ascii_case(host))?;
    if path.len() < 2
        || path.starts_with("//")
        || path.contains(['\\', '#'])
        || !path.bytes().all(|b| b.is_ascii_graphic())
    {
        return None;
    }
    Some((trusted, path.to_owned()))
}

fn get(
    mut host: &'static str,
    mut path: String,
    expected: Option<usize>,
    progress: &mut dyn FnMut(usize),
) -> Result<Vec<u8>, String> {
    let started = Instant::now();
    let timeout = Duration::from_secs(if expected.is_some() { 120 } else { 30 });
    let session = Handle::new(unsafe {
        WinHttpOpen(
            w!("FoxUninstaller"),
            WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
            null(),
            null(),
            0,
        )
    })?;
    check(unsafe { WinHttpSetTimeouts(session.0, 5000, 6000, 8000, 15000) })?;
    let mut redirects_left = if expected.is_some() { 3 } else { 0 };
    loop {
        if started.elapsed() >= timeout {
            return Err(TIMEOUT.into());
        }
        let connection =
            Handle::new(unsafe { WinHttpConnect(session.0, wide(host).as_ptr(), 443, 0) })?;
        // The signed query must be passed through without re-encoding.
        let request = Handle::new(unsafe {
            WinHttpOpenRequest(
                connection.0,
                w!("GET"),
                wide(&path).as_ptr(),
                null(),
                null(),
                null(),
                WINHTTP_FLAG_SECURE | WINHTTP_FLAG_ESCAPE_DISABLE_QUERY,
            )
        })?;
        let disabled =
            WINHTTP_DISABLE_REDIRECTS | WINHTTP_DISABLE_COOKIES | WINHTTP_DISABLE_AUTHENTICATION;
        unsafe {
            check(WinHttpSetOption(
                request.0,
                WINHTTP_OPTION_DISABLE_FEATURE,
                from_ref(&disabled).cast(),
                size_of_val(&disabled) as u32,
            ))?;
            check(WinHttpSendRequest(request.0, null(), 0, null(), 0, 0, 0))?;
            check(WinHttpReceiveResponse(request.0, null_mut()))?;
        }
        match request.status()? {
            200 => {
                return read_body(expected, progress, |buf| {
                    if started.elapsed() >= timeout {
                        return Err(TIMEOUT.into());
                    }
                    let mut count = 0;
                    check(unsafe {
                        WinHttpReadData(
                            request.0,
                            buf.as_mut_ptr().cast(),
                            buf.len() as u32,
                            &mut count,
                        )
                    })?;
                    Ok(count as usize)
                });
            }
            301 | 302 | 303 | 307 | 308 if redirects_left > 0 => {
                (host, path) = request.redirect()?;
                redirects_left -= 1;
            }
            300..=399 => return Err(BAD_REDIRECT.into()),
            403 | 429 => return Err("GitHub 拒绝访问或已限制请求频率，请稍后重试。".into()),
            code => return Err(format!("未能从 GitHub 获取更新（HTTP {code}）。")),
        }
    }
}

fn read_body(
    expected: Option<usize>,
    progress: &mut dyn FnMut(usize),
    mut receive: impl FnMut(&mut [u8]) -> Result<usize, String>,
) -> Result<Vec<u8>, String> {
    let max = expected.unwrap_or(MAX_FEED);
    let mut body = Vec::with_capacity(expected.unwrap_or(8192));
    let mut chunk = [0u8; 32 * 1024];
    let mut reported = 0;
    loop {
        let n = receive(&mut chunk)?;
        if n == 0 {
            if body.is_empty() || expected.is_some_and(|size| body.len() != size) {
                return Err("GitHub 返回的内容不完整，请重新下载。".into());
            }
            if expected.is_some() {
                progress(body.len());
            }
            return Ok(body);
        }
        if n > max - body.len() {
            return Err("GitHub 返回的数据超过预期大小，已停止下载。".into());
        }
        body.extend_from_slice(&chunk[..n]);
        if expected.is_some() && body.len() < max && body.len() - reported >= chunk.len() {
            reported = body.len();
            progress(reported);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_exact_https_storage_hosts_and_unchanged_queries() {
        let url = "https://release-assets.githubusercontent.com/github-production-release-asset/1/file?sig=a%2Fb%3D&sp=r";
        let (host, path) = asset_destination(url).unwrap();
        assert_eq!(format!("https://{host}{path}"), url);
        for other in [
            "http://release-assets.githubusercontent.com/x",
            "https://release-assets.githubusercontent.com.evil.example/x",
            "https://release-assets.githubusercontent.com@localhost/x",
            "https://release-assets.githubusercontent.com:8080/x",
            "https://objects.githubusercontent.com//localhost/x",
            "https://objects.githubusercontent.com/path\r\nHost: example",
            "https://objects.githubusercontent.com/path\\bad",
            "https://127.0.0.1/x",
            "/relative",
        ] {
            assert!(asset_destination(other).is_none());
        }
    }

    #[test]
    fn stream_rejects_short_empty_and_oversized_responses() {
        let read = |size, bytes: &[u8]| {
            let mut stream = bytes;
            read_body(size, &mut |_| {}, |buf| {
                std::io::Read::read(&mut stream, buf).map_err(|e| e.to_string())
            })
        };
        assert!(read(Some(5), b"data").is_err());
        assert!(read(Some(3), b"data").is_err());
        assert!(read(None, b"").is_err());
        assert!(read(None, &vec![0; MAX_FEED + 1]).is_err());
        assert_eq!(read(Some(4), b"data").unwrap(), b"data");
    }
}
