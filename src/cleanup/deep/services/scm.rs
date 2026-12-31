//! Local SCM only. No CreateService, ControlService, StartService, DeleteService
//! or device-management writes. Query and change through the same open handle.
use super::{CHANGED, OWNER, Review, Stamp, UNKNOWN, Unit, registration};
use crate::wide;
use std::{
    io,
    ptr::{null, null_mut},
};
use windows_sys::Win32::{
    Devices::DeviceAndDriverInstallation::{
        CM_GETIDLIST_DONOTGENERATE, CM_GETIDLIST_FILTER_SERVICE, CM_Get_Device_ID_ListW, CR_SUCCESS,
    },
    System::Services::*,
};

const DEPENDENCY: &str = "其他服务或设备可能依赖此项，已保护。";
const COMPLEX: &str = "仅允许已停止、手动启动且没有附加配置的独立登记。";

#[derive(PartialEq)]
pub(super) struct Config {
    pub kind: u32,
    pub start: u32,
    pub error: u32,
    pub image: String,
    pub display: String,
    pub account: String,
    pub grouped: bool,
    pub dependencies: bool,
}

impl Config {
    pub(super) fn check(&self, unit: &Unit, expected: u32) -> Review<()> {
        if self.kind != unit.kind()
            || self.start != expected
            || !matches!(expected, SERVICE_DEMAND_START | SERVICE_DISABLED)
            || self.grouped
            || self.dependencies
            || self.error > SERVICE_ERROR_NORMAL
        {
            return Err(COMPLEX);
        }
        if !super::rules::segment(&self.display)
            || !unit.named(&self.display)
            || super::reserved(&self.display)
        {
            return Err(OWNER);
        }
        let image = unit.image.to_str().ok_or(UNKNOWN)?;
        let valid = if unit.driver() {
            self.account.is_empty()
                && self.image.strip_prefix(r"\??\").unwrap_or(&self.image) == image
        } else {
            // A service path containing whitespace must be wholly quoted.
            [
                "LocalSystem",
                r"NT AUTHORITY\LocalService",
                r"NT AUTHORITY\NetworkService",
            ]
            .iter()
            .any(|s| self.account.eq_ignore_ascii_case(s))
                && (self.image == format!(r#""{image}""#)
                    || !image.contains(char::is_whitespace) && self.image == image)
        };
        if !valid {
            return Err(OWNER);
        }
        Ok(())
    }
}

#[repr(align(8))]
struct Buffer([u16; 4096]);
impl Buffer {
    // Pointers returned by QueryServiceConfigW must stay inside its 8 KiB
    // output buffer. Reject invalid UTF-16 and unterminated strings.
    fn text(&self, ptr: *const u16) -> Review<String> {
        if ptr.is_null() {
            return Ok(String::new());
        }
        let offset = ptr
            .addr()
            .checked_sub(self.0.as_ptr().addr())
            .ok_or(UNKNOWN)?;
        if offset < size_of::<QUERY_SERVICE_CONFIGW>() || offset % 2 != 0 {
            return Err(UNKNOWN);
        }
        let tail = self.0.get(offset / 2..).ok_or(UNKNOWN)?;
        let n = tail.iter().position(|&c| c == 0).ok_or(UNKNOWN)?;
        String::from_utf16(&tail[..n]).map_err(|_| UNKNOWN)
    }
}

struct Handle(SC_HANDLE);
impl Handle {
    fn new(handle: SC_HANDLE) -> io::Result<Self> {
        if handle.is_null() {
            Err(io::Error::last_os_error())
        } else {
            Ok(Self(handle))
        }
    }
}
impl Drop for Handle {
    fn drop(&mut self) {
        unsafe {
            CloseServiceHandle(self.0);
        }
    }
}

pub(super) struct Service {
    handle: Handle,
}

impl Service {
    pub(super) fn open(name: &str, write: bool) -> io::Result<Self> {
        let access = SERVICE_QUERY_CONFIG
            | SERVICE_QUERY_STATUS
            | SERVICE_ENUMERATE_DEPENDENTS
            | if write { SERVICE_CHANGE_CONFIG } else { 0 };
        unsafe {
            let manager = Handle::new(OpenSCManagerW(null(), null(), SC_MANAGER_CONNECT))?;
            let handle = Handle::new(OpenServiceW(manager.0, wide(name).as_ptr(), access))?;
            Ok(Self { handle })
        }
    }

    pub(super) fn config(&self) -> Review<Config> {
        let mut buffer = Buffer([0; 4096]);
        let ptr = buffer.0.as_mut_ptr().cast::<QUERY_SERVICE_CONFIGW>();
        let mut needed = 0;
        let cfg = unsafe {
            if QueryServiceConfigW(self.handle.0, ptr, size_of::<Buffer>() as u32, &mut needed) == 0
            {
                return Err(UNKNOWN);
            }
            ptr.read()
        };
        Ok(Config {
            kind: cfg.dwServiceType,
            start: cfg.dwStartType,
            error: cfg.dwErrorControl,
            image: buffer.text(cfg.lpBinaryPathName)?,
            display: buffer.text(cfg.lpDisplayName)?,
            account: buffer.text(cfg.lpServiceStartName)?,
            grouped: cfg.dwTagId != 0 || !buffer.text(cfg.lpLoadOrderGroup)?.is_empty(),
            dependencies: !buffer.text(cfg.lpDependencies)?.is_empty(),
        })
    }

    pub(super) fn stopped(&self, unit: &Unit) -> Review<()> {
        let mut status = SERVICE_STATUS::default();
        if unsafe { QueryServiceStatus(self.handle.0, &mut status) } == 0 {
            return Err(UNKNOWN);
        }
        if status.dwServiceType != unit.kind() || status.dwCurrentState != SERVICE_STOPPED {
            return Err("正在运行、状态变化中或服务类型不匹配，已保护。");
        }
        Ok(())
    }

    // A non-empty result (including ERROR_MORE_DATA) or a failed query vetoes
    // isolation. Inactive dependants and disconnected devices count as well.
    pub(super) fn independent(&self, unit: &Unit) -> Review<()> {
        let (mut needed, mut returned) = (0, 0);
        let mut first = ENUM_SERVICE_STATUSW::default();
        let mut ids = [u16::MAX; 4];
        unsafe {
            if EnumDependentServicesW(
                self.handle.0,
                SERVICE_STATE_ALL,
                &mut first,
                size_of::<ENUM_SERVICE_STATUSW>() as u32,
                &mut needed,
                &mut returned,
            ) == 0
                || returned != 0
                || needed != 0
                || CM_Get_Device_ID_ListW(
                    wide(&unit.name).as_ptr(),
                    ids.as_mut_ptr(),
                    ids.len() as u32,
                    CM_GETIDLIST_FILTER_SERVICE | CM_GETIDLIST_DONOTGENERATE,
                ) != CR_SUCCESS
                || ids[0] != 0
            {
                return Err(DEPENDENCY);
            }
            if !unit.driver() {
                let mut launch = SERVICE_LAUNCH_PROTECTED_INFO::default();
                let mut triggers = SERVICE_TRIGGER_INFO::default();
                if QueryServiceConfig2W(
                    self.handle.0,
                    SERVICE_CONFIG_LAUNCH_PROTECTED,
                    (&raw mut launch).cast(),
                    size_of_val(&launch) as u32,
                    &mut needed,
                ) == 0
                    || launch.dwLaunchProtected != SERVICE_LAUNCH_PROTECTED_NONE
                    || QueryServiceConfig2W(
                        self.handle.0,
                        SERVICE_CONFIG_TRIGGER_INFO,
                        (&raw mut triggers).cast(),
                        size_of_val(&triggers) as u32,
                        &mut needed,
                    ) == 0
                    || triggers.cTriggers != 0
                {
                    return Err(COMPLEX);
                }
            }
        }
        Ok(())
    }

    pub(super) fn inspect(&self, unit: &Unit, start: u32) -> Review<Stamp> {
        self.stopped(unit)?;
        let config = self.config()?;
        config.check(unit, start)?;
        let stamp = registration::inspect(unit, &config)?;
        self.independent(unit)?;
        if self.config()? != config {
            return Err(CHANGED);
        }
        self.stopped(unit)?;
        Ok(stamp)
    }

    pub(super) fn set_start(&self, start: u32) -> io::Result<()> {
        if !matches!(start, SERVICE_DEMAND_START | SERVICE_DISABLED) {
            return Err(io::Error::other(CHANGED));
        }
        if unsafe {
            ChangeServiceConfigW(
                self.handle.0,
                SERVICE_NO_CHANGE,
                start,
                SERVICE_NO_CHANGE,
                null(),
                null(),
                null_mut(),
                null(),
                null(),
                null(),
                null(),
            )
        } == 0
        {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }
}
