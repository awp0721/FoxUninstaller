//! Shared lifetime and positioning for native, resizable tool windows.
use super::*;

pub(super) fn create(
    ui: &Ui,
    title: &str,
    class_name: *const u16,
    procedure: WNDPROC,
    (width, height): (i32, i32),
) -> Result<HWND, String> {
    let s = ui.scale.get();
    let hwnd = unsafe {
        let class = WNDCLASSEXW {
            cbSize: size_of::<WNDCLASSEXW>() as u32,
            hInstance: module(),
            lpszClassName: class_name,
            hCursor: LoadCursorW(null_mut(), IDC_ARROW),
            hIcon: LoadIconW(module(), 101usize as _),
            lpfnWndProc: procedure,
            ..Default::default()
        };
        if RegisterClassExW(&class) == 0 && GetLastError() != ERROR_CLASS_ALREADY_EXISTS {
            return Err(std::io::Error::last_os_error().to_string());
        }
        let mut r = RECT::default();
        GetWindowRect(ui.hwnd, &mut r);
        let mut m = MONITORINFO {
            cbSize: size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        let work =
            if GetMonitorInfoW(MonitorFromWindow(ui.hwnd, MONITOR_DEFAULTTONEAREST), &mut m) != 0 {
                m.rcWork
            } else {
                r
            };

        let w = s
            .px(width)
            .min((work.right - work.left - s.px(12)).max(360));
        let h = s
            .px(height)
            .min((work.bottom - work.top - s.px(12)).max(300));
        let x = ((r.left + r.right - w) / 2)
            .min(work.right - w)
            .max(work.left);
        let y = ((r.top + r.bottom - h) / 2)
            .min(work.bottom - h)
            .max(work.top);
        CreateWindowExW(
            WS_EX_DLGMODALFRAME,
            class_name,
            wide(&format!("{title}  ·  Fox Uninstaller")).as_ptr(),
            WS_POPUP | WS_CAPTION | WS_SYSMENU | WS_THICKFRAME | WS_MAXIMIZEBOX | WS_CLIPCHILDREN,
            x,
            y,
            w,
            h,
            ui.hwnd,
            null_mut(),
            module(),
            null(),
        )
    };
    if hwnd.is_null() {
        return Err(std::io::Error::last_os_error().to_string());
    }
    Ok(hwnd)
}

pub(super) fn run(
    owner: HWND,
    hwnd: HWND,
    initial: HWND,
    result: &Cell<u32>,
    key: impl Fn(&MSG) -> bool,
) {
    #[cfg(test)]
    let _ = initial;
    unsafe {
        let previous = GetFocus();
        EnableWindow(owner, 0);
        #[cfg(not(test))]
        {
            ShowWindow(hwnd, SW_SHOWNORMAL);
            SetFocus(initial);
        }
        #[cfg(test)]
        {
            PostMessageW(hwnd, WM_CLOSE, 0, 0);
        }
        let mut m = MSG::default();
        while result.get() == 0 {
            match GetMessageW(&mut m, null_mut(), 0, 0) {
                -1 => break,
                0 => {
                    PostQuitMessage(m.wParam as i32);
                    break;
                }
                _ if !key(&m) => {
                    TranslateMessage(&m);
                    DispatchMessageW(&m);
                }
                _ => {}
            }
        }
        EnableWindow(owner, 1);
        SetActiveWindow(owner);
        if !previous.is_null() && IsWindow(previous) != 0 {
            SetFocus(previous);
        }
    }
}
