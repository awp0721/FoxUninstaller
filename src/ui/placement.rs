//! Persist only the main window's normal bounds and last non-minimized state.
use super::*;
use crate::local;

const VALUE: &str = "WindowPlacement";
const LIMIT: usize = 128;

pub(super) struct State {
    // No key for --check or ordinary test windows.
    key: Option<String>,
    maximized: Cell<bool>,
}

struct Saved {
    normal: RECT,
    dpi: i32,
    maximized: bool,
}

impl Saved {
    fn load(key: &str) -> Option<Self> {
        let bytes = local::read(key, VALUE, LIMIT).ok()??;
        let [version, x, y, w, h, dpi, maximized]: [i32; 7] =
            serde_json::from_slice(&bytes).ok()?;
        if version != 1
            || !matches!(maximized, 0 | 1)
            || !(96..=960).contains(&dpi)
            || !(-1_000_000..=1_000_000).contains(&x)
            || !(-1_000_000..=1_000_000).contains(&y)
            || !(320..=65535).contains(&w)
            || !(200..=65535).contains(&h)
        {
            return None;
        }
        Some(Self {
            normal: rect(x, y, w, h),
            dpi,
            maximized: maximized != 0,
        })
    }

    fn apply(&self, hwnd: HWND) -> bool {
        // Let Windows translate workspace coordinates and choose the monitor
        // before querying its DPI. The window stays hidden until run().
        let placement = WINDOWPLACEMENT {
            length: size_of::<WINDOWPLACEMENT>() as u32,
            showCmd: SW_HIDE as u32,
            rcNormalPosition: self.normal,
            ..Default::default()
        };
        unsafe {
            if SetWindowPlacement(hwnd, &placement) == 0 {
                return false;
            }
            let mut info = MONITORINFO {
                cbSize: size_of::<MONITORINFO>() as u32,
                ..Default::default()
            };
            let mut screen = RECT::default();
            let monitor = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST);
            if GetMonitorInfoW(monitor, &mut info) != 0 && GetWindowRect(hwnd, &mut screen) != 0 {
                let scale = Scale(GetDpiForWindow(hwnd).max(96));
                // Windows may have already resized the hidden window while
                // changing monitors. Scale the saved dimensions exactly once.
                let requested = rect(
                    screen.left,
                    screen.top,
                    self.normal.right - self.normal.left,
                    self.normal.bottom - self.normal.top,
                );
                place(hwnd, fit(requested, info.rcWork, self.dpi, scale));
            }
        }
        true
    }
}

fn fit(screen: RECT, work: RECT, previous_dpi: i32, scale: Scale) -> RECT {
    let scaled = |n: i32| {
        ((i64::from(n) * i64::from(scale.0) + i64::from(previous_dpi) / 2)
            / i64::from(previous_dpi)) as i32
    };
    let minimum = minimum_frame_size(scale);
    let w = scaled(screen.right - screen.left)
        .max(minimum.x)
        .min(work.right - work.left);
    let h = scaled(screen.bottom - screen.top)
        .max(minimum.y)
        .min(work.bottom - work.top);
    rect(
        screen.left.clamp(work.left, work.right - w),
        screen.top.clamp(work.top, work.bottom - h),
        w,
        h,
    )
}

impl State {
    pub(super) fn restore(hwnd: HWND, key: Option<&str>) -> Self {
        let maximized = key
            .and_then(Saved::load)
            .is_some_and(|saved| saved.apply(hwnd) && saved.maximized);
        Self {
            key: key.map(str::to_owned),
            maximized: Cell::new(maximized),
        }
    }

    pub(super) fn resized(&self, state: u32) {
        if matches!(state, SIZE_MAXIMIZED | SIZE_RESTORED) {
            self.maximized.set(state == SIZE_MAXIMIZED);
        }
    }

    pub(super) fn show_command(&self) -> SHOW_WINDOW_CMD {
        if self.maximized.get() {
            SW_SHOWMAXIMIZED
        } else {
            SW_SHOWNORMAL
        }
    }

    pub(super) fn save(&self, hwnd: HWND) {
        let Some(key) = &self.key else { return };
        let mut placement = WINDOWPLACEMENT {
            length: size_of::<WINDOWPLACEMENT>() as u32,
            ..Default::default()
        };
        if unsafe { GetWindowPlacement(hwnd, &mut placement) } == 0 {
            return;
        }
        let r = placement.rcNormalPosition;
        let dpi = unsafe { GetDpiForWindow(hwnd) };
        if r.right <= r.left || r.bottom <= r.top || dpi == 0 {
            return;
        }
        let fields = [
            1,
            r.left,
            r.top,
            r.right - r.left,
            r.bottom - r.top,
            dpi as i32,
            i32::from(self.maximized.get()),
        ];
        if let Ok(bytes) = serde_json::to_vec(&fields) {
            let _ = local::write(key, VALUE, &bytes);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bounds(hwnd: HWND) -> [i32; 4] {
        let mut r = RECT::default();
        assert_ne!(unsafe { GetWindowRect(hwnd, &mut r) }, 0);
        [r.left, r.top, r.right - r.left, r.bottom - r.top]
    }

    #[test]
    fn moved_and_resized_frame_reopens_in_place_without_drift() {
        let (key, _guard) = cleanup::test_settings_key();
        let open = || Ui::with_access(access::Access::normal(), Some(&key)).unwrap();
        let ui = open();
        let [x, y, w, h] = bounds(ui.hwnd);
        place(ui.hwnd, rect(x + 11, y + 7, w - 63, h - 51));
        let expected = bounds(ui.hwnd);
        ui.confirming.set(true);
        send(ui.hwnd, WM_CLOSE, 0, 0);
        assert!(Saved::load(&key).is_none());
        ui.confirming.set(false);
        send(ui.hwnd, WM_CLOSE, 0, 0);
        assert!(Saved::load(&key).is_some());
        for _ in 0..2 {
            let ui = open();
            assert!(!shown(ui.hwnd));
            assert_eq!(bounds(ui.hwnd), expected);
            assert_eq!(ui.placement.show_command(), SW_SHOWNORMAL);
            unsafe { DestroyWindow(ui.hwnd) };
        }
    }

    #[test]
    fn minimizing_preserves_the_last_non_minimized_state() {
        let (key, _guard) = cleanup::test_settings_key();
        for (mode, expected) in [
            (SIZE_MAXIMIZED, SW_SHOWMAXIMIZED),
            (SIZE_RESTORED, SW_SHOWNORMAL),
        ] {
            let ui = Ui::with_access(access::Access::normal(), Some(&key)).unwrap();
            let normal = bounds(ui.hwnd);
            send(ui.hwnd, WM_SIZE, mode as usize, 0);
            send(ui.hwnd, WM_SIZE, SIZE_MINIMIZED as usize, 0);
            unsafe { DestroyWindow(ui.hwnd) };
            let next = Ui::with_access(access::Access::normal(), Some(&key)).unwrap();
            assert_eq!(next.placement.show_command(), expected);
            assert_eq!(bounds(next.hwnd), normal);
            unsafe { DestroyWindow(next.hwnd) };
        }
    }

    #[test]
    fn changed_dpi_and_monitor_layout_keep_the_frame_in_the_work_area() {
        let secondary = rect(-1920, 40, 1920, 1040);
        let r = fit(rect(-1870, 75, 840, 560), secondary, 96, Scale(144));
        assert_eq!((r.left, r.top, r.right, r.bottom), (-1870, 75, -610, 915));
        let r = fit(r, rect(48, 0, 1024, 700), 144, Scale(144));
        assert_eq!((r.left, r.top, r.right, r.bottom), (48, 0, 1072, 700));
        let r = fit(
            rect(1700, 980, 1500, 900),
            rect(0, 0, 1920, 1040),
            144,
            Scale(96),
        );
        assert_eq!((r.left, r.top, r.right, r.bottom), (920, 440, 1920, 1040));
    }

    #[test]
    fn malformed_settings_fall_back_to_the_default_frame() {
        let (key, _guard) = cleanup::test_settings_key();
        for bad in [
            "?",
            "[2,40,50,900,600,96,0]",
            "[1,0,0,900,600,0,0]",
            "[1,0,0,-20,450,96,1]",
            "[1,2147483647,0,900,600,96,0]",
        ] {
            local::write(&key, VALUE, bad.as_bytes()).unwrap();
            assert!(Saved::load(&key).is_none());
        }
        local::write(&key, VALUE, &[0; LIMIT + 1]).unwrap();
        assert!(Saved::load(&key).is_none());
        let default = Ui::new().unwrap();
        let expected = bounds(default.hwnd);
        assert!(default.placement.key.is_none());
        unsafe { DestroyWindow(default.hwnd) };
        let ui = Ui::with_access(access::Access::normal(), Some(&key)).unwrap();
        assert_eq!(bounds(ui.hwnd), expected);
        unsafe { DestroyWindow(ui.hwnd) };
    }
}
