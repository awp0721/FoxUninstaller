//! Small GDI drawing primitives. All measurements except pixel borders use logical pixels.
use super::*;
use std::fmt::Write;

#[cfg(test)]
mod tests;

pub const fn rgb(hex: u32) -> u32 {
    (hex >> 16) | (hex & 0xff00) | ((hex & 0xff) << 16)
}
pub const WHITE: u32 = rgb(0xffffff);
pub const TEXT: u32 = rgb(0x202532);
pub const SOFT: u32 = rgb(0x515a6b);
pub const MUTED: u32 = rgb(0x697284);
pub const FAINT: u32 = rgb(0x939aa7);
pub const LINE: u32 = rgb(0xe5e8ee);
pub const PALE: u32 = rgb(0xf7f8fa);
pub const ACCENT: u32 = rgb(0xd84911);
pub const WARM: u32 = rgb(0xfff2e9);

// Resolve the two theme colors before interpolating. A mixed COLORREF must
// never be looked up in the theme palette a second time.
#[derive(Clone, Copy)]
pub struct Ink(pub(super) u32);

impl From<u32> for Ink {
    fn from(value: u32) -> Self {
        Self(theme::tone(value))
    }
}

impl Ink {
    pub(super) fn blend(from: u32, to: impl Into<Ink>, t: f32) -> Self {
        if t <= 0.0 {
            return from.into();
        }
        if t >= 1.0 {
            return to.into();
        }
        let (from, to) = (theme::tone(from), to.into().0);
        let channel = |shift: u32| {
            let a = ((from >> shift) & 255) as f32;
            let b = ((to >> shift) & 255) as f32;
            ((a + (b - a) * t).round() as u32) << shift
        };
        Self(channel(0) | channel(8) | channel(16))
    }
}

#[derive(Clone, Copy)]
pub struct Scale(pub u32);
impl Scale {
    pub fn px(self, v: i32) -> i32 {
        ((v as i64 * self.0 as i64 + 48) / 96) as i32
    }
}
pub fn rect(x: i32, y: i32, w: i32, h: i32) -> RECT {
    RECT {
        left: x,
        top: y,
        right: x + w,
        bottom: y + h,
    }
}
pub fn inset(mut r: RECT, x: i32, y: i32) -> RECT {
    r.left += x;
    r.right -= x;
    r.top += y;
    r.bottom -= y;
    r
}
pub fn client(win: HWND) -> RECT {
    let mut r = RECT::default();
    unsafe {
        GetClientRect(win, &mut r);
    }
    r
}
pub fn invalidate(win: HWND) {
    unsafe {
        InvalidateRect(win, null(), 0);
    }
}

// Test windows can have visible children even when the parent is hidden.
pub(super) fn shown(hwnd: HWND) -> bool {
    !hwnd.is_null() && unsafe { GetWindowLongW(hwnd, GWL_STYLE) } as u32 & WS_VISIBLE != 0
}

// Paint a native control relative to the parent's origin in a memory DC.
pub(super) fn print_child(parent: HWND, child: HWND, dc: HDC) -> bool {
    if !shown(child) {
        return true;
    }
    unsafe {
        let mut r = RECT::default();
        if GetWindowRect(child, &mut r) == 0 {
            return false;
        }
        let mut p = POINT {
            x: r.left,
            y: r.top,
        };
        if ScreenToClient(parent, &mut p) == 0 {
            return false;
        }
        let saved = SaveDC(dc);
        if saved == 0 {
            return false;
        }
        let placed = OffsetViewportOrgEx(dc, p.x, p.y, null_mut()) != 0;
        if placed {
            IntersectClipRect(dc, 0, 0, r.right - r.left, r.bottom - r.top);
            send(
                child,
                WM_PRINT,
                dc as usize,
                (PRF_CLIENT | PRF_NONCLIENT | PRF_ERASEBKGND) as isize,
            );
        }
        RestoreDC(dc, saved) != 0 && placed
    }
}

pub struct Font(HFONT);
impl Font {
    fn create(s: Scale, face: &str, height: i32, weight: u32) -> Self {
        let f = unsafe {
            CreateFontW(
                -s.px(height),
                0,
                0,
                0,
                weight as i32,
                0,
                0,
                0,
                DEFAULT_CHARSET as u32,
                0,
                0,
                CLEARTYPE_QUALITY as u32,
                0,
                wide(face).as_ptr(),
            )
        };
        Self(f)
    }
    pub fn handle(&self) -> HFONT {
        self.0
    }
}
impl Drop for Font {
    fn drop(&mut self) {
        unsafe {
            DeleteObject(self.0);
        }
    }
}
pub struct Fonts {
    pub title: Font,
    pub heading: Font,
    pub body: Font,
    pub small: Font,
    pub bold: Font,
    pub regular: Font,
    pub symbol: Font,
    pub arrow: Font,
    pub mini: Font,
    pub empty: Font,
}
impl Fonts {
    pub fn new(s: Scale) -> Self {
        let make = |h, w| Font::create(s, "Microsoft YaHei UI", h, w);
        let glyph = |h| Font::create(s, "Segoe MDL2 Assets", h, FW_NORMAL);
        Self {
            title: Font::create(s, "Segoe UI", 21, FW_SEMIBOLD),
            heading: make(18, FW_SEMIBOLD),
            body: make(14, FW_NORMAL),
            small: make(12, FW_NORMAL),
            bold: make(14, FW_SEMIBOLD),
            regular: make(13, FW_NORMAL),
            symbol: glyph(16),
            arrow: glyph(10),
            mini: glyph(13),
            empty: glyph(30),
        }
    }
}

pub struct Canvas {
    pub dc: HDC,
    save: i32,
}
impl Canvas {
    pub fn new(dc: HDC) -> Self {
        unsafe {
            let save = SaveDC(dc);
            SetBkMode(dc, TRANSPARENT as i32);
            SelectObject(dc, GetStockObject(DC_BRUSH));
            SelectObject(dc, GetStockObject(DC_PEN));
            Self { dc, save }
        }
    }
    pub fn fill(&self, r: RECT, color: impl Into<Ink>) {
        unsafe {
            SetDCBrushColor(self.dc, color.into().0);
            FillRect(self.dc, &r, GetStockObject(DC_BRUSH));
        }
    }
    pub fn round(&self, r: RECT, diam: i32, bg: impl Into<Ink>, border: impl Into<Ink>) {
        unsafe {
            SetDCBrushColor(self.dc, bg.into().0);
            SetDCPenColor(self.dc, border.into().0);
            RoundRect(self.dc, r.left, r.top, r.right, r.bottom, diam, diam);
        }
    }
    pub fn text(&self, label: &str, r: RECT, font: &Font, color: impl Into<Ink>, alignment: u32) {
        self.text_with_font(label, r, font.handle(), color, alignment)
    }
    pub(super) fn text_with_font(
        &self,
        label: &str,
        mut r: RECT,
        font: HFONT,
        color: impl Into<Ink>,
        alignment: u32,
    ) {
        // The empty UTF-16 Vec has a dangling sentinel pointer (0x2). DrawTextW can
        // inspect the first character even with a zero count, particularly on first paint.
        if label.is_empty() || r.right <= r.left || r.bottom <= r.top {
            return;
        }
        let label = wide(label);
        unsafe {
            SelectObject(self.dc, font);
            SetTextColor(self.dc, color.into().0);
            DrawTextW(
                self.dc,
                label.as_ptr(),
                (label.len() - 1) as i32,
                &mut r,
                DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX | DT_END_ELLIPSIS | alignment,
            );
        }
    }
    pub fn checkbox(
        &self,
        area: RECT,
        s: Scale,
        f: &Fonts,
        on: bool,
        partial: bool,
        enabled: bool,
    ) {
        let side = s.px(16);
        let r = rect(
            (area.left + area.right - side) / 2,
            (area.top + area.bottom - side) / 2,
            side,
            side,
        );
        let color = if !enabled {
            LINE
        } else if on || partial {
            ACCENT
        } else {
            rgb(0xbfc5cf)
        };
        let fill = if on || partial { color } else { WHITE };
        self.round(r, s.px(7), fill, color);
        if partial {
            self.fill(inset(r, s.px(4), s.px(7)), WHITE);
        } else if on {
            self.text("\u{e73e}", r, &f.mini, WHITE, DT_CENTER)
        }
    }
    pub fn width(&self, label: &str, font: &Font) -> i32 {
        if label.is_empty() {
            return 0;
        }
        let mut size = SIZE::default();
        let label = wide(label);
        unsafe {
            SelectObject(self.dc, font.0);
            GetTextExtentPoint32W(self.dc, label.as_ptr(), (label.len() - 1) as i32, &mut size);
        }
        size.cx
    }
    pub fn icon(&self, icon: HICON, x: i32, y: i32, size: i32) {
        if !icon.is_null() {
            unsafe {
                DrawIconEx(self.dc, x, y, icon, size, size, 0, null_mut(), DI_NORMAL);
            }
        }
    }
    pub fn folder(&self, x: i32, y: i32, s: Scale, ink: impl Into<Ink>, bg: impl Into<Ink>) {
        let ink = ink.into();
        let bg = bg.into();
        let p = |n| s.px(n);
        self.round(rect(x, y, p(7), p(6)), p(2), bg, ink);
        self.round(rect(x, y + p(2), p(15), p(11)), p(3), bg, ink);
        self.fill(rect(x + 1, y + p(2), p(7) - 2, 1), bg);
        self.fill(rect(x, y + p(5), p(15), 1), ink);
    }
    pub fn focus(&self, area: RECT) {
        unsafe {
            DrawFocusRect(self.dc, &area);
        }
    }
}
impl Drop for Canvas {
    fn drop(&mut self) {
        unsafe {
            RestoreDC(self.dc, self.save);
        }
    }
}

#[derive(Clone, Copy, Default)]
pub struct Layout {
    pub search: RECT,
    pub list: RECT,
    pub panel: RECT,
    pub status: RECT,
    pub buttons: [RECT; BUTTONS.len()],
    pub columns: [i32; 6],
}
impl Layout {
    #[cfg(test)]
    pub fn new(s: Scale, w: i32, h: i32, preview: bool) -> Self {
        Self::with_panel_progress(s, w, h, if preview { 1.0 } else { 0.0 })
    }

    pub(super) fn panel_width(s: Scale, w: i32) -> i32 {
        (w * 31 / 100).clamp(s.px(276), s.px(368))
    }

    pub(super) fn with_panel_progress(s: Scale, w: i32, h: i32, progress: f32) -> Self {
        let px = |n| s.px(n);
        let mut b = [RECT::default(); BUTTONS.len()];
        let x = w - px(20);
        let compare = w >= px(816);
        let recover = w >= px(962);
        let search_right = x - px(172 + 112 * (compare as i32 + recover as i32));
        let search_width = (w * 37 / 100 - if recover { px(86) } else { 0 })
            .min(search_right - px(242))
            .clamp(px(264), px(400))
            .min(search_right - px(74));
        let search = rect(search_right - search_width, px(17), search_width, px(38));
        b[0] = rect(search_right + px(12), px(17), px(76), px(38));
        b[17] = rect(x - px(79), px(17), px(36), px(38));
        if compare {
            b[22] = rect(search_right + px(93), px(17), px(106), px(38));
        }
        if recover {
            b[16] = rect(x - px(191), px(17), px(106), px(38));
        }
        b[1] = rect(x - px(36), px(17), px(36), px(38)); // Menu
        b[2] = rect(
            search.right - px(32),
            search.top + px(4),
            px(28),
            search.bottom - search.top - px(8),
        );
        // The initial work area and a maximized high-DPI window may both
        // be narrower than the minimum tracking width for manual resizing.
        let narrow = w < px(712);
        let gap = px(if narrow { 6 } else { 8 });
        let right = if narrow { w - px(10) } else { x };
        let uninstall = px(if narrow { 96 } else { 122 });
        let action = px(if w < px(600) {
            64
        } else if narrow {
            92
        } else {
            104
        });
        b[7] = rect(right - uninstall, px(83), uninstall, px(34));
        b[15] = rect(b[7].left - gap - action, px(83), action, px(34));
        b[14] = rect(b[15].left - gap - action, px(83), action, px(34));
        let mut left = b[14].left;
        if w >= px(798) {
            b[13] = rect(x - px(431), px(83), px(77), px(34));
            left = b[13].left;
        }
        if w >= px(920) {
            b[6] = rect(x - px(543), px(83), px(104), px(34));
            left = b[6].left;
        }
        let toggle = if left - px(112) >= px(302) {
            px(104)
        } else {
            px(36)
        };
        b[19] = rect(left - gap - toggle, px(83), toggle, px(34));
        if narrow {
            let tab = ((b[19].left - px(14)) / 3).min(px(92));
            for (i, button) in b[3..=5].iter_mut().enumerate() {
                *button = rect(px(6) + i as i32 * tab, px(78), tab, px(50));
            }
        } else {
            b[3] = rect(px(14), px(78), px(92), px(50));
            b[4] = rect(px(112), px(78), px(88), px(50));
            b[5] = rect(px(206), px(78), px(88), px(50));
        }
        let status = rect(0, h - px(37), w, px(37));
        b[23] = rect(w - px(110), status.top + px(4), px(96), px(29));
        b[24] = rect(w - px(214), status.top + px(4), px(96), px(29));
        if w >= px(650) {
            b[26] = rect(w - px(318), status.top + px(4), px(96), px(29));
        }
        let progress = progress.clamp(0.0, 1.0);
        let expanded = Self::panel_width(s, w);
        let panel_width = (expanded as f32 * progress).round() as i32;
        let body = w - panel_width;
        let panel = rect(body, px(129), panel_width, (status.top - px(129)).max(0));
        let close_x = panel.left + expanded - px(39);
        if close_x < w {
            b[20] = rect(close_x, px(131), px(32), px(31));
        }
        let list = rect(0, px(165), body, (status.top - px(165)).max(1));
        // Resolve responsive breakpoints only at the two endpoints. A column
        // that disappears shrinks to zero along with its header.
        let columns = if progress == 0.0 || progress == 1.0 {
            Self::column_edges(s, body)
        } else {
            let closed = Self::column_edges(s, w);
            let open = Self::column_edges(s, w - expanded);
            std::array::from_fn(|i| {
                closed[i] + ((open[i] - closed[i]) as f32 * progress).round() as i32
            })
        };
        for i in 0..5 {
            b[8 + i] = rect(
                columns[i],
                px(129),
                columns[i + 1] - columns[i],
                list.top - px(129),
            );
        }
        b[18] = rect(0, px(129), px(46), list.top - px(129));
        b[8].left = px(46);
        Self {
            search,
            list,
            panel,
            status,
            buttons: b,
            columns,
        }
    }

    fn column_edges(s: Scale, body: i32) -> [i32; 6] {
        let px = |n| s.px(n);
        let last = body - px(17);
        let date = if body >= px(678) {
            (body * 14 / 100).clamp(px(102), px(160))
        } else {
            0
        };
        let amount = if body >= px(320) {
            (body * 11 / 100).clamp(px(106), px(155))
        } else {
            0
        };
        let ver = if body >= px(551) {
            (body * 16 / 100).clamp(px(100), px(240))
        } else {
            0
        };
        let publisher = if body >= px(420) {
            (body * 21 / 100).max(px(106))
        } else {
            0
        };
        [
            0,
            last - date - amount - ver - publisher,
            last - date - amount - ver,
            last - date - amount,
            last - date,
            last,
        ]
    }
}

impl Ui {
    pub fn draw_background(&self, dc: HDC) {
        let c = Canvas::new(dc);
        let s = self.scale.get();
        let px = |v| s.px(v);
        let fonts = self.fonts.borrow();
        let f = &*fonts;
        let r = client(self.hwnd);
        let w = r.right;
        let l = self.layout.get();
        c.fill(r, WHITE);
        // The frame owns the gaps between the three native tab buttons.
        if let Some(bar) = self.motion.underline(l, s) {
            c.round(bar, px(3), ACCENT, ACCENT);
        }
        c.fill(rect(0, px(72), w, 1), LINE);
        c.icon(self.logo.get(), px(20), px(15), px(42));
        let brand = px(71) + c.width("Fox Uninstaller", &f.title);
        if l.search.left >= brand + px(10) {
            c.text(
                "Fox Uninstaller",
                rect(px(71), 0, l.search.left - px(76), px(71)),
                &f.title,
                TEXT,
                DT_LEFT,
            );
        } else if l.search.left >= px(138) {
            c.text(
                "卸载狐",
                rect(px(71), 0, px(60), px(71)),
                &f.heading,
                TEXT,
                DT_LEFT,
            );
        }
        if l.search.left > brand + px(90) {
            c.fill(rect(brand + px(15), px(27), 1, px(19)), LINE);
            c.text(
                "卸载狐",
                rect(brand + px(30), 0, px(56), px(73)),
                &f.regular,
                MUTED,
                DT_LEFT,
            );
        }
        let focused = unsafe { GetFocus() } == self.edit;
        let border = if focused { ACCENT } else { rgb(0xd6dae1) };
        c.round(l.search, px(14), WHITE, border);
        if focused {
            c.fill(
                rect(
                    l.search.left + px(6),
                    l.search.bottom - 2,
                    l.search.right - l.search.left - px(12),
                    2,
                ),
                ACCENT,
            );
        }
        c.text(
            "\u{e721}",
            rect(l.search.left + px(4), l.search.top, px(33), px(38)),
            &f.symbol,
            if focused { ACCENT } else { MUTED },
            DT_CENTER,
        );
        let model = self.model.borrow();
        if model.query.is_empty() {
            let key = rect(
                l.search.right - px(58),
                l.search.top + px(8),
                px(49),
                px(22),
            );
            c.round(key, px(7), PALE, LINE);
            c.text("Ctrl+F", key, &f.small, MUTED, DT_CENTER);
        }
        c.fill(rect(0, px(128), w, 1), LINE);
        c.fill(rect(0, px(129), w, l.list.top - px(129)), PALE);
        c.fill(rect(0, l.list.top - 1, w, 1), LINE);
        if model.visible.is_empty() {
            let w = l.list.right;
            let y = (l.list.top + l.list.bottom) / 2;
            let (title, hint) = if self.scanning.get() {
                ("正在读取已安装的软件…", "")
            } else if Self::looks_like_path(&model.query) {
                (
                    "按 Enter 反查路径",
                    "查看哪些软件登记了这个位置。也可以直接拖入文件或文件夹。",
                )
            } else if !model.query.is_empty() {
                ("没有匹配的软件", "请更换关键词，或按 Esc 清空搜索。")
            } else {
                ("此范围内没有软件", "可切换到全部应用，或按 F5 刷新。")
            };
            c.text(
                if self.scanning.get() {
                    "\u{e72c}"
                } else {
                    "\u{e721}"
                },
                rect(0, y - px(61), w, px(45)),
                &f.empty,
                FAINT,
                DT_CENTER,
            );
            c.text(
                title,
                rect(0, y - px(9), w, px(28)),
                &f.bold,
                TEXT,
                DT_CENTER,
            );
            c.text(
                hint,
                rect(0, y + px(21), w, px(24)),
                &f.regular,
                MUTED,
                DT_CENTER,
            );
        }
        if l.panel.left < l.panel.right {
            self.draw_preview(&c, f);
        }
        c.fill(l.status, PALE);
        c.fill(rect(0, l.status.top, w, 1), LINE);
        let selected = self.selection_count();
        let mut stats = if selected > 0 {
            format!("已选 {selected} / {} 个应用", model.visible.len())
        } else {
            format!("{} 个应用", model.visible.len())
        };
        let count_len = stats.len();
        if model.known_sizes > 0 {
            let size = catalog::size(Some(model.total_kib));
            let _ = write!(stats, "   ·   列表已知大小 {size}");
            if model.estimated_sizes > 0 {
                let _ = write!(stats, "（含 {} 项估算）", model.estimated_sizes);
            } else {
                let _ = write!(stats, "（{} 项）", model.known_sizes);
            }
        }
        let note = self.status.borrow();
        let message = if self.scanning.get() {
            "正在刷新…"
        } else if self.running.get() || self.compare_next.get() {
            note.as_str()
        } else if self.issue().is_some() {
            "无法常规卸载，查看详情了解原因"
        } else {
            note.as_str()
        };
        let bar = inset(l.status, px(22), 0);
        let right = w - px(if w >= px(650) { 336 } else { 232 });
        // Keep both the checked count and action feedback ahead of the size summary.
        let mut split = bar.left + c.width(&stats, &f.small) + px(10);
        if stats.len() > count_len && split + px(6) + c.width(message, &f.small) > right {
            stats.truncate(count_len);
            split = bar.left + c.width(&stats, &f.small) + px(10);
        }
        c.fill(rect(right + px(8), bar.top + px(11), 1, px(15)), LINE);
        c.text(
            &stats,
            RECT {
                right: split - px(6),
                ..bar
            },
            &f.small,
            SOFT,
            DT_LEFT,
        );
        c.text(
            message,
            RECT {
                left: split + px(6),
                right,
                ..bar
            },
            &f.small,
            MUTED,
            DT_RIGHT,
        );
    }

    pub fn draw_button(&self, di: &DRAWITEMSTRUCT) {
        let id = di.CtlID;
        let c = Canvas::new(di.hDC);
        let s = self.scale.get();
        let px = |n| s.px(n);
        let fonts = self.fonts.borrow();
        let f = &*fonts;
        let r = di.rcItem;
        let w = r.right;
        let h = r.bottom;
        let down = di.itemState & ODS_SELECTED != 0;
        let active = di.itemState & ODS_DISABLED == 0;
        let heat = if !active {
            0.0
        } else if down {
            1.0
        } else {
            self.hover_amount(id)
        };
        let tint = |a, b| Ink::blend(a, b, heat);
        let hover = heat >= 0.5;
        let fg = if !active {
            FAINT
        } else if down {
            ACCENT
        } else {
            TEXT
        };
        c.fill(r, WHITE);
        match id {
            RECEIPTS | LOOKUP | LEDGER => {
                c.fill(r, PALE);
                if heat > 0.0 {
                    let bg = tint(PALE, WARM);
                    c.round(r, px(9), bg, bg);
                }
                let ink = if hover {
                    ACCENT
                } else if active {
                    SOFT
                } else {
                    FAINT
                };
                c.text(
                    match id {
                        LOOKUP => "\u{e721}",
                        LEDGER => "\u{e9d2}",
                        _ => "\u{e81c}",
                    },
                    rect(px(5), 0, px(22), h),
                    &f.mini,
                    ink,
                    DT_CENTER,
                );
                c.text(
                    button_label(id),
                    rect(px(31), 0, w - px(31), h),
                    &f.regular,
                    ink,
                    DT_LEFT,
                );
            }
            KEEP_PATH | LOOKUP_PATH => {
                let (label, kept, _) = if id == LOOKUP_PATH {
                    (button_label(id), false, true)
                } else {
                    self.keep_button_state()
                };
                let (bg, stroke, ink) = if !active {
                    (Ink::from(PALE), PALE, MUTED)
                } else if kept {
                    (WARM.into(), ACCENT, ACCENT)
                } else {
                    (
                        tint(WHITE, rgb(0xeef0f4)),
                        rgb(0xd6dae1),
                        if hover { TEXT } else { SOFT },
                    )
                };
                let alpha = self.motion.paths();
                c.fill(r, PALE);
                c.round(
                    r,
                    px(9),
                    Ink::blend(PALE, bg, alpha),
                    Ink::blend(PALE, stroke, alpha),
                );
                c.text(label, r, &f.small, Ink::blend(PALE, ink, alpha), DT_CENTER);
            }
            PATHS => {
                let open = self.sidebar.visible();
                let (bg, stroke, ink) = if open {
                    (WARM.into(), tint(WARM, ACCENT), ACCENT)
                } else {
                    (
                        tint(WHITE, PALE),
                        Ink::from(if active { rgb(0xd6dae1) } else { LINE }),
                        fg,
                    )
                };
                c.round(r, px(13), bg, stroke);
                let x = if w > px(60) { px(14) } else { (w - px(15)) / 2 };
                let y = (h - px(14)) / 2;
                c.round(rect(x, y, px(16), px(14)), px(3), bg, ink);
                c.fill(rect(x + px(10), y, 1, px(14)), ink);
                if open {
                    c.fill(rect(x + px(10), y + 1, px(5), px(14) - 2), ink);
                }
                if w > px(60) {
                    c.text(
                        "路径预览",
                        rect(x + px(23), 0, w - x - px(23), h),
                        &f.regular,
                        ink,
                        DT_LEFT,
                    );
                }
            }
            HIDE_PATHS => {
                c.fill(r, PALE);
                if heat > 0.0 {
                    let bg = tint(PALE, LINE);
                    c.round(inset(r, px(2), px(2)), px(8), bg, bg);
                }
                c.text(
                    "\u{e711}",
                    r,
                    &f.mini,
                    Ink::blend(PALE, if hover { TEXT } else { MUTED }, self.motion.panel()),
                    DT_CENTER,
                );
            }
            REFRESH | DETAILS | FOLDER | UNINSTALL | SCAN | FORCE | RECOVER | COMPARE => {
                let (icon, title) = match id {
                    DETAILS => ("\u{e946}", "详情"),
                    REFRESH => ("\u{e72c}", "刷新"),
                    COMPARE => ("\u{e8ab}", "安装对比"),
                    FOLDER => ("", "打开目录"),
                    SCAN => ("\u{e721}", "卸载预检"),
                    FORCE => ("\u{e7ba}", "强制卸载"),
                    RECOVER => ("\u{e777}", "恢复中心"),
                    _ if self.analysis.preparing() => ("\u{e71a}", "取消准备"),
                    _ if self.running.get() && self.queue.borrow().can_stop() => {
                        ("\u{e71a}", "停止队列")
                    }
                    _ if self.selection_count() > 1 => ("\u{e74d}", "批量卸载"),
                    _ => ("\u{e74d}", "卸载"),
                };
                let (bg, stroke, ink) = if id == UNINSTALL {
                    let color = if !active {
                        PALE.into()
                    } else if down {
                        rgb(0xae3204).into()
                    } else {
                        tint(ACCENT, rgb(0xc83d0b))
                    };
                    (
                        color,
                        if active { color } else { LINE.into() },
                        if active { WHITE } else { FAINT },
                    )
                } else if id == COMPARE && active && self.compare_next.get() {
                    (WARM.into(), WARM.into(), ACCENT)
                } else if matches!(id, REFRESH | RECOVER | COMPARE) {
                    let color = tint(WHITE, rgb(0xf0f2f5));
                    (color, color, fg)
                } else {
                    (
                        tint(WHITE, PALE),
                        Ink::from(if active { rgb(0xd6dae1) } else { LINE }),
                        if id == FORCE && active {
                            rgb(0xb33b2c)
                        } else {
                            fg
                        },
                    )
                };
                c.round(r, px(13), bg, stroke);
                let font = if id == UNINSTALL { &f.bold } else { &f.regular };
                let tw = c.width(title, font);
                if w < tw + px(30) {
                    // Keep the action's full label when an icon no longer fits.
                    c.text(title, r, font, ink, DT_CENTER);
                } else {
                    let x = (w - tw - px(22)) / 2;
                    if id == FOLDER {
                        c.folder(x, (h - px(13)) / 2, s, ink, bg);
                    } else {
                        c.text(icon, rect(x, 0, px(16), h), &f.mini, ink, DT_CENTER);
                    }
                    c.text(
                        title,
                        rect(x + px(22), 0, tw + px(4), h),
                        font,
                        ink,
                        DT_LEFT,
                    );
                }
            }
            MENU | CLEAR | THEME => {
                if heat > 0.0 {
                    let bg = tint(WHITE, PALE);
                    c.round(inset(r, 1, 1), px(10), bg, bg);
                }
                c.text(
                    match id {
                        MENU => "\u{e712}",
                        THEME if theme::dark() => "\u{e706}",
                        THEME => "\u{e708}",
                        _ => "\u{e711}",
                    },
                    r,
                    if id != CLEAR { &f.symbol } else { &f.mini },
                    fg,
                    DT_CENTER,
                );
                if id == MENU && self.updates.has_update() {
                    c.round(rect(w - px(11), px(4), px(7), px(7)), px(7), ACCENT, ACCENT);
                }
            }
            ALL | USER | MACHINE => {
                let (scope, title) = scope_label(id);
                let chosen = self.model.borrow().scope == scope;
                let color = if chosen {
                    ACCENT
                } else if hover {
                    TEXT
                } else {
                    SOFT
                };
                if heat > 0.0 {
                    let bg = tint(WHITE, PALE);
                    c.round(inset(r, px(3), px(7)), px(12), bg, bg);
                }
                c.text(
                    title,
                    inset(r, 0, px(1)),
                    if chosen { &f.bold } else { &f.body },
                    color,
                    DT_CENTER,
                );
                let l = self.layout.get();
                if let Some(mut bar) = self.motion.underline(l, s) {
                    let tab = l.buttons[3 + (id - ALL) as usize];
                    bar.left -= tab.left;
                    bar.right -= tab.left;
                    bar.top -= tab.top;
                    bar.bottom -= tab.top;
                    c.round(bar, px(3), ACCENT, ACCENT);
                } else if chosen {
                    c.round(
                        rect(px(14), h - px(3), w - px(28), px(3)),
                        px(3),
                        ACCENT,
                        ACCENT,
                    );
                }
            }
            SELECT_ALL => {
                let selected = self.selection_count();
                let total = self.model.borrow().visible.len();
                c.fill(r, tint(PALE, rgb(0xeef0f4)));
                c.fill(rect(0, h - 1, w, 1), LINE);
                c.checkbox(
                    r,
                    s,
                    f,
                    selected > 0 && selected == total,
                    selected > 0 && selected < total,
                    total > 0,
                );
            }
            FIRST_COL..=LAST_COL => {
                let i = (id - FIRST_COL) as usize;
                let m = self.model.borrow();
                let sorted = m.sort == COLUMNS[i];
                c.fill(r, tint(PALE, rgb(0xeef0f4)));
                c.fill(rect(0, h - 1, w, 1), LINE);
                let icon = if m.descending { "\u{e70d}" } else { "\u{e70e}" };
                let right = i == 3;
                let label = LABELS[i];
                let tw = c.width(label, &f.regular);
                let x = if right {
                    w - px(21) - tw
                } else if i == 0 {
                    px(38)
                } else {
                    px(12)
                };
                c.text(
                    label,
                    rect(x, 0, tw + px(3), h),
                    &f.regular,
                    if sorted { TEXT } else { SOFT },
                    DT_LEFT,
                );
                if sorted {
                    c.text(
                        icon,
                        rect(
                            if right { x - px(18) } else { x + tw + px(5) },
                            0,
                            px(14),
                            h,
                        ),
                        &f.arrow,
                        ACCENT,
                        DT_CENTER,
                    );
                }
            }
            _ => {}
        }
        if di.itemState & ODS_FOCUS != 0 && di.itemState & ODS_NOFOCUSRECT == 0 {
            c.focus(inset(r, px(4), px(4)))
        }
    }

    pub fn draw_row(&self, draw: &NMCUSTOMDRAW) {
        let idx = draw.dwItemSpec;
        // The virtual list can request an item paint with empty bounds while
        // scrolling. Centering a fixed-size icon in that rect draws half of
        // it at y=0, over the first row. Ignore non-paints and use the list's
        // full row for centering even when only a strip needs repainting.
        if draw.rc.bottom <= draw.rc.top || draw.rc.right <= draw.rc.left {
            return;
        }
        let mut r = RECT {
            left: LVIR_BOUNDS as i32,
            ..Default::default()
        };
        let viewport = client(self.list);
        if send(self.list, LVM_GETITEMRECT, idx, &mut r as *mut _ as isize) == 0
            || r.bottom <= r.top
            || r.top >= viewport.bottom
            || r.bottom <= 0
            || r.bottom <= draw.rc.top
            || r.top >= draw.rc.bottom
        {
            return;
        }
        r.left = 0;
        r.right = viewport.right;
        let m = self.model.borrow();
        let Some(&item_id) = m.visible.get(idx) else {
            return;
        };
        let item = &m.items[item_id];
        let s = self.scale.get();
        let px = |n| s.px(n);
        let l = self.layout.get();
        let fonts = self.fonts.borrow();
        let f = &*fonts;
        let c = Canvas::new(draw.hdc);
        unsafe {
            IntersectClipRect(
                c.dc,
                r.left,
                r.top.max(0),
                r.right,
                r.bottom.min(viewport.bottom),
            );
        }
        let h = r.bottom - r.top;
        let state = unsafe {
            SendMessageW(
                self.list,
                LVM_GETITEMSTATE,
                idx,
                (LVIS_SELECTED | LVIS_FOCUSED) as isize,
            )
        } as u32;
        let selected = state & LVIS_SELECTED != 0;
        let hot = draw.uItemState & CDIS_HOT != 0;
        let reveal = self.motion.selection(idx);
        c.fill(
            r,
            if selected {
                Ink::blend(WHITE, WARM, 0.25 + 0.75 * reveal)
            } else if hot {
                rgb(0xf6f8fc).into()
            } else {
                WHITE.into()
            },
        );
        c.fill(
            rect(px(22), r.bottom - 1, r.right - px(38), 1),
            rgb(0xf0f1f4),
        );
        if selected {
            let inset = (px(9) as f32 * (1.0 - reveal)).round() as i32;
            c.round(
                rect(px(5), r.top + px(7) + inset, px(3), h - px(14) - 2 * inset),
                px(3),
                ACCENT,
                ACCENT,
            );
        }
        let checkbox = rect(0, r.top, px(46), h);
        c.checkbox(checkbox, s, f, selected, false, true);
        // CDRF_SKIPDEFAULT also suppresses the native keyboard cue. Space
        // leaves focus on the row, independently of whether it is checked.
        if state & LVIS_FOCUSED != 0
            && unsafe { GetFocus() } == self.list
            && send(self.list, WM_QUERYUISTATE, 0, 0) as u32 & UISF_HIDEFOCUS == 0
        {
            c.focus(inset(checkbox, px(10), px(7)));
        }
        let side = px(24);
        let x = px(49);
        let y = r.top + (h - side) / 2;
        if let Some(icon) = self.icons.borrow().get(item_id).and_then(Option::as_ref) {
            c.icon(icon.handle(), x, y, side);
        } else {
            let first = item.data.name.chars().next().unwrap_or('?');
            let palette = [
                (0xe9f0ff, 0x345da8),
                (0xeae8fa, 0x6155a3),
                (0xe2f4f1, 0x236c62),
                (0xfdece1, 0x9e4c21),
                (0xe9edf4, 0x4a587a),
            ];
            let (bg, fg) = palette[first as usize % palette.len()];
            let tile = rect(x, y, side, side);
            c.round(tile, px(10), rgb(bg), rgb(bg));
            c.text(
                &first.to_uppercase().to_string(),
                tile,
                &f.regular,
                rgb(fg),
                DT_CENTER,
            );
        }
        for (i, col) in COLUMNS.iter().enumerate() {
            if l.columns[i + 1] == l.columns[i] {
                continue;
            }
            let left = if i == 0 {
                px(84)
            } else {
                l.columns[i] + px(12)
            };
            let right = l.columns[i + 1] - if i == 3 { px(21) } else { px(10) };
            c.text(
                item.field(*col),
                rect(left, r.top, right - left, h),
                if i == 0 { &f.body } else { &f.regular },
                if i == 0 { TEXT } else { SOFT },
                if i == 3 { DT_RIGHT } else { DT_LEFT },
            );
        }
    }
}
