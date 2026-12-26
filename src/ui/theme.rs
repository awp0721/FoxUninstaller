//! Resolve the Windows app theme at startup and on settings changes. GDI uses COLORREF.
use super::*;
use windows_sys::Win32::{Graphics::Dwm::*, System::Registry::*};

thread_local! {
    static DARK:Cell<bool>=const{Cell::new(false)};
}
pub(super) const APP: *const u16 = w!("Software\\FoxUninstaller");
const VALUE: *const u16 = w!("DarkMode");
const MOTION: *const u16 = w!("Animations");

pub(super) fn number(key: *const u16, value: *const u16) -> Option<u32> {
    let mut n = 0u32;
    let mut bytes = 4;
    let status = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            key,
            value,
            RRF_RT_REG_DWORD,
            null_mut(),
            (&mut n as *mut u32).cast(),
            &mut bytes,
        )
    };
    (status == ERROR_SUCCESS && bytes == 4).then_some(n)
}
pub(super) fn flag(name: *const u16) -> Option<bool> {
    number(APP, name).filter(|&n| n <= 1).map(|n| n == 1)
}

// None removes the override, so future changes to system defaults are honored.
pub(super) fn save_flag(name: *const u16, value: Option<bool>) -> bool {
    if cfg!(test) {
        return true;
    }
    let rc = unsafe {
        match value {
            Some(enabled) => {
                let n = enabled as u32;
                RegSetKeyValueW(
                    HKEY_CURRENT_USER,
                    APP,
                    name,
                    REG_DWORD,
                    std::ptr::from_ref(&n).cast(),
                    4,
                )
            }
            None => RegDeleteKeyValueW(HKEY_CURRENT_USER, APP, name),
        }
    };
    rc == ERROR_SUCCESS || value.is_none() && rc == ERROR_FILE_NOT_FOUND
}
fn system_dark() -> bool {
    number(
        w!("Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize"),
        w!("AppsUseLightTheme"),
    ) == Some(0)
}
pub fn dark() -> bool {
    DARK.with(Cell::get)
}
pub fn tone(color: u32) -> u32 {
    if !dark() {
        return color;
    }
    let hex = match rgb(color) {
        0xffffff => 0x1b1d22,
        0x202532 => 0xf1f3f6,
        0x515a6b => 0xc3c8d2,
        0x697284 => 0xa5acb9,
        0x939aa7 => 0x838b9a,
        0xe5e8ee => 0x353940,
        0xf7f8fa => 0x23262d,
        0xd84911 => 0xff915c,
        0xfff2e9 => 0x402d26,
        0xd6dae1 => 0x494d56,
        0xbfc5cf => 0x606975,
        0xf0f2f5 => 0x30343c,
        0xeef0f4 => 0x2e333c,
        0xf6f8fc => 0x282b33,
        0xf0f1f4 => 0x292c32,
        0xfcede6 => 0x49322a,
        0xae3204 => 0xec7439,
        0xc83d0b => 0xffa476,
        0xaa6448 => 0xd79d81,
        0xe9f0ff => 0x243854,
        0x345da8 => 0xadcaff,
        0xeae8fa => 0x35324f,
        0x6155a3 => 0xcac0ff,
        0xe2f4f1 => 0x1d3e3c,
        0x236c62 => 0x8edbd0,
        0xfdece1 => 0x483126,
        0x9e4c21 => 0xfab388,
        0xe9edf4 => 0x30394a,
        0x4a587a => 0xbdcbe4,
        0xb33b2c => 0xff9e92,
        other => other,
    };
    rgb(hex)
}
pub fn title(hwnd: HWND) {
    let value = dark() as i32;
    unsafe {
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_USE_IMMERSIVE_DARK_MODE as u32,
            (&value as *const i32).cast(),
            size_of::<i32>() as u32,
        );
    }
}
pub fn controls(hwnd: HWND) {
    unsafe {
        SetWindowTheme(
            hwnd,
            if dark() {
                w!("DarkMode_Explorer")
            } else {
                w!("Explorer")
            },
            null(),
        );
    }
}
pub fn field(dc: HDC, bg: u32) -> isize {
    unsafe {
        SetTextColor(dc, tone(TEXT));
        SetBkColor(dc, tone(bg));
        SetDCBrushColor(dc, tone(bg));
        GetStockObject(DC_BRUSH) as isize
    }
}

impl Ui {
    pub(super) fn initial_theme(&self) {
        self.preference.set(flag(VALUE));
        self.apply_theme();
    }
    pub(super) fn initial_motion(&self) {
        let preference = if cfg!(test) { None } else { flag(MOTION) };
        self.motion_preference.set(preference);
        self.configure_motion(preference);
    }
    pub(super) fn choose_motion(&self, value: Option<bool>) {
        self.motion_preference.set(value);
        self.configure_motion(value);
        if !save_flag(MOTION, value) {
            self.note("未能保存动画设置，本次运行仍会生效".into());
        }
    }
    pub(super) fn apply_theme(&self) {
        DARK.with(|v| v.set(self.preference.get().unwrap_or_else(system_dark)));
        title(self.hwnd);
        controls(self.list);
        controls(self.edit);
        self.sidebar.theme();
        let cue = if dark() {
            w!("")
        } else {
            w!("搜索名称、发布者或版本")
        };
        send(self.edit, EM_SETCUEBANNER, 1, cue as isize);
        send(self.list, LVM_SETBKCOLOR, 0, tone(WHITE) as isize);
        send(self.list, LVM_SETTEXTBKCOLOR, 0, tone(WHITE) as isize);
        send(self.list, LVM_SETTEXTCOLOR, 0, tone(TEXT) as isize);
        let label = if dark() {
            w!("切换为浅色模式")
        } else {
            w!("切换为深色模式")
        };
        unsafe {
            SetWindowTextW(self.button(THEME), label);
        }
        invalidate(self.hwnd);
        invalidate(self.list);
        invalidate(self.edit);
        for btn in self.buttons {
            invalidate(btn)
        }
    }
    pub(super) fn choose_theme(&self, value: Option<bool>) {
        self.preference.set(value);
        self.apply_theme();
        if !save_flag(VALUE, value) {
            self.note("未能保存外观设置，本次运行仍会生效".into());
        }
    }
}

#[cfg(test)]
#[test]
fn animation_override_survives_a_windows_settings_notification() {
    let ui = Ui::new().unwrap();
    ui.handle_command(MOTION_ON);
    send(ui.hwnd, WM_SETTINGCHANGE, 0, 0);
    assert!(ui.motion.enabled());
    ui.handle_command(MOTION_OFF);
    send(ui.hwnd, WM_SETTINGCHANGE, 0, 0);
    assert!(!ui.motion.enabled());
    ui.handle_command(MOTION_SYSTEM);
    assert_eq!(ui.motion_preference.get(), None);
    unsafe { DestroyWindow(ui.hwnd) };
}
