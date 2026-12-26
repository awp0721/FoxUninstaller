//! Native ownership and action boundaries. Only the OS confirmation path can start a program.
use crate::{
    catalog::Entry,
    command::{self, Plan, local_drive},
    wide,
};
use std::{
    mem::size_of,
    os::windows::ffi::OsStrExt,
    path::Path,
    ptr::{null, null_mut},
};
use windows_sys::Win32::{
    Foundation::{CloseHandle, HANDLE, HWND, WAIT_OBJECT_0},
    System::Threading::{GetExitCodeProcess, INFINITE, WaitForSingleObject},
    UI::{Controls::*, Shell::*, WindowsAndMessaging::*},
};

fn wide_path(path: &Path) -> Vec<u16> {
    path.as_os_str().encode_wide().chain(Some(0)).collect()
}

pub struct Icon(isize);
impl Icon {
    pub fn handle(&self) -> HICON {
        self.0 as HICON
    }
    fn extract(file: &Path, index: i32, px: i32) -> Option<Self> {
        if !local_drive(file) || !file.is_file() {
            return None;
        }
        let mut handle = null_mut();
        let result = unsafe {
            PrivateExtractIconsW(
                wide_path(file).as_ptr(),
                index,
                px,
                px,
                &mut handle,
                null_mut(),
                1,
                0,
            )
        };
        (result == 1 && !handle.is_null()).then(|| Self(handle as isize))
    }
    pub fn load(entry: &Entry, px: i32) -> Option<Self> {
        if let Some((path, index)) = command::icon_location(&entry.icon)
            && let Some(icon) = Self::extract(&path, index, px)
        {
            return Some(icon);
        }
        let plan = command::plan(entry).ok()?;
        if plan.file.ends_with("msiexec.exe") {
            return None;
        }
        Self::extract(&plan.file, 0, px)
    }
}
impl Drop for Icon {
    fn drop(&mut self) {
        unsafe {
            DestroyIcon(self.handle());
        }
    }
}

pub fn notice(parent: HWND, title: &str, body: &str, error: bool) {
    let heading = wide(title);
    let info = wide(body);
    let mut cfg = TASKDIALOGCONFIG {
        cbSize: size_of::<TASKDIALOGCONFIG>() as u32,
        hwndParent: parent,
        dwFlags: TDF_POSITION_RELATIVE_TO_WINDOW | TDF_ALLOW_DIALOG_CANCELLATION,
        dwCommonButtons: TDCBF_OK_BUTTON,
        pszWindowTitle: windows_sys::core::w!("Fox Uninstaller"),
        pszMainInstruction: heading.as_ptr(),
        pszContent: info.as_ptr(),
        cxWidth: 300,
        #[cfg(test)]
        pfCallback: Some(tests::close_notice),
        ..Default::default()
    };
    if error {
        cfg.Anonymous1.pszMainIcon = TD_WARNING_ICON
    }
    unsafe {
        if TaskDialogIndirect(&cfg, null_mut(), null_mut(), null_mut()) < 0 {
            MessageBoxW(
                parent,
                info.as_ptr(),
                heading.as_ptr(),
                MB_OK
                    | if error {
                        MB_ICONWARNING
                    } else {
                        MB_ICONINFORMATION
                    },
            );
        }
    }
}

pub fn confirm(parent: HWND, entry: &Entry, plan: &Plan) -> bool {
    const UNINSTALL: i32 = 1050;
    let label = wide("继续卸载");
    let button = TASKDIALOG_BUTTON {
        nButtonID: UNINSTALL,
        pszButtonText: label.as_ptr(),
    };
    let header = wide(&format!("卸载「{}」？", entry.name));
    let content = wide(&format!(
        "将启动该软件登记的卸载程序。请先保存工作，并核对程序路径。{}",
        if entry.source.user {
            ""
        } else {
            "此操作可能影响这台电脑上的其他用户。"
        }
    ));
    let details = wide(&format!(
        "程序　{}\n参数　{}",
        plan.file.display(),
        crate::catalog::known(&plan.args)
    ));
    let cfg = TASKDIALOGCONFIG {
        cbSize: size_of::<TASKDIALOGCONFIG>() as u32,
        hwndParent: parent,
        dwFlags: TDF_POSITION_RELATIVE_TO_WINDOW
            | TDF_ALLOW_DIALOG_CANCELLATION
            | TDF_EXPANDED_BY_DEFAULT,
        dwCommonButtons: TDCBF_CANCEL_BUTTON,
        pszWindowTitle: windows_sys::core::w!("Fox Uninstaller"),
        pszMainInstruction: header.as_ptr(),
        pszContent: content.as_ptr(),
        pszExpandedInformation: details.as_ptr(),
        pszExpandedControlText: windows_sys::core::w!("收起命令"),
        pszCollapsedControlText: windows_sys::core::w!("查看命令"),
        cButtons: 1,
        pButtons: &button,
        nDefaultButton: IDCANCEL,
        cxWidth: 320,
        #[cfg(test)]
        pfCallback: Some(tests::cancel_test_prompt),
        ..Default::default()
    };
    let mut result = IDCANCEL;
    let status = unsafe { TaskDialogIndirect(&cfg, &mut result, null_mut(), null_mut()) };
    #[cfg(not(test))]
    if status < 0 {
        notice(
            parent,
            "无法打开确认窗口",
            "为安全起见，已取消本次操作。",
            true,
        );
    }
    #[cfg(test)]
    assert!(status >= 0, "TaskDialogIndirect failed: {status:#x}");
    status >= 0 && result == UNINSTALL
}

/// An irreversible action must use a specifically labelled button. Enter defaults to Cancel.
pub fn approve(parent: HWND, title: &str, description: &str, action: &str) -> bool {
    const ACCEPT: i32 = 1051;
    let heading = wide(title);
    let content = wide(description);
    let label = wide(action);
    let button = TASKDIALOG_BUTTON {
        nButtonID: ACCEPT,
        pszButtonText: label.as_ptr(),
    };
    let mut cfg = TASKDIALOGCONFIG {
        cbSize: size_of::<TASKDIALOGCONFIG>() as u32,
        hwndParent: parent,
        dwFlags: TDF_POSITION_RELATIVE_TO_WINDOW | TDF_ALLOW_DIALOG_CANCELLATION,
        dwCommonButtons: TDCBF_CANCEL_BUTTON,
        pszWindowTitle: windows_sys::core::w!("Fox Uninstaller"),
        pszMainInstruction: heading.as_ptr(),
        pszContent: content.as_ptr(),
        cButtons: 1,
        pButtons: &button,
        nDefaultButton: IDCANCEL,
        cxWidth: 310,
        #[cfg(test)]
        pfCallback: Some(tests::cancel_test_prompt),
        ..Default::default()
    };
    cfg.Anonymous1.pszMainIcon = TD_WARNING_ICON;
    let mut clicked = IDCANCEL;
    let status = unsafe { TaskDialogIndirect(&cfg, &mut clicked, null_mut(), null_mut()) };
    status >= 0 && clicked == ACCEPT
}

pub fn open_dir(parent: HWND, dir: &Path) -> Result<(), String> {
    if !local_drive(dir) || !dir.is_dir() {
        return Err("安装目录不存在或不在本地磁盘中。".into());
    }
    let result = unsafe {
        ShellExecuteW(
            parent,
            windows_sys::core::w!("open"),
            wide_path(dir).as_ptr(),
            null(),
            null(),
            SW_SHOWNORMAL,
        )
    };
    if result as isize <= 32 {
        Err(format!("系统未能打开目录（错误码 {}）。", result as isize))
    } else {
        Ok(())
    }
}

/// An independently owned process handle; dropping it never terminates the child.
pub struct Process(isize);
impl Drop for Process {
    fn drop(&mut self) {
        unsafe {
            CloseHandle(self.0 as HANDLE);
        }
    }
}
impl Process {
    pub fn wait(self) -> Option<u32> {
        let mut code = 0;
        let h = self.0 as HANDLE;
        unsafe {
            if WaitForSingleObject(h, INFINITE) == WAIT_OBJECT_0
                && GetExitCodeProcess(h, &mut code) != 0
            {
                Some(code)
            } else {
                None
            }
        }
    }
}

pub fn start(parent: HWND, plan: &Plan) -> Result<Option<Process>, String> {
    if !local_drive(&plan.file) || !plan.file.is_file() {
        return Err(format!(
            "找不到本地卸载程序。\n\n{}\n\n请刷新列表，或通过 Windows 设置管理此软件。",
            plan.file.display()
        ));
    }
    let file = wide_path(&plan.file);
    let args = wide(&plan.args);
    let dir = plan.file.parent().map(wide_path);
    // Do not elevate Fox, use 'runas', interpolate a shell command, or split arguments again.
    let mut sei = SHELLEXECUTEINFOW {
        cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
        hwnd: parent,
        fMask: SEE_MASK_NOCLOSEPROCESS | SEE_MASK_NOASYNC | SEE_MASK_FLAG_NO_UI,
        lpVerb: windows_sys::core::w!("open"),
        lpFile: file.as_ptr(),
        lpParameters: args.as_ptr(),
        lpDirectory: dir.as_ref().map_or(null(), |p| p.as_ptr()),
        nShow: if cfg!(test) { SW_HIDE } else { SW_SHOWNORMAL },
        ..Default::default()
    };
    if unsafe { ShellExecuteExW(&mut sei) } == 0 {
        let err = std::io::Error::last_os_error();
        return Err(if err.raw_os_error() == Some(1223) {
            "操作已取消。".into()
        } else {
            format!("Windows 未能启动卸载程序。\n\n{err}")
        });
    }
    Ok((!sei.hProcess.is_null()).then(|| Process(sei.hProcess as isize)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::catalog::fixture;

    pub(super) unsafe extern "system" fn close_notice(
        hwnd: HWND,
        msg: u32,
        _: usize,
        _: isize,
        _: isize,
    ) -> i32 {
        if msg == TDN_CREATED as u32 {
            unsafe {
                PostMessageW(hwnd, TDM_CLICK_BUTTON as u32, IDOK as usize, 0);
            }
        }
        0
    }

    // In test builds only, ask the dialog we created to cancel itself. Never accept an action.
    pub(super) unsafe extern "system" fn cancel_test_prompt(
        hwnd: HWND,
        msg: u32,
        _: usize,
        _: isize,
        _: isize,
    ) -> i32 {
        if msg == TDN_CREATED as u32 {
            unsafe {
                PostMessageW(hwnd, TDM_CLICK_BUTTON as u32, IDCANCEL as usize, 0);
            }
        }
        0
    }

    #[test]
    fn confirmation_cancels() {
        let mut entry = fixture("Fox 模拟应用", "Fixture", "1.0", None, true);
        entry.command = format!(
            r#""{}" --dummy"#,
            std::env::current_exe().unwrap().display()
        );
        let p = command::plan(&entry).unwrap();
        assert!(!confirm(null_mut(), &entry, &p));
        assert!(!approve(null_mut(), "测试清理", "自动取消测试", "确认隔离"));
    }

    #[test]
    fn child_probe() {
        if std::env::args().any(|s| s == "probe signal 73") {
            std::process::exit(73)
        }
    }

    #[test]
    fn controlled_uninstaller_round_trip() {
        // The only executable used by this test is our own test binary. No registry command runs.
        let path = std::env::current_exe().unwrap();
        let mut app = fixture("Fox test", "Fixture", "1", None, true);
        app.command = format!(
            r#""{}" --exact native::tests::child_probe --skip "probe signal 73" --nocapture"#,
            path.display()
        );
        let cmd = command::plan(&app).unwrap();
        assert_eq!(cmd.file, path);
        assert_eq!(start(null_mut(), &cmd).unwrap().unwrap().wait(), Some(73));
    }
    #[test]
    fn absent_executable_fails_closed() {
        let p = Plan {
            file: std::env::current_exe().unwrap().join("does-not-exist.exe"),
            args: String::new(),
        };
        assert!(start(null_mut(), &p).is_err());
    }
}
