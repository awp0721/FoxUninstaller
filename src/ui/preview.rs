//! Selection preview and session exclusions. No scan or worker at startup.
mod closing;
mod summary;
#[cfg(test)]
mod tests;

use super::*;
use std::{collections::HashMap, thread};

pub(super) const TIMER: usize = 8;
const DELAY_MS: u32 = 180;

struct Request {
    id: u64,
    index: usize,
    entries: Arc<Vec<Entry>>,
}

#[derive(Default, Clone, Copy)]
enum SizeState {
    #[default]
    Pending,
    Unavailable,
    Measured(cleanup::Estimate),
}

#[derive(Default)]
pub(super) struct Sidebar {
    collapsed: Cell<bool>,
    summary: RefCell<Option<summary::Summary>>,
    pub(super) awaiting_refresh: Cell<bool>,
    pub(super) list: Cell<HWND>,
    pub(super) text: Cell<HWND>,
    index: Cell<Option<usize>>,
    closing: RefCell<Option<closing::ClosingFrame>>,
    version: Arc<AtomicU64>,
    scheduled: Cell<bool>,
    worker: RefCell<Option<Sender<Request>>>,
    entries: RefCell<Option<Arc<Vec<Entry>>>>,
    paths: RefCell<Option<Arc<cleanup::Preview>>>,
    last_path: RefCell<Option<(usize, String)>>,
    size: Cell<SizeState>,
    error: Cell<Option<&'static str>>,
    cache: RefCell<HashMap<usize, (Arc<cleanup::Preview>, SizeState)>>,
}

impl Sidebar {
    pub(super) fn clear_closing_frame(&self) {
        self.closing.take();
    }

    pub(super) fn visible(&self) -> bool {
        !self.collapsed.get()
    }

    pub(super) fn has_preview(&self) -> bool {
        self.visible() && self.index.get().is_some()
    }

    pub(super) fn cancel(&self, hwnd: HWND) {
        self.version.fetch_add(1, Ordering::Relaxed);
        if self.scheduled.replace(false) {
            unsafe { KillTimer(hwnd, TIMER) };
        }
    }

    pub(super) fn clear_cache(&self) {
        self.cache.borrow_mut().clear();
        self.entries.take();
        self.last_path.take();
    }

    pub(super) fn set_fonts(&self, fonts: &Fonts) {
        if !self.list.get().is_null() {
            send(
                self.list.get(),
                WM_SETFONT,
                fonts.regular.handle() as usize,
                0,
            );
            send(
                self.text.get(),
                WM_SETFONT,
                fonts.regular.handle() as usize,
                0,
            );
        }
    }

    pub(super) fn theme(&self) {
        self.clear_closing_frame();
        for hwnd in [self.list.get(), self.text.get()] {
            if !hwnd.is_null() {
                theme::controls(hwnd);
                invalidate(hwnd);
            }
        }
    }

    // A single worker bounds outstanding I/O even if a filesystem call is slow.
    fn submit(&self, ui: &Ui, request: Request) -> bool {
        let mut worker = self.worker.borrow_mut();
        if worker.is_none() {
            let (sender, rx) = mpsc::channel::<Request>();
            let version = self.version.clone();
            let tx = ui.tx.clone();
            let hwnd = ui.hwnd as isize;
            let result = thread::Builder::new()
                .name("path-preview".into())
                .spawn(move || {
                    for Request { id, index, entries } in rx {
                        let cancelled = || version.load(Ordering::Relaxed) != id;
                        let Some(paths) = cleanup::preview(&entries[index], &entries, &cancelled)
                        else {
                            continue;
                        };
                        let paths = Arc::new(paths);
                        if cancelled()
                            || !actions::notify(&tx, hwnd, Event::Paths(id, paths.clone()))
                        {
                            continue;
                        }
                        if paths.install_index.is_some() {
                            let size = cleanup::estimate_size(&paths, &cancelled);
                            if !cancelled() {
                                actions::notify(&tx, hwnd, Event::Estimate(id, size));
                            }
                        }
                    }
                });
            if result.is_err() {
                return false;
            }
            *worker = Some(sender);
        }
        worker.as_ref().is_some_and(|w| w.send(request).is_ok())
    }
}

impl Ui {
    // Only a view command can move the split. Capture the outgoing pixels
    // before changing visibility or clearing native path controls.
    pub(super) fn set_preview_visible(&self, open: bool) {
        let side = &self.sidebar;
        if side.visible() == open {
            return;
        }
        let closing = if !open && self.motion.enabled() {
            closing::ClosingFrame::capture(self, self.layout.get().panel)
        } else {
            None
        };
        side.closing.replace(closing);
        side.collapsed.set(!open);
        self.animate_preview_toggle(open);
        self.actions();
    }

    pub(super) fn sync_preview(&self, available: bool, selected: &[usize]) {
        let side = &self.sidebar;
        let next = if available && side.visible() {
            selected
                .first()
                .and_then(|&row| self.model.borrow().visible.get(row).copied())
        } else {
            None
        };
        let summary =
            (side.visible() && next.is_none()).then(|| summary::Summary::new(self, selected));
        let old = side.index.get();
        if old == next && *side.summary.borrow() == summary {
            return;
        }
        side.summary.replace(summary);
        if side.visible() {
            self.reveal_paths();
            self.invalidate_panel();
        }
        if old == next {
            return;
        }
        side.index.set(next);
        side.cancel(self.hwnd);
        // Modal dialogs temporarily suspend path lookups. Remember the
        // address, since a fresh preview can return rows in a different order.
        if let Some(paths) = side.paths.take()
            && let Some(index) = old
            && !side.list.get().is_null()
        {
            let row = send(side.list.get(), LB_GETCURSEL, 0, 0) as usize;
            side.last_path
                .replace(paths.paths.get(row).map(|p| (index, p.path.clone())));
        }
        if old.is_some() {
            let focus = unsafe { GetFocus() };
            if !focus.is_null()
                && [
                    side.list.get(),
                    side.text.get(),
                    self.button(KEEP_PATH),
                    self.button(LOOKUP_PATH),
                ]
                .contains(&focus)
            {
                self.focus_content();
            }
        }
        side.error.set(None);
        side.size.set(SizeState::Pending);
        if !side.list.get().is_null() {
            show(side.list.get(), false);
            show(side.text.get(), false);
            show(self.button(KEEP_PATH), false);
            show(self.button(LOOKUP_PATH), false);
            send(side.list.get(), LB_RESETCONTENT, 0, 0);
        }
        let Some(index) = next else { return };
        let cached = side.cache.borrow().get(&index).cloned();
        if let Some((paths, size)) = cached {
            side.size.set(size);
            self.show_paths(paths);
            return;
        }
        // Delay until arrow-key navigation or a burst of selection changes settles.
        side.scheduled.set(true);
        if unsafe { SetTimer(self.hwnd, TIMER, DELAY_MS, None) } == 0 {
            self.start_preview();
        }
    }

    pub(super) fn start_preview(&self) {
        let side = &self.sidebar;
        if !side.scheduled.replace(false) {
            return;
        }
        unsafe { KillTimer(self.hwnd, TIMER) };
        let Some(index) = side.index.get() else {
            return;
        };
        let entries = self.catalog_snapshot();
        let id = side.version.load(Ordering::Relaxed);
        if !side.submit(self, Request { id, index, entries }) {
            side.error.set(Some("无法启动预览，请按 F5 重试"));
            side.size.set(SizeState::Unavailable);
        }
        self.reveal_paths();
        self.invalidate_panel();
    }

    // Stable across sorting and filtering. Shared by the sidebar, review
    // and the last uninstall queue, allocated only on first use.
    pub(super) fn catalog_snapshot(&self) -> Arc<Vec<Entry>> {
        self.sidebar
            .entries
            .borrow_mut()
            .get_or_insert_with(|| {
                Arc::new(
                    self.model
                        .borrow()
                        .items
                        .iter()
                        .map(|item| item.data.clone())
                        .collect(),
                )
            })
            .clone()
    }

    pub(super) fn receive_paths(&self, id: u64, paths: Arc<cleanup::Preview>) {
        let side = &self.sidebar;
        let Some(index) = side.index.get() else {
            return;
        };
        if id != side.version.load(Ordering::Relaxed) {
            return;
        }
        if paths.install_index.is_none() {
            side.size.set(SizeState::Unavailable);
            if !paths.stale {
                side.cache
                    .borrow_mut()
                    .insert(index, (paths.clone(), side.size.get()));
            }
        }
        self.show_paths(paths);
    }

    pub(super) fn receive_estimate(&self, id: u64, size: Option<cleanup::Estimate>) {
        let side = &self.sidebar;
        let Some(index) = side.index.get() else {
            return;
        };
        if id != side.version.load(Ordering::Relaxed) {
            return;
        }
        let Some(paths) = side.paths.borrow().clone() else {
            return;
        };
        if paths.install_index.is_none() {
            return;
        }
        side.size
            .set(size.map_or(SizeState::Unavailable, SizeState::Measured));
        side.cache
            .borrow_mut()
            .insert(index, (paths, side.size.get()));
        let missing = self.model.borrow().items[index].data.kib.is_none();
        if let Some(size) = size
            && size.complete
            && missing
        {
            self.model.borrow_mut().items[index].set_estimate(size.bytes);
            if self.model.borrow().sort == catalog::Column::Size {
                self.resort_after_estimate();
            } else {
                // A late result must not scroll back to the selected row.
                self.model.borrow_mut().recount_sizes();
                invalidate(self.list);
                unsafe { InvalidateRect(self.hwnd, &self.layout.get().status, 0) };
            }
        }
        self.invalidate_panel();
    }

    pub(super) fn invalidate_panel(&self) {
        let panel = self.layout.get().panel;
        unsafe { InvalidateRect(self.hwnd, &panel, 0) };
    }

    // Native controls are created only for the first non-empty result.
    fn ensure_path_controls(&self) -> bool {
        let side = &self.sidebar;
        if !side.list.get().is_null() {
            return true;
        }
        let create = |class, id, style| unsafe {
            CreateWindowExW(
                0,
                class,
                w!(""),
                WS_CHILD | WS_TABSTOP | WS_VSCROLL | style,
                0,
                0,
                1,
                1,
                self.hwnd,
                id as usize as HMENU,
                module(),
                null(),
            )
        };
        let list = create(
            WC_LISTBOXW,
            PATH_LIST,
            (LBS_NOINTEGRALHEIGHT | LBS_HASSTRINGS | LBS_NOTIFY | LBS_OWNERDRAWFIXED) as u32,
        );
        let text = create(
            WC_EDITW,
            PATH_TEXT,
            (ES_READONLY | ES_MULTILINE | ES_AUTOVSCROLL) as u32,
        );
        if list.is_null() || text.is_null() {
            for h in [list, text] {
                if !h.is_null() {
                    unsafe { DestroyWindow(h) };
                }
            }
            return false;
        }
        side.list.set(list);
        side.text.set(text);
        side.set_fonts(&self.fonts.borrow());
        side.theme();
        true
    }

    fn show_paths(&self, paths: Arc<cleanup::Preview>) {
        let side = &self.sidebar;
        self.reveal_paths();
        side.paths.replace(Some(paths.clone()));
        if !paths.paths.is_empty() {
            if self.ensure_path_controls() {
                let list = side.list.get();
                send(list, LB_RESETCONTENT, 0, 0);
                for row in &paths.paths {
                    let line = wide(&format!("{}  {}  {}", row.label, row.path, row.reason));
                    if send(list, LB_ADDSTRING, 0, line.as_ptr() as isize) < 0 {
                        side.error.set(Some("无法显示完整路径清单"));
                        break;
                    }
                }
                let selected = side
                    .last_path
                    .take()
                    .filter(|(index, _)| side.index.get() == Some(*index))
                    .and_then(|(_, path)| paths.paths.iter().position(|p| p.path == path))
                    .or(paths.install_index)
                    .unwrap_or(0);
                send(list, LB_SETCURSEL, selected, 0);
                self.path_selected();
            } else {
                side.error.set(Some("无法创建路径列表"));
            }
        }
        self.layout_paths();
        self.invalidate_panel();
    }

    pub(super) fn path_selected(&self) {
        let side = &self.sidebar;
        let row = send(side.list.get(), LB_GETCURSEL, 0, 0) as usize;
        let paths = side.paths.borrow();
        if let Some(p) = paths.as_ref().and_then(|p| p.paths.get(row)) {
            let mut text = p.path.clone();
            match &p.policy {
                cleanup::PathPolicy::Shared => text.push_str(&format!("\r\n{}", p.reason)),
                cleanup::PathPolicy::CanKeep(path) => {
                    let keep = self.keep.borrow();
                    if keep.exact(path).is_none()
                        && let Some(reason) = keep.protecting(path)
                    {
                        text.push_str(&format!("\r\n与保留路径重叠　{}", reason.address()));
                    }
                }
                _ => {}
            }
            unsafe { SetWindowTextW(side.text.get(), wide(&text).as_ptr()) };
            send(side.text.get(), EM_SETSEL, 0, 0);
        }
        self.update_keep_button();
        show(self.button(LOOKUP_PATH), self.selected_folder().is_some());
        self.invalidate_panel();
    }

    pub(super) fn selected_folder(&self) -> Option<String> {
        let side = &self.sidebar;
        if !side.has_preview() || side.list.get().is_null() || side.error.get().is_some() {
            return None;
        }
        let row = send(side.list.get(), LB_GETCURSEL, 0, 0) as usize;
        let paths = side.paths.borrow();
        let path = &paths.as_ref()?.paths.get(row)?.path;
        command::local_path(path).map(|_| path.clone())
    }

    pub(super) fn selected_policy(&self) -> Option<cleanup::PathPolicy> {
        let side = &self.sidebar;
        if !side.has_preview() || side.list.get().is_null() || side.error.get().is_some() {
            return None;
        }
        let row = send(side.list.get(), LB_GETCURSEL, 0, 0) as usize;
        Some(side.paths.borrow().as_ref()?.paths.get(row)?.policy.clone())
    }
}

struct PanelLayout {
    top: i32,
    list: RECT,
    text: RECT,
    keep: RECT,
    lookup: RECT,
    dense: bool,
    row: i32,
}

impl PanelLayout {
    fn new(l: Layout, s: Scale) -> Self {
        let px = |v| s.px(v);
        let panel = l.panel;
        let top = l.list.top;
        let dense = panel.bottom - top < px(305);
        let start = top + px(if dense { 54 } else { 104 });
        let end = panel.bottom - px(if dense { 63 } else { 92 });
        let width = panel.right - panel.left;
        let list = rect(
            panel.left + 1,
            start,
            (width - 1).max(1),
            (end - start).max(1),
        );
        let text = rect(
            panel.left + px(15),
            end + px(if dense { 33 } else { 39 }),
            (width - px(24)).max(1),
            px(if dense { 24 } else { 46 }),
        );
        let keep = rect(
            panel.right - px(108),
            end + px(if dense { 4 } else { 6 }),
            px(96),
            px(25),
        );
        let lookup = rect(keep.left - px(80), keep.top, px(73), px(25));
        Self {
            top,
            list,
            text,
            keep,
            lookup,
            dense,
            row: px(if dense { 61 } else { 76 }),
        }
    }
}

impl Ui {
    // Keep the preview's internal layout at its final width. Windows clips
    // the part beyond the right edge instead of rewrapping text every frame.
    fn preview_layout(&self) -> Layout {
        let mut l = self.layout.get();
        l.panel.right = l.panel.left + Layout::panel_width(self.scale.get(), l.panel.right);
        l
    }

    fn position_paths(&self) -> PanelLayout {
        let area = PanelLayout::new(self.preview_layout(), self.scale.get());
        place(self.sidebar.list.get(), area.list);
        place(self.sidebar.text.get(), area.text);
        place(self.button(KEEP_PATH), area.keep);
        place(self.button(LOOKUP_PATH), area.lookup);
        area
    }

    pub(super) fn move_paths(&self) {
        if shown(self.sidebar.list.get()) {
            self.position_paths();
        }
    }

    pub(super) fn layout_paths(&self) {
        let side = &self.sidebar;
        if side.list.get().is_null() {
            return;
        }
        let visible = side.has_preview()
            && side.error.get().is_none()
            && side
                .paths
                .borrow()
                .as_ref()
                .is_some_and(|p| !p.paths.is_empty());
        if visible {
            let area = self.position_paths();
            send(side.list.get(), LB_SETITEMHEIGHT, 0, area.row as isize);
            let list = side.list.get();
            let active = send(list, LB_GETCURSEL, 0, 0);
            let top = send(list, LB_GETTOPINDEX, 0, 0);
            let rows = ((area.list.bottom - area.list.top) / area.row).max(1) as isize;
            if active >= top + rows {
                send(list, LB_SETTOPINDEX, (active + 1 - rows) as usize, 0);
            }
        }
        show(side.list.get(), visible);
        show(side.text.get(), visible);
        show(self.button(KEEP_PATH), visible);
        show(
            self.button(LOOKUP_PATH),
            visible && self.selected_folder().is_some(),
        );
    }

    pub(super) fn draw_preview(&self, c: &Canvas, f: &Fonts) {
        let side = &self.sidebar;
        if !side.visible() {
            if let Some(frame) = side.closing.borrow().as_ref() {
                frame.draw(c, self.layout.get().panel);
            }
            return;
        }
        let Some(index) = side.index.get() else {
            if let Some(summary) = side.summary.borrow().as_ref() {
                summary.draw(self, c, f);
            }
            return;
        };
        let model = self.model.borrow();
        let Some(item) = model.items.get(index) else {
            return;
        };
        let s = self.scale.get();
        let px = |v| s.px(v);
        let l = self.preview_layout();
        let panel = l.panel;
        let area = PanelLayout::new(l, s);
        let width = panel.right - panel.left;
        let x = panel.left + px(16);
        let w = width - px(32);
        let paths = side.paths.borrow();
        let panel_alpha = self.motion.panel();
        let header_ink = |color| Ink::blend(PALE, color, panel_alpha);
        let body_alpha = if side.scheduled.get() {
            self.motion.paths()
        } else {
            panel_alpha
        };
        let body_ink = |color| Ink::blend(WHITE, color, body_alpha);
        let count = paths.as_ref().map_or(0, |p| p.paths.len());
        let header = if count > 0 {
            format!("关联路径  ·  {count}")
        } else {
            "关联路径".into()
        };
        c.text(
            &header,
            rect(x, panel.top, w - px(90), area.top - panel.top),
            &f.bold,
            header_ink(TEXT),
            DT_LEFT,
        );
        let shared = paths.as_ref().is_some_and(|p| {
            p.paths
                .iter()
                .any(|row| matches!(row.policy, cleanup::PathPolicy::Shared))
        });
        let hint = match (shared, paths.as_ref().map_or(0, |p| p.skipped)) {
            (true, _) => "有路径重叠".into(),
            (false, 0) => String::new(),
            (false, n) => format!("跳过 {n} 项"),
        };
        c.text(
            &hint,
            rect(
                panel.right - px(137),
                panel.top,
                px(88),
                area.top - panel.top,
            ),
            &f.small,
            header_ink(if shared { ACCENT } else { MUTED }),
            DT_RIGHT,
        );
        let mut y = area.top;
        if !area.dense {
            c.text(
                &item.data.name,
                rect(x, y + px(6), w, px(36)),
                &f.bold,
                body_ink(TEXT),
                DT_LEFT,
            );
            y += px(40);
        }
        let half = width / 2;
        let right = x + half;
        let cell = half - px(23);
        let (size_label, amount, color) = match side.size.get() {
            SizeState::Pending => ("目录估算", "计算中…".into(), MUTED),
            SizeState::Unavailable => ("目录估算", "无法估算".into(), MUTED),
            SizeState::Measured(value) if !value.complete => {
                ("目录估算 · 不完整", catalog::byte_size(value.bytes), ACCENT)
            }
            SizeState::Measured(value) => ("目录估算", catalog::byte_size(value.bytes), TEXT),
        };
        let tick = if area.dense { px(3) } else { px(6) };
        for (left, label, value, ink) in [
            (x, "厂商登记", catalog::size(item.data.kib), TEXT),
            (right, size_label, amount, color),
        ] {
            c.text(
                label,
                rect(left, y + tick, cell, px(20)),
                &f.small,
                body_ink(MUTED),
                DT_LEFT,
            );
            c.text(
                &value,
                rect(left, y + tick + px(19), cell, px(25)),
                &f.bold,
                body_ink(ink),
                DT_LEFT,
            );
        }
        c.fill(
            rect(panel.left + half, y + tick + px(4), 1, px(35)),
            body_ink(LINE),
        );
        c.fill(
            rect(panel.left, area.list.top - 1, width, 1),
            body_ink(LINE),
        );
        if count == 0 || side.error.get().is_some() {
            let (title, sub) = if let Some(reason) = side.error.get() {
                (reason, "")
            } else if let Some(data) = paths.as_ref() {
                if data.stale {
                    ("软件登记已变化或无法读取", "按 F5 刷新软件列表")
                } else {
                    ("未找到可确认的关联路径", "已排除共享目录和不确定的匹配")
                }
            } else if side.scheduled.get() {
                // During keyboard navigation no lookup has started yet.
                ("", "")
            } else {
                ("正在检查关联路径…", "")
            };
            let mid = (area.list.top + panel.bottom) / 2;
            let result_ink = |color| Ink::blend(WHITE, color, self.motion.paths());
            c.text(
                title,
                rect(x, mid - px(25), w, px(25)),
                &f.regular,
                result_ink(SOFT),
                DT_CENTER,
            );
            c.text(
                sub,
                rect(x, mid, w, px(22)),
                &f.small,
                result_ink(MUTED),
                DT_CENTER,
            );
        } else {
            c.fill(
                rect(
                    panel.left,
                    area.list.bottom,
                    width,
                    panel.bottom - area.list.bottom,
                ),
                PALE,
            );
            c.fill(rect(panel.left, area.list.bottom, width, 1), LINE);
            let end = if self.selected_folder().is_some() {
                area.lookup.left
            } else {
                area.keep.left
            };
            c.text(
                if end - x < px(125) {
                    "完整路径"
                } else {
                    "完整路径  ·  可复制"
                },
                rect(x, area.keep.top, end - x - px(4), px(25)),
                &f.small,
                Ink::blend(PALE, SOFT, self.motion.paths()),
                DT_LEFT,
            );
        }
        c.fill(
            rect(panel.left, panel.top, 1, panel.bottom - panel.top),
            body_ink(LINE),
        );
    }

    pub(super) fn draw_path(&self, draw: &DRAWITEMSTRUCT) {
        let paths = self.sidebar.paths.borrow();
        let Some(data) = paths.as_ref() else { return };
        let idx = draw.itemID as usize;
        let Some(path) = data.paths.get(idx) else {
            return;
        };
        let c = Canvas::new(draw.hDC);
        let s = self.scale.get();
        let px = |n| s.px(n);
        let f = self.fonts.borrow();
        let r = draw.rcItem;
        let chosen = draw.itemState & ODS_SELECTED != 0;
        let dense = r.bottom - r.top < px(70);
        let y = r.top + px(if dense { 1 } else { 7 });
        let x = r.left + px(15);
        let w = r.right - x - px(14);
        let fade = |color| Ink::blend(WHITE, color, self.motion.paths());
        let bg = fade(if chosen { WARM } else { WHITE });
        c.fill(r, bg);
        let ink = fade(if chosen { ACCENT } else { SOFT });
        if path.label == "软件设置" {
            c.text(
                "\u{e713}",
                rect(x, y, px(17), px(21)),
                &f.mini,
                ink,
                DT_LEFT,
            );
        } else {
            c.folder(x, y + px(4), s, ink, bg);
        }
        c.text(
            path.label,
            rect(x + px(22), y, w - px(22), px(21)),
            &f.regular,
            ink,
            DT_LEFT,
        );
        let marker = match &path.policy {
            cleanup::PathPolicy::Shared => Some("自动跳过"),
            cleanup::PathPolicy::CanKeep(p) if self.keep.borrow().protects(p) => Some("本次保留"),
            _ if data.install_index == Some(idx) => Some("估算来源"),
            _ => None,
        };
        if let Some(marker) = marker {
            c.text(
                marker,
                rect(x + px(90), y, w - px(90), px(21)),
                &f.small,
                fade(if marker == "估算来源" {
                    MUTED
                } else {
                    ACCENT
                }),
                DT_RIGHT,
            );
        }
        c.text(
            &path.path,
            rect(x, y + px(20), w, px(21)),
            &f.regular,
            fade(TEXT),
            DT_LEFT,
        );
        c.text(
            &path.reason,
            rect(x, y + px(41), w, px(18)),
            &f.small,
            fade(MUTED),
            DT_LEFT,
        );
        c.fill(rect(x, r.bottom - 1, w, 1), fade(LINE));
        if draw.itemState & ODS_FOCUS != 0 && draw.itemState & ODS_NOFOCUSRECT == 0 {
            c.focus(inset(r, px(3), px(2)));
        }
    }
}
