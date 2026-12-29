//! Paint the departing panel without keeping old paths or their controls active.
use super::*;

pub(super) struct ClosingFrame {
    dc: HDC,
    bitmap: HBITMAP,
    width: i32,
    height: i32,
}

impl ClosingFrame {
    pub(super) fn capture(ui: &Ui, panel: RECT) -> Option<Self> {
        let width = panel.right - panel.left;
        let height = panel.bottom - panel.top;
        if width <= 0 || height <= 0 {
            return None;
        }
        unsafe {
            // The window DC supplies the pixel format only. Render our own
            // content even when the window is hidden or partly obscured.
            let window = GetDC(ui.hwnd);
            if window.is_null() {
                return None;
            }
            let dc = CreateCompatibleDC(window);
            let bitmap = CreateCompatibleBitmap(window, width, height);
            ReleaseDC(ui.hwnd, window);
            let frame = Self {
                dc,
                bitmap,
                width,
                height,
            };
            if dc.is_null() || bitmap.is_null() || SelectObject(dc, bitmap).is_null() {
                return None;
            }
            if SetViewportOrgEx(dc, -panel.left, -panel.top, null_mut()) == 0 {
                return None;
            }
            ui.draw_background(dc);
            for child in [
                ui.sidebar.list.get(),
                ui.sidebar.text.get(),
                ui.button(HIDE_PATHS),
                ui.button(KEEP_PATH),
                ui.button(LOOKUP_PATH),
            ] {
                if !print_child(ui.hwnd, child, dc) {
                    return None;
                }
            }
            if SetViewportOrgEx(dc, 0, 0, null_mut()) == 0 {
                return None;
            }
            Some(frame)
        }
    }

    pub(super) fn draw(&self, c: &Canvas, panel: RECT) {
        let w = (panel.right - panel.left).min(self.width);
        let h = (panel.bottom - panel.top).min(self.height);
        if w <= 0 || h <= 0 {
            return;
        }
        let blend = BLENDFUNCTION {
            BlendOp: AC_SRC_OVER as u8,
            SourceConstantAlpha: (255 * w / self.width) as u8,
            ..Default::default()
        };
        unsafe {
            AlphaBlend(
                c.dc, panel.left, panel.top, w, h, self.dc, 0, 0, w, h, blend,
            );
        }
    }
}

impl Drop for ClosingFrame {
    fn drop(&mut self) {
        unsafe {
            // Destroy the private DC first to release its bitmap selection.
            if !self.dc.is_null() {
                DeleteDC(self.dc);
            }
            if !self.bitmap.is_null() {
                DeleteObject(self.bitmap);
            }
        }
    }
}
