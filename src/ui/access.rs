//! Only Windows can grant elevation. Keep --check, launch tests and a
//! cancelled UAC prompt usable without requiring administrative rights.
use super::*;
use std::{
    ffi::OsStr,
    io,
    os::windows::{
        ffi::OsStrExt,
        io::{AsRawHandle, FromRawHandle, OwnedHandle},
    },
};
use windows_sys::Win32::{
    Security::{GetTokenInformation, TOKEN_ELEVATION, TOKEN_QUERY, TokenElevation},
    System::Threading::{GetCurrentProcess, OpenProcessToken},
    UI::Shell::{SEE_MASK_FLAG_NO_UI, SEE_MASK_NOASYNC, SHELLEXECUTEINFOW, ShellExecuteExW},
};

const PROMPT: *const u16 = w!("PromptForAdmin");
const CHILD: &str = "--admin-window";

pub(super) struct Access {
    pub(super) elevated: bool,
    pub(super) prompt: Cell<bool>,
}

fn process_elevation() -> io::Result<bool> {
    let mut token = null_mut();
    if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) } == 0 {
        return Err(io::Error::last_os_error());
    }
    let token = unsafe { OwnedHandle::from_raw_handle(token) };
    let mut info = TOKEN_ELEVATION::default();
    let mut length = 0;
    let ok = unsafe {
        GetTokenInformation(
            token.as_raw_handle(),
            TokenElevation,
            std::ptr::from_mut(&mut info).cast(),
            size_of::<TOKEN_ELEVATION>() as u32,
            &mut length,
        )
    };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(info.TokenIsElevated != 0)
}

fn launched(result: io::Result<()>) -> Result<bool, String> {
    match result {
        Ok(()) => Ok(true),
        Err(e) if e.raw_os_error() == Some(ERROR_CANCELLED as i32) => Ok(false),
        Err(e) => Err(format!("Windows 未能打开管理员窗口。\n\n{e}")),
    }
}

fn request(parent: HWND) -> Result<bool, String> {
    // Neither uninstall strings, paths from registrations nor arbitrary
    // arguments supplied by another process may enter this command line.
    let file = std::env::current_exe().map_err(|e| e.to_string())?;
    if !command::local_drive(&file) || !file.is_file() {
        return Err("请将卸载狐放在本地磁盘后重新打开。".into());
    }
    let path: Vec<_> = file.as_os_str().encode_wide().chain(Some(0)).collect();
    let marker = wide(CHILD);
    let mut action = SHELLEXECUTEINFOW {
        cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
        hwnd: parent,
        fMask: SEE_MASK_NOASYNC | SEE_MASK_FLAG_NO_UI,
        lpVerb: w!("runas"),
        lpFile: path.as_ptr(),
        lpParameters: marker.as_ptr(),
        nShow: SW_SHOWNORMAL,
        ..Default::default()
    };
    if cfg!(test) {
        return Ok(false);
    }
    let started = unsafe { ShellExecuteExW(&mut action) };
    launched(if started == 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    })
}

impl Access {
    pub(super) fn normal() -> Self {
        Self {
            elevated: false,
            prompt: Cell::new(true),
        }
    }

    // Only a normal interactive start requests elevation. In particular,
    // CHILD prevents a loop but is never used to establish the token state.
    fn should_prompt(&self, argument: Option<&OsStr>) -> bool {
        !self.elevated && self.prompt.get() && argument.is_none()
    }

    pub(super) fn startup() -> Option<Self> {
        let argument = std::env::args_os().nth(1);
        let token = process_elevation();
        let access = Self {
            elevated: token.as_ref().is_ok_and(|&v| v),
            prompt: Cell::new(theme::flag(PROMPT).unwrap_or(true)),
        };
        if let Err(error) = token {
            native::notice(null_mut(), "无法确认当前权限", &error.to_string(), true);
        } else if access.should_prompt(argument.as_deref()) {
            match request(null_mut()) {
                Ok(true) => return None,
                Ok(false) => {}
                Err(e) => native::notice(null_mut(), "将继续使用当前权限", &e, true),
            }
        }
        Some(access)
    }
}

impl Ui {
    pub(super) fn toggle_admin_prompt(&self) {
        let prompt = !self.access.prompt.get();
        if theme::save_flag(PROMPT, (!prompt).then_some(false)) {
            self.access.prompt.set(prompt);
            self.note(
                if prompt {
                    "下次启动将请求管理员权限"
                } else {
                    "下次启动将沿用当前账户的默认权限"
                }
                .into(),
            );
        } else {
            native::notice(
                self.hwnd,
                "无法保存启动设置",
                "启动时的权限设置未更改。",
                true,
            );
        }
    }

    pub(super) fn can_elevate(&self) -> bool {
        !self.access.elevated && self.idle() && !self.updates.installed.get()
    }

    pub(super) fn open_admin_window(&self) {
        if !self.can_elevate() {
            return;
        }
        self.confirming.set(true);
        let kept = !self.keep.borrow().paths().is_empty();
        if !kept
            || native::approve(
                self.hwnd,
                "打开独立的管理员窗口？",
                "当前窗口会保留。本次保留清单不会带入新窗口，请在操作前重新核对需要保留的路径。",
                "打开管理员窗口",
            )
        {
            match request(self.hwnd) {
                Ok(true) => self.note("已请求管理员窗口，请在新窗口中选择软件".into()),
                Ok(false) => self.note("已取消，继续使用当前权限".into()),
                Err(err) => native::notice(self.hwnd, "无法请求管理员权限", &err, true),
            }
        }
        self.confirming.set(false);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prompt_once_only_on_interactive_launch_and_honor_the_real_token() {
        let mut session = Access::normal();
        assert!(session.should_prompt(None));
        for arg in ["--check", CHILD, "--no-elevate", "unexpected"] {
            assert!(!session.should_prompt(Some(OsStr::new(arg))));
            assert!(!session.elevated);
        }
        session.prompt.set(false);
        assert!(!session.should_prompt(None));
        session.prompt.set(true);
        session.elevated = true;
        assert!(!session.should_prompt(None));
        assert!(process_elevation().is_ok());
    }

    #[test]
    fn uac_cancellation_is_distinct_from_launch_success_or_failure() {
        assert_eq!(launched(Ok(())), Ok(true));
        assert_eq!(
            launched(Err(io::Error::from_raw_os_error(ERROR_CANCELLED as i32))),
            Ok(false)
        );
        assert!(
            launched(Err(io::Error::from_raw_os_error(
                ERROR_ACCESS_DENIED as i32
            )))
            .is_err()
        );
    }

    #[test]
    fn elevation_menu_is_disabled_during_work_and_after_updating() {
        let ui = Ui::new().unwrap();
        assert!(ui.can_elevate());
        ui.handle_command(PROMPT_ADMIN);
        assert!(!ui.access.prompt.get());
        ui.handle_command(PROMPT_ADMIN);
        assert!(ui.access.prompt.get());
        ui.running.set(true);
        assert!(!ui.can_elevate());
        ui.running.set(false);
        ui.updates.installed.set(true);
        assert!(!ui.can_elevate());
        unsafe { DestroyWindow(ui.hwnd) };
        let mut access = Access::normal();
        access.elevated = true;
        let admin = Ui::with_access(access, None).unwrap();
        assert!(!admin.can_elevate());
        assert!(admin.caution(&[]).contains("管理员"));
        unsafe { DestroyWindow(admin.hwnd) };
    }
}
