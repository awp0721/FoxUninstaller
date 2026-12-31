//! Owned, resizable review window shared by batch, scan results and the recovery center.
//! Checking a row is separate from focusing it. Enter on the list never confirms a change.
use super::*;
mod changes;
#[cfg(test)]
mod interactions;
mod lookup;
mod releases;
pub(super) use lookup::dropped_path;
use lookup::{INPUT, LOOKUP_READY, MEASURE, SEARCH};

#[derive(Clone, Copy, Eq, PartialEq)]
enum View {
    Review,
    Scan(cleanup::Mode),
    Recovery,
    Releases,
    Changes,
    Tracking,
    Analysis,
    Lookup,
    Receipts(usize),
}
impl View {
    fn split(self) -> bool {
        matches!(
            self,
            Self::Analysis | Self::Changes | Self::Tracking | Self::Lookup | Self::Receipts(_)
        )
    }
    fn link_label(self) -> Option<&'static str> {
        match self {
            Self::Tracking => Some("查看明细"),
            Self::Changes | Self::Lookup => Some("在列表中定位"),
            Self::Receipts(_) => Some("打开恢复中心"),
            Self::Recovery => Some("查看回执"),
            _ => None,
        }
    }
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum ChangeAction {
    Locate(usize),
    Record,
}
const CLASS_NAME: *const u16 = w!("FoxUninstaller.Review.2");
const ROWS: u32 = 301;
const INFO: u32 = 302;
const TOGGLE: u32 = 303;
const ACCEPT: u32 = 304;
const PURGE: u32 = 305;
const CANCEL: u32 = 306;
const LOCATE: u32 = 307;
const IDS: [u32; 6] = [ROWS, INFO, TOGGLE, ACCEPT, PURGE, CANCEL];

#[derive(Clone, Copy)]
pub(super) enum Mark {
    Direct,
    Verified,
    Check,
    Reference,
    Protect,
    Kept,
}

impl Mark {
    fn label(self) -> &'static str {
        match self {
            Self::Direct => "登记匹配",
            Self::Verified => "深度匹配",
            Self::Check => "谨慎核对",
            Self::Reference => "只读线索",
            Self::Protect => "自动保护",
            Self::Kept => "本次保留",
        }
    }
}

pub struct Row {
    mark: Option<Mark>,
    pub title: String,
    pub detail: String,
    enabled: bool,
    restore_only: bool,
    checked: Cell<bool>,
    locatable: bool,
    route: Option<lookup::Route>,
    metrics: Vec<(&'static str, usize)>,
}
impl Row {
    pub(super) fn marked(mut self, mark: Mark) -> Self {
        self.mark = Some(mark);
        self
    }
    pub fn choice(title: String, detail: String, selected: bool) -> Self {
        Self {
            mark: None,
            title,
            detail,
            enabled: true,
            restore_only: false,
            checked: Cell::new(selected),
            locatable: false,
            route: None,
            metrics: Vec::new(),
        }
    }
    pub fn info(title: String, detail: String) -> Self {
        Self {
            mark: None,
            title,
            detail,
            enabled: false,
            restore_only: false,
            checked: Cell::new(false),
            locatable: false,
            route: None,
            metrics: Vec::new(),
        }
    }
    pub fn change(name: String, detail: String, locatable: bool) -> Self {
        Self {
            locatable,
            ..Self::info(name, detail)
        }
    }
    pub fn receipt(
        title: String,
        detail: String,
        locatable: bool,
        metrics: Vec<(&'static str, usize)>,
    ) -> Self {
        Self {
            metrics,
            ..Self::change(title, detail, locatable)
        }
    }
    pub fn recovery(title: String, detail: String, locatable: bool) -> Self {
        Self {
            locatable,
            ..Self::choice(title, detail, false)
        }
    }

    pub fn recovery_item(record: &cleanup::Record, linked: bool) -> Self {
        let mut row = Self::recovery(record.title(), record.detail(), linked);
        row.restore_only = record.restore_only();
        if record.private_folder() {
            row.detail.push_str(
                "\n恢复和永久清理都会核对目录内的文件。内容已变化时跳过，恢复不会覆盖同名目录。",
            );
        } else if record.paired_cache() {
            row.detail.push_str("\n显示名和发布者一起恢复。任何一项已有新值，都会保留当前缓存和加密备份。永久清理只删除备份。");
        } else if record.binding() {
            row.detail.push_str("\n恢复只写回原登记值。原文件重新出现或登记发生变化时跳过。永久清理只删除加密备份。");
        } else if record.service() {
            row.detail.push_str(
                "\n仅恢复为手动启动，不启动服务或加载驱动。配置变更或文件重新出现时跳过。",
            );
        } else if record.task() {
            row.detail
                .push_str("\n已停用的计划任务。恢复将重新启用原任务，无法永久清理。");
        } else if record.autostart() {
            row.detail
                .push_str("\n恢复后，此项可能在下次登录时自动运行。");
        }
        if record.is_folder() {
            row.route = Some(lookup::Route::Recovery(Box::new(record.clone())));
        }
        row
    }
}
pub struct Choice {
    pub indices: Vec<usize>,
    pub purge: bool,
    pub link: Option<usize>,
}
struct Dialog {
    hwnd: HWND,
    title: String,
    hint: String,
    rows: RefCell<Vec<Row>>,
    lookup: Option<lookup::Panel>,
    primary: Option<String>,
    view: View,
    scale: Cell<Scale>,
    fonts: RefCell<Fonts>,
    result: Cell<u32>,
}
impl Drop for Dialog {
    fn drop(&mut self) {
        unsafe {
            if IsWindow(self.hwnd) != 0 {
                SetWindowLongPtrW(self.hwnd, GWLP_USERDATA, 0);
                DestroyWindow(self.hwnd);
            }
        }
    }
}
impl Dialog {
    fn create(
        ui: &Ui,
        title: &str,
        hint: &str,
        rows: Vec<Row>,
        primary: Option<&str>,
        view: View,
    ) -> Result<Box<Self>, String> {
        let s = ui.scale.get();
        let size = if view == View::Analysis {
            (938, 690)
        } else if matches!(view, View::Scan(_)) {
            (878, 690)
        } else if matches!(view, View::Receipts(_) | View::Lookup) {
            (878, 650)
        } else {
            (770, 588)
        };
        let hwnd = modal::create(ui, title, CLASS_NAME, Some(proc), size)?;
        let lookup = match view {
            View::Lookup => Some(lookup::Panel::new(Some(ui))),
            View::Recovery if rows.iter().any(|r| r.route.is_some()) => {
                Some(lookup::Panel::new(None))
            }
            _ => None,
        };
        let dialog = Box::new(Self {
            hwnd,
            title: title.into(),
            hint: hint.into(),
            rows: RefCell::new(rows),
            lookup,
            primary: primary.map(str::to_owned),
            view,
            scale: Cell::new(s),
            fonts: RefCell::new(Fonts::new(s)),
            result: Cell::new(0),
        });
        unsafe {
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, (&*dialog as *const Self) as isize);
        }
        theme::title(hwnd);
        let extra = (view == View::Lookup)
            .then_some([INPUT, SEARCH])
            .into_iter()
            .flatten();
        for id in IDS
            .into_iter()
            .chain(view.link_label().map(|_| LOCATE))
            .chain(extra)
            .chain(dialog.lookup.as_ref().map(|_| MEASURE))
        {
            let (class, flags, label) = match id {
                INPUT => (WC_EDITW, ES_AUTOHSCROLL as u32, ""),
                SEARCH => (WC_BUTTONW, BS_OWNERDRAW as u32, "反查"),
                MEASURE => (WC_BUTTONW, BS_OWNERDRAW as u32, "估算占用"),
                ROWS => (
                    WC_LISTBOXW,
                    WS_VSCROLL
                        | (LBS_NOINTEGRALHEIGHT | LBS_HASSTRINGS | LBS_NOTIFY | LBS_OWNERDRAWFIXED)
                            as u32,
                    "",
                ),
                INFO => (
                    WC_EDITW,
                    WS_VSCROLL | (ES_READONLY | ES_MULTILINE | ES_AUTOVSCROLL) as u32,
                    "",
                ),
                TOGGLE => (WC_BUTTONW, BS_OWNERDRAW as u32, "全选"),
                ACCEPT => (WC_BUTTONW, BS_OWNERDRAW as u32, primary.unwrap_or("确定")),
                PURGE => (WC_BUTTONW, BS_OWNERDRAW as u32, "永久清理"),
                LOCATE => (
                    WC_BUTTONW,
                    BS_OWNERDRAW as u32,
                    view.link_label().unwrap_or_default(),
                ),
                _ => (
                    WC_BUTTONW,
                    BS_OWNERDRAW as u32,
                    if dialog.has_checks() {
                        "取消"
                    } else {
                        "关闭"
                    },
                ),
            };
            let control = unsafe {
                CreateWindowExW(
                    0,
                    class,
                    wide(label).as_ptr(),
                    WS_CHILD | WS_VISIBLE | WS_TABSTOP | flags,
                    0,
                    0,
                    1,
                    1,
                    hwnd,
                    id as usize as HMENU,
                    module(),
                    null(),
                )
            };
            if control.is_null() {
                return Err(std::io::Error::last_os_error().to_string());
            }
            if matches!(id, ROWS | INFO | INPUT) {
                theme::controls(control)
            }
        }
        if view == View::Lookup {
            dialog.prepare_lookup();
        }
        if dialog.lookup.is_some() {
            show(dialog.get(MEASURE), false);
        }
        show(dialog.get(PURGE), view == View::Recovery);
        show(dialog.get(ACCEPT), primary.is_some());
        show(dialog.get(TOGGLE), dialog.can_bulk());
        if view.link_label().is_some() {
            show(
                dialog.get(LOCATE),
                view == View::Lookup || dialog.has_targets(),
            );
        }
        let list = dialog.get(ROWS);
        unsafe {
            SetWindowSubclass(list, Some(list_proc), ROWS as usize, 0);
        }
        dialog.rescale(s);
        dialog.fill_list()?;
        Ok(dialog)
    }
    fn fill_list(&self) -> Result<(), String> {
        let list = self.get(ROWS);
        for row in self.rows.borrow().iter() {
            let detail = match self.view {
                View::Releases => row.release_date(),
                view if view.split() => row.change_lines().0,
                _ => &row.detail,
            };
            if send(
                list,
                LB_ADDSTRING,
                0,
                wide(&format!(
                    "{}  {}  {detail}",
                    row.mark.map_or("", Mark::label),
                    row.title
                ))
                .as_ptr() as isize,
            ) < 0
            {
                return Err("无法显示完整清单，操作已取消。".into());
            }
        }
        let first = match self.view {
            View::Receipts(i) if i < self.rows.borrow().len() => i,
            _ => 0,
        };
        send(list, LB_SETCURSEL, first, 0);
        self.update_detail();
        self.update_buttons();
        Ok(())
    }
    fn get(&self, id: u32) -> HWND {
        unsafe { GetDlgItem(self.hwnd, id as i32) }
    }
    fn has_checks(&self) -> bool {
        matches!(self.view, View::Review | View::Recovery | View::Scan(_)) && self.primary.is_some()
    }
    fn can_bulk(&self) -> bool {
        self.has_checks()
            && !matches!(
                self.view,
                View::Scan(cleanup::Mode::Force | cleanup::Mode::After)
            )
    }
    fn rescale(&self, s: Scale) {
        self.scale.set(s);
        let f = Fonts::new(s);
        send(self.get(ROWS), WM_SETFONT, f.body.handle() as usize, 0);
        let info = if self.view == View::Releases || self.view.split() {
            &f.body
        } else {
            &f.regular
        };
        send(self.get(INFO), WM_SETFONT, info.handle() as usize, 0);
        if self.view == View::Lookup {
            send(self.get(INPUT), WM_SETFONT, f.body.handle() as usize, 0);
        }
        send(
            self.get(ROWS),
            LB_SETITEMHEIGHT,
            0,
            self.row_height() as isize,
        );
        self.fonts.replace(f);
        self.layout();
    }
    fn row_height(&self) -> i32 {
        self.scale.get().px(if self.view.split() { 67 } else { 57 })
    }
    // Keep a separate click target for inspecting a path without scheduling
    // that item for uninstall, isolation, restore or permanent removal.
    fn inspect_area(&self, row: RECT) -> RECT {
        let w = self.scale.get().px(76);
        rect(row.right - w, row.top, w, row.bottom - row.top)
    }
    fn detail_height(&self, height: i32) -> i32 {
        let s = self.scale.get();
        if matches!(self.view, View::Scan(_)) {
            return (height / 4).clamp(s.px(62), s.px(150));
        }
        let small = height < s.px(460);
        s.px(
            match (self.view == View::Recovery && self.lookup.is_some(), small) {
                (true, true) => 60,
                (true, false) => 102,
                (false, true) => 42,
                (false, false) => 61,
            },
        )
    }
    fn resize(&self) {
        let list = self.get(ROWS);
        let active = send(list, LB_GETCURSEL, 0, 0);
        let mut r = RECT::default();
        let visible = active >= 0
            && send(list, LB_GETITEMRECT, active as _, &mut r as *mut _ as _) != LB_ERR as isize
            && r.bottom > 0
            && r.top < client(list).bottom;
        self.layout();
        let height = client(list).bottom;
        if visible && r.bottom > height {
            // Keep the details and their row together when shrinking. Leave a
            // manually scrolled list alone if it was already off screen.
            let rows = (height / self.row_height()).max(1) as usize;
            send(
                list,
                LB_SETTOPINDEX,
                (active as usize + 1).saturating_sub(rows),
                0,
            );
        }
    }
    fn layout(&self) {
        let s = self.scale.get();
        let p = |n| s.px(n);
        let r = client(self.hwnd);
        let w = r.right;
        let h = r.bottom;
        let x = w - p(22);
        let y = h - p(54);
        place(self.get(CANCEL), rect(x - p(85), y, p(85), p(35)));
        if self.view.split() {
            self.layout_changes(r);
            invalidate(self.hwnd);
            return;
        }
        if self.view == View::Releases {
            self.layout_releases(r);
        } else {
            let info_h = self.detail_height(h);
            let info_y = y - p(24) - info_h;
            place(
                self.get(ROWS),
                rect(p(22), p(96), w - p(44), info_y - p(116)),
            );
            let reserve = if self.lookup.is_some() {
                place(self.get(MEASURE), rect(w - p(124), info_y, p(94), p(33)));
                p(105)
            } else {
                0
            };
            place(
                self.get(INFO),
                rect(p(30), info_y, w - p(60) - reserve, info_h),
            );
        }
        let mut toggle_width = p(181);
        if self.view == View::Recovery && self.has_targets() {
            let link_x = x - p(435);
            place(self.get(LOCATE), rect(link_x, y, p(92), p(35)));
            toggle_width = toggle_width.min(link_x - p(23));
        }
        place(self.get(TOGGLE), rect(p(17), y, toggle_width, p(35)));
        place(self.get(ACCEPT), rect(x - p(221), y, p(126), p(35)));
        place(self.get(PURGE), rect(x - p(333), y, p(102), p(35)));
        invalidate(self.hwnd);
    }
    fn selected(&self) -> Vec<usize> {
        self.rows
            .borrow()
            .iter()
            .enumerate()
            .filter_map(|(i, r)| (r.enabled && r.checked.get()).then_some(i))
            .collect()
    }
    fn toggle(&self, index: usize) {
        if let Some(row) = self.rows.borrow().get(index)
            && row.enabled
            && self.has_checks()
        {
            row.checked.set(!row.checked.get());
            self.update_buttons()
        }
    }
    fn set_all(&self, checked: bool) {
        if checked && !self.can_bulk() {
            return;
        }
        for row in self.rows.borrow().iter() {
            row.checked.set(row.enabled && checked);
        }
        self.update_buttons();
    }
    fn check_counts(&self) -> (usize, usize) {
        self.rows
            .borrow()
            .iter()
            .filter(|row| row.enabled)
            .fold((0, 0), |(checked, total), row| {
                (checked + usize::from(row.checked.get()), total + 1)
            })
    }
    fn update_detail(&self) {
        let i = send(self.get(ROWS), LB_GETCURSEL, 0, 0) as usize;
        if let Some(panel) = &self.lookup {
            // Clicking the current row's checkbox is not a focus change.
            // Keep an in-flight or completed estimate visible in that case.
            if panel.focus.replace(Some(i)) == Some(i) {
                return;
            }
            if self.view == View::Lookup {
                show(
                    self.get(ACCEPT),
                    !self.is_isolation() && !self.is_receipt_hit(),
                );
                unsafe {
                    SetWindowTextW(self.get(LOCATE), wide(self.link_text()).as_ptr());
                }
            }
            self.reset_measure(i);
        }
        if let Some(row) = self.rows.borrow().get(i) {
            let detail = match self.view {
                View::Releases => row.release_notes(),
                view if view.split() => row.change_lines().2,
                _ => &row.detail,
            };
            let value = detail.replace("\r\n", "\n").replace('\n', "\r\n");
            unsafe {
                SetWindowTextW(self.get(INFO), wide(&value).as_ptr());
            }
        }
        send(self.get(INFO), EM_SETSEL, 0, 0);
        send(self.get(INFO), EM_SCROLLCARET, 0, 0);
        if self.view == View::Releases || self.view.split() || self.view.link_label().is_some() {
            self.update_buttons();
            invalidate(self.hwnd);
        }
    }
    fn can_accept(&self) -> bool {
        if self.view == View::Lookup {
            return self.primary.is_some() && self.can_preflight();
        }
        if self.view.split() {
            return self.primary.is_some();
        }
        self.primary.is_some()
            && if self.view == View::Releases {
                // Navigation and activation are independent. Only the newest
                // release is offered, even if an older row is highlighted.
                send(self.get(ROWS), LB_GETCURSEL, 0, 0) == 0
            } else {
                self.rows
                    .borrow()
                    .iter()
                    .any(|r| r.enabled && r.checked.get())
            }
    }
    fn can_purge(&self) -> bool {
        self.view == View::Recovery
            && !self
                .rows
                .borrow()
                .iter()
                .any(|row| row.checked.get() && row.restore_only)
    }
    fn update_buttons(&self) {
        let enabled = self.can_accept();
        if self.has_checks() && !self.can_bulk() {
            invalidate(self.hwnd);
        }
        if self.can_bulk() {
            let (checked, total) = self.check_counts();
            let button = self.get(TOGGLE);
            let label = if total > 0 && checked == total {
                w!("取消全选")
            } else {
                w!("全选")
            };
            unsafe {
                EnableWindow(button, (total > 0) as i32);
                SetWindowTextW(button, label);
            }
        }
        if self.view.link_label().is_some() {
            unsafe {
                EnableWindow(self.get(LOCATE), self.change_target().is_some() as i32);
            }
            invalidate(self.get(LOCATE));
        }
        for id in [ACCEPT, PURGE] {
            unsafe {
                EnableWindow(
                    self.get(id),
                    (enabled && (id == ACCEPT || self.can_purge())) as i32,
                );
            }
            invalidate(self.get(id));
        }
        invalidate(self.get(ROWS));
        invalidate(self.get(TOGGLE));
    }
    fn command(&self, id: u32) {
        match id {
            CANCEL => self.result.set(CANCEL),
            SEARCH if self.view == View::Lookup => self.search_path(),
            MEASURE if self.lookup.is_some() => self.measure_folder(),
            LOCATE if self.change_target().is_some() => self.result.set(LOCATE),
            ACCEPT if matches!(self.view, View::Receipts(_)) && self.can_accept() => {
                let edit = self.get(INFO);
                unsafe {
                    SetFocus(edit);
                }
                send(edit, EM_SETSEL, 0, -1);
                #[cfg(not(test))]
                send(edit, WM_COPY, 0, 0);
            }
            ACCEPT | PURGE if (id != PURGE || self.can_purge()) && self.can_accept() => {
                self.result.set(id)
            }
            TOGGLE if self.can_bulk() => {
                let (checked, total) = self.check_counts();
                self.set_all(checked < total);
            }
            _ => {}
        }
    }
    fn background(&self, dc: HDC) {
        let c = Canvas::new(dc);
        let s = self.scale.get();
        let p = |n| s.px(n);
        let f = self.fonts.borrow();
        let r = client(self.hwnd);
        let w = r.right;
        c.fill(r, WHITE);
        if self.view == View::Lookup {
            self.draw_query(&c, &f, r);
            self.change_background(&c, &f, r);
            return;
        }
        c.text(
            &self.title,
            rect(p(22), p(13), w - p(44), p(32)),
            &f.heading,
            TEXT,
            DT_LEFT,
        );
        if matches!(self.view, View::Scan(_)) && c.width(&self.title, &f.heading) + p(155) < w {
            let badge = rect(w - p(108), p(15), p(86), p(27));
            c.round(badge, p(10), WARM, WARM);
            c.text("深度检测", badge, &f.regular, ACCENT, DT_CENTER);
        }
        let mut hint = rect(p(23), p(49), w - p(46), p(42));
        let wide_hint = wide(&self.hint);
        unsafe {
            SelectObject(dc, f.regular.handle());
            SetTextColor(dc, theme::tone(SOFT));
            DrawTextW(
                dc,
                wide_hint.as_ptr(),
                -1,
                &mut hint,
                DT_WORDBREAK | DT_NOPREFIX | DT_EDITCONTROL,
            );
        }
        if self.view.split() {
            self.change_background(&c, &f, r);
            return;
        }
        if self.view == View::Releases {
            self.release_background(&c, &f, r);
            return;
        }
        let h = self.detail_height(r.bottom);
        let y = r.bottom - p(78) - h;
        c.round(rect(p(21), p(95), w - p(42), y - p(114)), p(6), WHITE, LINE);
        c.round(
            rect(p(21), y - p(8), w - p(42), h + p(16)),
            p(12),
            PALE,
            LINE,
        );
        if self.has_checks() && !self.can_bulk() {
            let (checked, total) = self.check_counts();
            c.text(
                &format!("已选 {checked} / {total} 项   ·   请逐项勾选"),
                rect(p(23), r.bottom - p(54), w - p(275), p(35)),
                &f.regular,
                SOFT,
                DT_LEFT,
            );
        }
        if self.primary.is_none() {
            c.text(
                &format!(
                    "共 {} 项  ·  选择一行查看完整信息",
                    self.rows.borrow().len()
                ),
                rect(p(23), r.bottom - p(54), w - p(145), p(35)),
                &f.small,
                MUTED,
                DT_LEFT,
            );
        }
    }
    fn draw(&self, d: &DRAWITEMSTRUCT) {
        let s = self.scale.get();
        let p = |n| s.px(n);
        let f = self.fonts.borrow();
        let c = Canvas::new(d.hDC);
        let r = d.rcItem;
        if d.CtlID == ROWS {
            let rows = self.rows.borrow();
            let Some(row) = rows.get(d.itemID as usize) else {
                return;
            };
            // Native selection identifies the detail pane's current row.
            // Only the independent check state makes a row actionable.
            let current = d.itemState & ODS_SELECTED != 0;
            let checks = self.has_checks();
            let highlight = if checks { row.checked.get() } else { current };
            c.fill(r, if highlight { WARM } else { WHITE });
            if self.view.split() {
                self.draw_change(&c, &f, row, r, d.itemState);
                return;
            }
            if self.view == View::Releases {
                self.draw_release(&c, &f, row, r, d.itemState);
                return;
            }
            let x = if checks { p(43) } else { p(13) };
            let mut end = r.right;
            if checks {
                if current {
                    c.fill(
                        rect(r.left, r.top + p(9), p(3), r.bottom - r.top - p(18)),
                        MUTED,
                    );
                }
                if !row.enabled && matches!(self.view, View::Scan(_)) {
                    c.fill(rect(p(17), r.top + p(28), p(10), p(2)), MUTED);
                } else {
                    c.checkbox(
                        rect(0, r.top, p(43), r.bottom - r.top),
                        s,
                        &f,
                        row.checked.get(),
                        false,
                        row.enabled,
                    );
                }
                if !matches!(self.view, View::Scan(_)) {
                    let area = self.inspect_area(r);
                    end = area.left;
                    c.fill(rect(end, r.top + p(15), 1, r.bottom - r.top - p(30)), LINE);
                    c.text("仅查看", area, &f.regular, SOFT, DT_CENTER);
                }
            }
            let fg = if !row.enabled && checks { MUTED } else { TEXT };
            let mut heading_x = x;
            if let Some(mark) = row.mark {
                let badge = rect(x, r.top + p(6), p(66), p(21));
                let (bg, ink) = match mark {
                    Mark::Check => (WARM, ACCENT),
                    Mark::Direct => (PALE, TEXT),
                    Mark::Verified => (PALE, ACCENT),
                    Mark::Reference => (PALE, SOFT),
                    Mark::Protect | Mark::Kept => (LINE, SOFT),
                };
                c.round(badge, p(6), bg, bg);
                c.text(mark.label(), badge, &f.small, ink, DT_CENTER);
                heading_x += p(76);
            }
            c.text(
                &row.title,
                rect(heading_x, r.top + p(5), end - heading_x - p(12), p(24)),
                &f.bold,
                fg,
                DT_LEFT,
            );
            c.text(
                &if row.mark.is_some() {
                    row.detail.lines().next().unwrap_or_default().into()
                } else {
                    row.detail.replace(['\n', '\r'], "  ")
                },
                rect(x, r.top + p(28), end - x - p(12), p(22)),
                &f.small,
                SOFT,
                DT_LEFT,
            );
            c.fill(rect(x, r.bottom - 1, r.right - x - p(10), 1), LINE);
            if d.itemState & ODS_FOCUS != 0 && d.itemState & ODS_NOFOCUSRECT == 0 {
                c.focus(inset(r, p(4), p(3)));
            }
            return;
        }
        c.fill(r, WHITE);
        let enabled = d.itemState & ODS_DISABLED == 0;
        let down = d.itemState & ODS_SELECTED != 0;
        if d.CtlID == TOGGLE {
            let (selected, total) = self.check_counts();
            let all = selected > 0 && selected == total;
            c.checkbox(
                rect(0, 0, p(28), r.bottom),
                s,
                &f,
                all,
                selected > 0 && selected < total,
                total > 0,
            );
            c.text(
                &if r.right < p(150) {
                    format!("{selected} / {total}")
                } else if all {
                    format!("取消全选   ·   {selected} / {total}")
                } else {
                    format!("全选   ·   已选 {selected} / {total}")
                },
                rect(p(32), 0, r.right - p(32), r.bottom),
                &f.regular,
                SOFT,
                DT_LEFT,
            );
        } else {
            let (label, bg, fg, outline) = match d.CtlID {
                LOCATE if !enabled => (self.link_text(), PALE, FAINT, LINE),
                LOCATE if self.view == View::Recovery => (
                    "查看回执",
                    if down { PALE } else { WHITE },
                    if enabled { SOFT } else { FAINT },
                    LINE,
                ),
                MEASURE => (
                    if enabled {
                        "估算占用"
                    } else {
                        "估算中…"
                    },
                    if down { WARM } else { WHITE },
                    if enabled { SOFT } else { MUTED },
                    LINE,
                ),
                SEARCH => (
                    "反查",
                    if down { WARM } else { PALE },
                    if enabled { ACCENT } else { FAINT },
                    if enabled { ACCENT } else { LINE },
                ),
                ACCEPT if self.view == View::Lookup && !enabled => ("卸载预检", PALE, FAINT, LINE),
                ACCEPT if self.view.split() && self.has_targets() => (
                    self.primary.as_deref().unwrap_or_default(),
                    if down { PALE } else { WHITE },
                    TEXT,
                    rgb(0xd6dae1),
                ),
                ACCEPT | LOCATE => {
                    let bg = if !enabled {
                        rgb(0xfcede6)
                    } else if down {
                        rgb(0xae3204)
                    } else {
                        ACCENT
                    };
                    (
                        if d.CtlID == LOCATE {
                            self.link_text()
                        } else {
                            self.primary.as_deref().unwrap_or_default()
                        },
                        bg,
                        if enabled { WHITE } else { rgb(0xaa6448) },
                        bg,
                    )
                }
                PURGE => (
                    "永久清理",
                    if down { WARM } else { WHITE },
                    if enabled { rgb(0xb33b2c) } else { FAINT },
                    LINE,
                ),
                _ => (
                    if self.has_checks() {
                        "取消"
                    } else {
                        "关闭"
                    },
                    if down { PALE } else { WHITE },
                    TEXT,
                    rgb(0xd6dae1),
                ),
            };
            c.round(r, p(12), bg, outline);
            c.text(label, r, &f.regular, fg, DT_CENTER);
        }
        if d.itemState & ODS_FOCUS != 0 && d.itemState & ODS_NOFOCUSRECT == 0 {
            c.focus(inset(r, p(4), p(4)))
        }
    }
    fn key(&self, m: &MSG) -> bool {
        if m.message != WM_KEYDOWN {
            return false;
        }
        let focus = unsafe { GetFocus() };
        let ctrl = unsafe { GetKeyState(VK_CONTROL as i32) } < 0;
        let key = m.wParam as u16;
        if m.lParam & (1 << 30) != 0
            && (key == VK_RETURN || (key == VK_SPACE && focus == self.get(ROWS)))
        {
            return true;
        }
        if self.view == View::Lookup && self.lookup_key(key, focus, ctrl) {
            return true;
        }
        match key {
            VK_ESCAPE => self.command(CANCEL),
            VK_SPACE if focus == self.get(ROWS) => {
                self.toggle(send(focus, LB_GETCURSEL, 0, 0) as usize);
            }
            VK_A if ctrl && focus == self.get(ROWS) && self.can_bulk() => {
                self.set_all(true);
            }
            VK_A if ctrl && focus == self.get(INFO) => {
                send(focus, EM_SETSEL, 0, -1);
            }
            VK_C if ctrl && focus == self.get(ROWS) && matches!(self.view, View::Receipts(_)) => {
                self.command(ACCEPT);
            }
            VK_TAB => unsafe {
                let next =
                    GetNextDlgTabItem(self.hwnd, focus, (GetKeyState(VK_SHIFT as i32) < 0) as i32);
                if !next.is_null() {
                    SetFocus(next);
                }
            },
            VK_RETURN
                if !focus.is_null()
                    && [TOGGLE, ACCEPT, PURGE, CANCEL, LOCATE, MEASURE]
                        .iter()
                        .any(|i| focus == self.get(*i)) =>
            {
                send(focus, BM_CLICK, 0, 0);
            }
            _ => return false,
        }
        true
    }
    fn run(&self, owner: HWND) -> Option<Choice> {
        let initial = self.get(if self.view == View::Lookup {
            INPUT
        } else {
            ROWS
        });
        modal::run(owner, self.hwnd, initial, &self.result, |m| self.key(m));
        match self.result.get() {
            LOCATE => self.change_target().map(|i| Choice {
                indices: Vec::new(),
                purge: false,
                link: Some(i),
            }),
            ACCEPT | PURGE => Some(Choice {
                indices: self.selected(),
                purge: self.result.get() == PURGE,
                link: None,
            }),
            _ => None,
        }
    }
}

unsafe extern "system" fn list_proc(
    h: HWND,
    msg: u32,
    wp: WPARAM,
    lp: LPARAM,
    _: usize,
    _: usize,
) -> LRESULT {
    unsafe {
        if matches!(msg, WM_LBUTTONDOWN | WM_LBUTTONDBLCLK) {
            let ptr = GetWindowLongPtrW(GetParent(h), GWLP_USERDATA) as *const Dialog;
            if !ptr.is_null() {
                let dialog = &*ptr;
                let point = mouse_point(lp);
                let hit = send(h, LB_ITEMFROMPOINT, 0, lp);
                let index = (hit & 65535) as usize;
                let mut row = RECT::default();
                // LB_ITEMFROMPOINT can indicate the nearest item even when
                // there is empty space between the last item and the border.
                if hit >> 16 != 0
                    || send(h, LB_GETITEMRECT, index, &mut row as *mut _ as isize)
                        == LB_ERR as isize
                    || PtInRect(&row, point) == 0
                {
                    return 0;
                }
                if dialog.has_checks() {
                    // WM_LBUTTONDBLCLK replaces the second WM_LBUTTONDOWN.
                    // Each press switches the row once, never confirms it.
                    let top = send(h, LB_GETTOPINDEX, 0, 0);
                    SetFocus(h);
                    if send(h, LB_SETCURSEL, index, 0) == LB_ERR as isize {
                        return 0;
                    }
                    // LB_SETCURSEL scrolls a partially visible last row into
                    // view. Keep the pointer over the same item for a second
                    // click. Keyboard navigation still scrolls normally.
                    if top >= 0 && send(h, LB_GETTOPINDEX, 0, 0) != top {
                        send(h, LB_SETTOPINDEX, top as usize, 0);
                    }
                    dialog.update_detail();
                    let check_hit = match dialog.view {
                        View::Scan(_) => point.x < dialog.scale.get().px(43),
                        _ => PtInRect(&dialog.inspect_area(row), point) == 0,
                    };
                    if check_hit {
                        dialog.toggle(index);
                    }
                    return 0;
                }
            }
        }
        DefSubclassProc(h, msg, wp, lp)
    }
}

unsafe extern "system" fn proc(h: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    unsafe {
        let ptr = GetWindowLongPtrW(h, GWLP_USERDATA) as *const Dialog;
        if ptr.is_null() {
            return DefWindowProcW(h, msg, wp, lp);
        }
        let d = &*ptr;
        match msg {
            WM_PAINT => {
                let mut ps = PAINTSTRUCT::default();
                let dc = BeginPaint(h, &mut ps);
                d.background(dc);
                EndPaint(h, &ps);
                0
            }
            WM_PRINTCLIENT => {
                d.background(wp as HDC);
                0
            }
            WM_ERASEBKGND => 1,
            WM_CTLCOLOREDIT if d.view == View::Lookup => theme::field(wp as HDC, WHITE),
            WM_CTLCOLORSTATIC | WM_CTLCOLOREDIT => theme::field(wp as HDC, PALE),
            WM_CTLCOLORLISTBOX => theme::field(wp as HDC, WHITE),
            WM_DRAWITEM if lp != 0 => {
                d.draw(&*(lp as *const DRAWITEMSTRUCT));
                1
            }
            WM_MEASUREITEM if lp != 0 => {
                (*(lp as *mut MEASUREITEMSTRUCT)).itemHeight = d.row_height() as u32;
                1
            }
            WM_LBUTTONDOWN if d.view == View::Lookup && d.focus_lookup_input(lp) => 0,
            WM_DROPFILES if d.view == View::Lookup => {
                d.lookup_input(dropped_path(wp));
                0
            }
            LOOKUP_READY if d.lookup.is_some() => {
                d.receive_lookup();
                0
            }
            WM_COMMAND => {
                let id = (wp & 65535) as u32;
                let code = (wp >> 16) as u32;
                if id == INPUT && d.view == View::Lookup {
                    if code == EN_CHANGE {
                        d.input_changed();
                    } else if matches!(code, EN_SETFOCUS | EN_KILLFOCUS) {
                        invalidate(h);
                    }
                } else if id == ROWS && code == LBN_SELCHANGE {
                    d.update_detail()
                } else if code == BN_CLICKED || (id == TOGGLE && code == BN_DBLCLK) {
                    d.command(id)
                }
                0
            }
            WM_GETMINMAXINFO => {
                let s = d.scale.get();
                (*(lp as *mut MINMAXINFO)).ptMinTrackSize = POINT {
                    x: s.px(584),
                    y: s.px(406),
                };
                0
            }
            WM_DPICHANGED => {
                d.rescale(Scale((wp & 65535) as u32));
                place(h, *(lp as *const RECT));
                0
            }
            WM_SIZE if wp as u32 != SIZE_MINIMIZED => {
                d.resize();
                0
            }
            WM_CLOSE | WM_DESTROY => {
                d.command(CANCEL);
                0
            }
            _ => DefWindowProcW(h, msg, wp, lp),
        }
    }
}

impl Ui {
    pub(super) fn analysis_review(&self, hint: &str, rows: Vec<Row>, button: Option<&str>) -> bool {
        self.show_review("智能卸载分析", hint, rows, button, View::Analysis)
            .is_some()
    }

    pub(super) fn tracking_review(
        &self,
        hint: &str,
        rows: Vec<Row>,
        action: &str,
    ) -> Option<ChangeAction> {
        let result = self.show_review("智能安装追踪", hint, rows, Some(action), View::Tracking)?;
        Some(
            result
                .link
                .map(ChangeAction::Locate)
                .unwrap_or(ChangeAction::Record),
        )
    }

    pub(super) fn tracking_details(&self, hint: &str, rows: Vec<Row>) {
        self.show_review("安装变化明细", hint, rows, None, View::Analysis);
    }

    pub(super) fn change_review(
        &self,
        title: &str,
        hint: &str,
        rows: Vec<Row>,
        record_label: Option<&str>,
    ) -> Option<ChangeAction> {
        let choice = self.show_review(title, hint, rows, record_label, View::Changes)?;
        match choice.link {
            Some(i) => Some(ChangeAction::Locate(i)),
            None if record_label.is_some() => Some(ChangeAction::Record),
            _ => None,
        }
    }

    pub(super) fn receipt_review(
        &self,
        hint: &str,
        rows: Vec<Row>,
        first: usize,
        has_history: bool,
    ) -> Option<usize> {
        let copy = has_history.then_some("复制回执");
        self.show_review("卸载回执", hint, rows, copy, View::Receipts(first))?
            .link
    }

    pub(super) fn release_history(
        &self,
        title: &str,
        hint: &str,
        rows: Vec<Row>,
        action: Option<&str>,
    ) -> bool {
        self.show_review(title, hint, rows, action, View::Releases)
            .is_some()
    }

    pub(super) fn inspect_scan(
        &self,
        mode: cleanup::Mode,
        title: &str,
        hint: &str,
        rows: Vec<Row>,
        primary: Option<&str>,
    ) -> Option<Choice> {
        self.show_review(title, hint, rows, primary, View::Scan(mode))
    }

    pub(super) fn review(
        &self,
        title: &str,
        hint: &str,
        rows: Vec<Row>,
        primary: Option<&str>,
        purge: bool,
    ) -> Option<Choice> {
        let view = if purge { View::Recovery } else { View::Review };
        self.show_review(title, hint, rows, primary, view)
    }
    fn show_review(
        &self,
        title: &str,
        hint: &str,
        rows: Vec<Row>,
        primary: Option<&str>,
        view: View,
    ) -> Option<Choice> {
        if rows.is_empty() || self.confirming.replace(true) {
            return None;
        }
        self.actions();
        let result = match Dialog::create(self, title, hint, rows, primary, view) {
            Ok(d) => d.run(self.hwnd),
            Err(e) => {
                native::notice(self.hwnd, "无法显示完整清单", &e, true);
                None
            }
        };
        self.confirming.set(false);
        self.actions();
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::tests::capture_window;

    #[test]
    fn analysis_is_read_only_and_review_still_requires_individual_choices() {
        use cleanup::{Mode, analysis::example};
        let ui = Ui::new().unwrap();
        ui.scale_controls(Scale(96));
        let scan = example();
        let report = scan.analysis.as_deref().unwrap();
        for (dark, tag) in [(false, "analysis"), (true, "analysis-dark")] {
            ui.choose_theme(Some(dark));
            let rows = crate::ui::analysis::rows(report);
            assert!(rows[0].detail.contains("174 MB"));
            assert!(rows[1].detail.contains(r"C:\Program Files\Harbor Mail"));
            assert!(rows[2].detail.contains("归属依据"));
            assert!(rows[2].detail.contains("最后修改时间"));
            assert!(rows[2].detail.contains(r"Harbor Mail\HarborMail.exe"));
            assert!(rows.iter().all(|r| !r.locatable && !r.enabled));
            let d = Dialog::create(
                &ui,
                "智能卸载分析",
                "先看变化，再逐项核对归属。此页只读，关闭将保留全部剩余项目。",
                rows,
                Some("核对残留"),
                View::Analysis,
            )
            .unwrap();
            let capture = |name| capture_window(d.hwnd, IDS.into_iter().map(|id| d.get(id)), name);
            capture(tag);
            send(d.get(ROWS), LB_SETCURSEL, 2, 0);
            d.update_detail();
            if !dark {
                capture("analysis-evidence");
            }
            assert!(!d.has_checks() && !d.can_bulk() && !d.can_purge());
            d.toggle(2);
            for id in [TOGGLE, PURGE, LOCATE] {
                d.command(id);
            }
            assert_eq!(d.result.get(), 0);
            assert!(d.selected().is_empty());
            d.command(ACCEPT);
            assert_eq!(d.result.get(), ACCEPT);
            drop(d);
            let (rows, n) = ui.scan_rows(&scan, Mode::After);
            assert_eq!(n, 3);
            assert!(rows[0].title.contains("有变化"));
            assert!(rows[0].detail.contains("归属依据") && rows[0].detail.contains("当前账户"));
            assert!(
                rows[n..]
                    .iter()
                    .all(|r| !r.enabled && r.detail.contains("核对条件"))
            );
            let d=Dialog::create(&ui,"卸载后残留   ·   可选 3 项   ·   只读 3 项","「深度匹配」已核对程序路径。请查看依据后逐项勾选，隔离可撤销。只读线索和受保护项无法勾选。",rows,Some("隔离所选"),View::Scan(Mode::After)).unwrap();
            if !dark {
                capture_window(
                    d.hwnd,
                    IDS.into_iter().map(|id| d.get(id)),
                    "analysis-review",
                );
            }
            assert!(!d.can_bulk());
            d.command(TOGGLE);
            d.toggle(n);
            assert!(d.selected().is_empty());
            d.toggle(1);
            assert_eq!(d.selected(), [1]);
        }
        assert!(!ui.show_analysis(report, false));
        unsafe {
            DestroyWindow(ui.hwnd);
        }
    }

    #[test]
    fn kept_and_shared_rows_stay_out_of_all_actions() {
        let ui = Ui::new().unwrap();
        ui.choose_theme(Some(false));
        ui.scale_controls(Scale(96));
        let scan = cleanup::sample_scan();
        assert!(ui.caution(&[]).is_empty());
        let shared = &scan.shared[0].1;
        let notice = ui.caution(std::slice::from_ref(shared));
        assert!(notice.contains(&shared.path) && notice.contains("Harbor Calendar"));
        ui.add_kept(scan.items[0].keep_path().into_iter());
        assert!(ui.caution(&[]).contains("厂商卸载器"));
        for mode in [
            cleanup::Mode::Preview,
            cleanup::Mode::After,
            cleanup::Mode::Force,
        ] {
            let (rows, n) = ui.scan_rows(&scan, mode);
            assert_eq!(n, 1);
            assert_eq!(rows.len(), 3);
            assert!(matches!(rows[0].mark, Some(Mark::Kept)));
            assert!(rows[2].detail.contains("Harbor Calendar"));
            let d = Dialog::create(
                &ui,
                "卸载预检   ·   可选 1 项   ·   只读 2 项",
                "勾选要保留的路径。只读线索和受保护项无法隔离。保留清单仅约束卸载狐，厂商卸载器仍可能删除数据。",
                rows, Some("清理时保留"), View::Scan(mode),
            ).unwrap();
            d.toggle(0);
            d.toggle(2);
            assert!(d.selected().is_empty());
            send(d.get(ROWS), LB_SETCURSEL, 2, 0);
            d.update_detail();
            if mode == cleanup::Mode::Preview {
                capture_window(d.hwnd, IDS.into_iter().map(|id| d.get(id)), "preflight");
            }
            d.command(TOGGLE);
            if mode == cleanup::Mode::Preview {
                assert_eq!(d.selected(), [1]);
            } else {
                assert!(d.selected().is_empty());
                d.toggle(1);
                assert_eq!(d.selected(), [1]);
            }
        }
        ui.add_kept(scan.items.iter().filter_map(cleanup::Candidate::keep_path));
        assert_eq!(ui.keep.borrow().paths().len(), 2);
        let (rows, n) = ui.scan_rows(&scan, cleanup::Mode::After);
        assert_eq!(n, 0);
        assert!(rows.iter().all(|r| !r.enabled));
        ui.keep.replace(cleanup::KeepList::default());
        let child = cleanup::test_folder(r"C:\Users\Example\AppData\Roaming\Harbor Mail\Profiles");
        ui.add_kept(std::iter::once(child));
        let (rows, n) = ui.scan_rows(&scan, cleanup::Mode::Force);
        assert_eq!(n, 1);
        assert!(!rows[0].enabled && rows[0].detail.contains(r"Harbor Mail\Profiles"));
        unsafe {
            DestroyWindow(ui.hwnd);
        }
    }

    #[test]
    fn deep_scan_only_verified_matches_offer_actions_and_never_preselect() {
        use cleanup::{
            Mode,
            deep::{Finding, Kind},
        };
        let ui = Ui::new().unwrap();
        ui.scale_controls(Scale(96));
        let mut scan = cleanup::sample_deep_scan();
        scan.deep.findings = vec![
            Finding {
                reference: None,
                source: crate::catalog::fixture("Harbor Mail", "", "", None, true).source,
                app:"Harbor Mail".into(), kind:Kind::Service,
                address:r"HKLM\SYSTEM\CurrentControlSet\Services\HarborSync　·　ImagePath".into(),
                reason:"C:\\Program Files\\Harbor Mail\\Sync.exe\n其他软件也引用这个位置，无法确认独占。".into(),
                additional:vec![],protected:true,
            },
            Finding {
                reference: None,
                source: crate::catalog::fixture("Harbor Mail", "", "", None, true).source,
                app:"Harbor Mail".into(),kind:Kind::Com,
                address:r"HKCU\Software\Classes\CLSID\{2D249ACE-16FA-48F0-97AC-2319EADF0831}\InprocServer32  [64 位]".into(),
                additional:vec![r"HKCU\Software\Classes\CLSID\{6E65241F-A177-4DA1-BA2A-3CA8CF57ADC2}\InprocServer32  [64 位]".into()],
                reason:"C:\\Program Files\\Harbor Mail\\Extension.dll\n目标文件位于软件登记指向的程序目录内。".into(),protected:false,
            },
            Finding {
                reference: None,
                source: crate::catalog::fixture("Harbor Mail", "", "", None, true).source,
                app:"Harbor Mail".into(),kind:Kind::Startup,
                address:r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run  [64 位]　·　Harbor Mail".into(),
                additional:vec![],reason:"C:\\Program Files\\Harbor Mail\\Mail.exe\n目标文件与卸载登记中的图标或程序文件路径一致。".into(),
                protected:false,
            },
        ];
        for mode in [Mode::Preview, Mode::After, Mode::Force] {
            ui.choose_theme(Some(mode == Mode::Force));
            let (rows, n) = ui.scan_rows(&scan, mode);
            assert_eq!(n, 2);
            assert!(matches!(rows[0].mark, Some(Mark::Verified)) && rows[0].enabled);
            assert!(rows[0].detail.contains(r"Harbor Mail\HarborMail.exe"));
            assert!(rows[4].detail.contains("6E65241F"));
            let d = Dialog::create(&ui,"卸载后残留   ·   可选 2 项   ·   只读 4 项",
                "「深度匹配」已核对程序路径。请查看依据后逐项勾选，隔离可撤销。只读线索和受保护项无法勾选。",
                rows, Some("隔离所选"),View::Scan(mode)).unwrap();
            let list = d.get(ROWS);
            for i in 2..6 {
                d.toggle(i);
                send(list, LB_SETCURSEL, i, 0);
                unsafe {
                    SetFocus(list);
                }
                d.key(&MSG {
                    hwnd: list,
                    message: WM_KEYDOWN,
                    wParam: VK_SPACE as usize,
                    ..Default::default()
                });
                assert!(d.selected().is_empty());
            }
            d.command(TOGGLE);
            d.set_all(true);
            if mode == Mode::Preview {
                assert_eq!(d.selected(), [0, 1]);
                continue;
            }
            assert!(d.selected().is_empty());
            send(list, LB_SETTOPINDEX, 0, 0);
            send(list, WM_LBUTTONDOWN, 0, (20 << 16) | 140);
            assert!(d.selected().is_empty());
            send(list, LB_SETCURSEL, 0, 0);
            d.update_detail();
            capture_window(
                d.hwnd,
                IDS.into_iter().map(|id| d.get(id)),
                if mode == Mode::After {
                    "deep"
                } else {
                    "deep-dark"
                },
            );
            let top = send(list, LB_GETTOPINDEX, 0, 0) as usize;
            send(list, WM_LBUTTONDOWN, 0, (20 << 16) | 22);
            assert_eq!(d.selected(), [top]);
            assert!(d.can_accept());
            d.command(PURGE);
            assert_eq!(d.result.get(), 0);
        }
        unsafe {
            DestroyWindow(ui.hwnd);
        }
    }

    #[test]
    fn autostart_selection_and_recovery_never_purge_a_task() {
        let ui = Ui::new().unwrap();
        ui.scale_controls(Scale(96));
        let (scan, task) = cleanup::sample_startup();
        for dark in [false, true] {
            ui.choose_theme(Some(dark));
            let mode = cleanup::Mode::After;
            let (rows, n) = ui.scan_rows(&scan, mode);
            assert_eq!(n, 3);
            assert!(
                rows[..3]
                    .iter()
                    .all(|r| r.enabled && matches!(r.mark, Some(Mark::Verified)))
            );
            let d = Dialog::create(&ui,"卸载后残留   ·   可选 3 项   ·   只读 3 项",
                "「深度匹配」已核对程序路径。请查看依据后逐项勾选，隔离可撤销。只读线索和受保护项无法勾选。",
                rows,Some("隔离所选"),View::Scan(mode)).unwrap();
            d.set_all(true);
            d.toggle(4);
            assert!(d.selected().is_empty());
            send(d.get(ROWS), LB_SETCURSEL, 1, 0);
            d.update_detail();
            capture_window(
                d.hwnd,
                IDS.into_iter().map(|id| d.get(id)),
                if dark { "autostart-dark" } else { "autostart" },
            );
            d.toggle(1);
            assert_eq!(d.selected(), [1]);
        }
        let rows = vec![
            Row::recovery_item(&task, false),
            Row::recovery("测试目录".into(), "example".into(), false),
        ];
        let d = Dialog::create(
            &ui,
            "恢复中心",
            "已停用的计划任务仅可恢复。",
            rows,
            Some("恢复所选"),
            View::Recovery,
        )
        .unwrap();
        d.toggle(0);
        assert!(d.can_accept() && !d.can_purge());
        d.toggle(1);
        d.command(PURGE);
        assert_eq!(d.result.get(), 0);
        d.toggle(0);
        assert!(d.can_purge());
        d.command(PURGE);
        assert_eq!(d.result.get(), PURGE);
        drop(d);
        unsafe {
            DestroyWindow(ui.hwnd);
        }
    }

    #[test]
    fn service_entries_require_individual_review_and_restore_only() {
        let ui = Ui::new().unwrap();
        ui.scale_controls(Scale(96));
        let (scan, records) = cleanup::sample_services();
        let mode = cleanup::Mode::After;
        for dark in [false, true] {
            ui.choose_theme(Some(dark));
            let (rows, n) = ui.scan_rows(&scan, mode);
            assert_eq!(n, 2);
            assert!(
                rows[..2]
                    .iter()
                    .all(|row| row.enabled && matches!(row.mark, Some(Mark::Verified)))
            );
            assert!(
                rows[2..]
                    .iter()
                    .all(|row| !row.enabled && matches!(row.mark, Some(Mark::Protect)))
            );
            let d=Dialog::create(&ui,"卸载后残留   ·   可选 2 项   ·   只读 4 项",
                "「深度匹配」已核对程序路径。请查看依据后逐项勾选，隔离可撤销。只读线索和受保护项无法勾选。",
                rows,Some("隔离所选"),View::Scan(mode)).unwrap();
            d.set_all(true);
            d.toggle(2);
            assert!(d.selected().is_empty());
            send(d.get(ROWS), LB_SETCURSEL, 1, 0);
            d.update_detail();
            capture_window(
                d.hwnd,
                IDS.into_iter().map(|id| d.get(id)),
                if dark { "services-dark" } else { "services" },
            );
            d.toggle(1);
            assert_eq!(d.selected(), [1]);
        }
        let rows = records
            .iter()
            .map(|r| Row::recovery_item(r, false))
            .collect();
        let d = Dialog::create(
            &ui,
            "恢复中心",
            "服务和驱动仅可恢复。",
            rows,
            Some("恢复所选"),
            View::Recovery,
        )
        .unwrap();
        for i in 0..2 {
            d.toggle(i);
            assert!(d.can_accept() && !d.can_purge());
            d.command(PURGE);
            assert_eq!(d.result.get(), 0);
            d.toggle(i);
        }
        drop(d);
        unsafe {
            DestroyWindow(ui.hwnd);
        }
    }

    #[test]
    fn component_selection_and_recovery_require_explicit_choices() {
        let ui = Ui::new().unwrap();
        ui.scale_controls(Scale(96));
        let (scan, records) = cleanup::sample_components();
        let mode = cleanup::Mode::After;
        for dark in [false, true] {
            ui.choose_theme(Some(dark));
            let (rows, n) = ui.scan_rows(&scan, mode);
            assert_eq!(n, 3);
            assert!(
                rows[..3]
                    .iter()
                    .all(|r| r.enabled && matches!(r.mark, Some(Mark::Verified)))
            );
            assert!(
                rows[3..]
                    .iter()
                    .all(|r| !r.enabled && matches!(r.mark, Some(Mark::Protect)))
            );
            let d = Dialog::create(&ui,"卸载后残留   ·   可选 3 项   ·   只读 3 项",
                "「深度匹配」已核对程序路径。请查看依据后逐项勾选，隔离可撤销。只读线索和受保护项无法勾选。",
                rows, Some("隔离所选"), View::Scan(mode)).unwrap();
            assert!(d.selected().is_empty());
            d.set_all(true);
            d.toggle(4);
            assert!(d.selected().is_empty());
            send(d.get(ROWS), LB_SETCURSEL, 2, 0);
            d.update_detail();
            capture_window(
                d.hwnd,
                IDS.into_iter().map(|id| d.get(id)),
                if dark {
                    "components-dark"
                } else {
                    "components"
                },
            );
            d.toggle(2);
            assert_eq!(d.selected(), [2]);
        }
        let rows: Vec<_> = records
            .iter()
            .map(|r| Row::recovery_item(r, false))
            .collect();
        assert!(rows.iter().all(|r| r.detail.contains("加密备份")));
        let d = Dialog::create(
            &ui,
            "恢复中心",
            "永久清理只删除这些登记的加密备份。",
            rows,
            Some("恢复所选"),
            View::Recovery,
        )
        .unwrap();
        assert!(d.selected().is_empty());
        for i in 0..3 {
            d.toggle(i);
            assert!(d.can_accept() && d.can_purge());
            d.toggle(i);
        }
        drop(d);
        unsafe {
            DestroyWindow(ui.hwnd);
        }
    }

    #[test]
    fn private_data_selection_keeps_protected_rows_disabled() {
        let ui = Ui::new().unwrap();
        ui.scale_controls(Scale(96));
        let scan = cleanup::sample_private_data();
        let mode = cleanup::Mode::After;
        for dark in [false, true] {
            ui.choose_theme(Some(dark));
            let (rows, n) = ui.scan_rows(&scan, mode);
            assert_eq!(n, 3);
            assert!(
                rows[..3]
                    .iter()
                    .all(|r| r.enabled && matches!(r.mark, Some(Mark::Verified)))
            );
            assert!(rows[0].detail.contains("缓存") && rows[0].detail.contains("HarborMail.exe"));
            assert!(rows[3..].iter().all(|r| !r.enabled));
            let d=Dialog::create(&ui,"卸载后残留   ·   可选 3 项   ·   只读 3 项",
                "「深度匹配」已核对程序路径。请查看依据后逐项勾选，隔离可撤销。只读线索和受保护项无法勾选。",
                rows,Some("隔离所选"),View::Scan(mode)).unwrap();
            assert!(d.selected().is_empty());
            d.set_all(true);
            for index in 3..6 {
                d.toggle(index);
            }
            assert!(d.selected().is_empty());
            send(d.get(ROWS), LB_SETCURSEL, 0, 0);
            d.update_detail();
            capture_window(
                d.hwnd,
                IDS.into_iter().map(|id| d.get(id)),
                if dark { "verified-dark" } else { "verified" },
            );
            d.toggle(0);
            assert_eq!(d.selected(), [0]);
        }
        unsafe {
            DestroyWindow(ui.hwnd);
        }
    }

    #[test]
    fn program_settings_are_individual_choices_and_show_pair_recovery() {
        let ui = Ui::new().unwrap();
        ui.scale_controls(Scale(96));
        let (scan, records) = cleanup::sample_program_settings();
        let mode = cleanup::Mode::After;
        for dark in [false, true] {
            ui.choose_theme(Some(dark));
            let (rows, n) = ui.scan_rows(&scan, mode);
            assert_eq!(n, 2);
            assert!(rows[0].detail.contains("影响所有用户"));
            assert!(rows[1].detail.contains("仅影响当前账户") && rows[1].detail.contains("发布者"));
            assert!(
                rows[2..]
                    .iter()
                    .all(|r| !r.enabled && matches!(r.mark, Some(Mark::Protect)))
            );
            let d=Dialog::create(&ui,"卸载后残留   ·   可选 2 项   ·   只读 4 项",
                "「深度匹配」已核对程序路径。请查看依据后逐项勾选，隔离可撤销。只读线索和受保护项无法勾选。",
                rows,Some("隔离所选"),View::Scan(mode)).unwrap();
            assert!(d.selected().is_empty());
            d.set_all(true);
            d.toggle(2);
            assert!(d.selected().is_empty());
            send(d.get(ROWS), LB_SETCURSEL, 1, 0);
            d.update_detail();
            capture_window(
                d.hwnd,
                IDS.into_iter().map(|id| d.get(id)),
                if dark { "settings-dark" } else { "settings" },
            );
            d.toggle(1);
            assert_eq!(d.selected(), [1]);
        }
        let row = Row::recovery_item(&records[1], false);
        assert!(row.detail.contains("一起恢复") && row.detail.contains("加密备份"));
        unsafe {
            DestroyWindow(ui.hwnd);
        }
    }

    #[test]
    fn review_boxes_are_explicit_and_keyboard_cannot_confirm_by_accident() {
        let ui = Ui::new().unwrap();
        ui.scale_controls(Scale(96));
        ui.choose_theme(Some(true));
        let rows = vec![
            Row::choice(
                "安装目录   ·   Fox Notes".into(),
                r"C:\Program Files\Fox Notes".into(),
                false,
            ),
            Row::choice(
                "关联目录   ·   Fox Notes".into(),
                r"C:\Users\Example\AppData\Roaming\Fox Notes".into(),
                false,
            ),
            Row::choice(
                "注册表设置   ·   Fox Notes".into(),
                r"HKCU\Software\Fox Tools\Fox Notes  [64 位]".into(),
                false,
            ),
            Row::choice(
                "卸载登记   ·   Fox Notes".into(),
                r"HKLM\SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall\Fox Notes  [64 位]"
                    .into(),
                false,
            ),
        ];
        let d = Dialog::create(
            &ui,
            "强制卸载   ·   可选 4 项   ·   只读 0 项",
            "不运行原卸载器。请先退出软件，勾选专属目录或卸载登记。仅隔离登记不会移除程序文件。",
            rows.into_iter()
                .enumerate()
                .map(|(i, mut r)| {
                    if i == 0 {
                        r.detail.push_str(
                            "\n安装位置与卸载器或图标文件的目录一致。请核对目录内的个人文件。",
                        );
                        r.marked(Mark::Direct)
                    } else {
                        r.marked(Mark::Check)
                    }
                })
                .collect(),
            Some("继续强制卸载"),
            View::Scan(cleanup::Mode::Force),
        )
        .unwrap();
        assert_eq!(unsafe { IsWindowEnabled(d.get(ACCEPT)) }, 0);
        d.command(ACCEPT);
        assert_eq!(d.result.get(), 0);
        assert_eq!(send(d.get(ROWS), LB_GETCOUNT, 0, 0), 4);
        assert_eq!(send(d.get(ROWS), LB_GETITEMHEIGHT, 0, 0), 57);
        capture_window(d.hwnd, IDS.into_iter().map(|id| d.get(id)), "review");
        send(d.get(ROWS), WM_LBUTTONDOWN, 0, (20 << 16) | 22);
        assert_eq!(d.selected(), [0]);
        d.command(PURGE);
        assert_eq!(d.result.get(), 0);
        d.command(TOGGLE);
        assert_eq!(d.selected(), [0]);
        d.toggle(0);
        assert!(d.selected().is_empty());
        assert!(d.run(ui.hwnd).is_none());
        drop(d);
        ui.choose_theme(Some(false));
        let rows = vec![
            Row::choice(
                "文件夹   ·   Fox Notes   ·   2026-03-18 14:32:10".into(),
                r"C:\Program Files\Fox Notes".into(),
                false,
            ),
            Row::choice(
                "注册表   ·   Fox Notes   ·   2026-03-18 14:32:10".into(),
                r"HKCU\Software\Fox Tools\Fox Notes  [64 位]".into(),
                false,
            ),
            Row::choice(
                "卸载登记   ·   Fox Notes   ·   2026-03-18 14:32:10".into(),
                r"HKLM\SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall\Fox Notes  [64 位]"
                    .into(),
                false,
            ),
        ];
        let d = Dialog::create(
            &ui,
            "恢复中心",
            "隔离项仍占用原磁盘空间。恢复不会覆盖同名文件。永久清理后无法撤销。",
            rows,
            Some("恢复所选"),
            View::Recovery,
        )
        .unwrap();
        d.command(PURGE);
        assert_eq!(d.result.get(), 0);
        d.toggle(0);
        assert_eq!(d.selected(), [0]);
        capture_window(d.hwnd, IDS.into_iter().map(|id| d.get(id)), "recovery");
        d.command(PURGE);
        assert_eq!(d.result.get(), PURGE);
        drop(d);
        let rows = vec![
            Row::choice("已确认".into(), "fixture".into(), true),
            Row::info("只读".into(), "例外".into()),
        ];
        let d = Dialog::create(
            &ui,
            "确认批量卸载",
            "测试",
            rows,
            Some("开始卸载"),
            View::Review,
        )
        .unwrap();
        d.toggle(1);
        assert_eq!(d.selected(), [0]);
        d.command(TOGGLE);
        assert!(d.selected().is_empty());
        d.command(TOGGLE);
        assert_eq!(d.selected(), [0]);
        drop(d);
        unsafe {
            DestroyWindow(ui.hwnd);
        }
    }
}
