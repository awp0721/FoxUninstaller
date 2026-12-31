//! A read-only space report for checked or currently visible desktop apps.
mod draw;
mod jobs;
mod model;
mod panel;
mod rows;
#[cfg(test)]
mod tests;

use super::*;
use crate::{
    catalog::byte_size,
    cleanup::{
        Estimate,
        space::{self, Baseline, Folder, History, Kind, Period, Usage},
    },
    local,
};
use comparison::field;
use jobs::{Phase, Worker};
use model::{Filter, Model, delta_text, folder_size, kind_label};
use panel::{Detail, Item as DetailItem, Tab};

const CLASS_NAME: *const u16 = w!("FoxUninstaller.Space.1");
const DRIVE: u32 = 401;
const SIZE: u32 = 402;
const GROWTH: u32 = 403;
const CROSS: u32 = 404;
const AGAIN: u32 = 405;
const APPS: u32 = 406;
const FOLDERS: u32 = 407;
const INFO: u32 = 408;
const RECORD: u32 = 409;
const FORGET: u32 = 410;
const FIND: u32 = 411;
const LOCATE: u32 = 412;
const CHECK: u32 = 413;
const CLOSE: u32 = 414;
const PERIOD: u32 = 415;
const ROOTS: u32 = 416;
const CHILDREN: u32 = 417;
const TREND: u32 = 418;
const LEADERS: u32 = 419;
const IDS: [u32; 19] = [
    DRIVE, CROSS, AGAIN, SIZE, GROWTH, LEADERS, APPS, ROOTS, CHILDREN, TREND, FOLDERS, INFO, FIND,
    RECORD, PERIOD, FORGET, LOCATE, CHECK, CLOSE,
];

pub(super) struct Cache {
    indices: Vec<usize>,
    rows: Vec<Usage>,
    time: String,
    filter: Filter,
    tab: Tab,
    period: Period,
}

struct Window {
    hwnd: HWND,
    scale: Cell<Scale>,
    fonts: RefCell<Fonts>,
    all: Arc<Vec<Entry>>,
    indices: Vec<usize>,
    selected_only: bool,
    phase: Cell<Phase>,
    model: RefCell<Model>,
    worker: RefCell<Option<Worker>>,
    manual: Cell<bool>,
    detail_text: RefCell<String>,
    result: Cell<u32>,
    guarded: Cell<bool>,
    hot: Cell<u32>,
}

impl Drop for Window {
    fn drop(&mut self) {
        self.worker.take();
        unsafe {
            if IsWindow(self.hwnd) != 0 {
                SetWindowLongPtrW(self.hwnd, GWLP_USERDATA, 0);
                DestroyWindow(self.hwnd);
            }
        }
    }
}

impl Ui {
    fn ledger_scope(&self) -> (Vec<usize>, bool) {
        let model = self.model.borrow();
        let checked = self.indices();
        let selected_only = !checked.is_empty();
        let mut indices = if selected_only {
            checked
                .into_iter()
                .filter_map(|i| model.visible.get(i).copied())
                .collect()
        } else {
            model.visible.clone()
        };
        indices.retain(|&i| !model.items[i].data.component);
        indices.sort_unstable();
        (indices, selected_only)
    }

    pub(super) fn open_ledger(&self) {
        if !self.idle() {
            return;
        }
        self.confirming.set(true);
        self.actions();
        let action = match Window::create(self) {
            Ok(window) => window.run(self),
            Err(error) => {
                native::notice(self.hwnd, "无法打开空间账本", &error, true);
                None
            }
        };
        self.confirming.set(false);
        self.actions();
        match action {
            Some(Action::Lookup(path)) => self.open_lookup(Some(Ok(path))),
            Some(Action::Locate(source, preflight)) => {
                self.locate_app(&source);
                if preflight
                    && self
                        .entry()
                        .is_some_and(|e| !e.component && e.source == source)
                {
                    self.handle_command(SCAN);
                }
            }
            None => {}
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
enum Action {
    Lookup(String),
    Locate(Source, bool),
}

impl Window {
    fn create(ui: &Ui) -> Result<Box<Self>, String> {
        let (indices, selected_only) = ui.ledger_scope();
        let all = ui.catalog_snapshot();
        let s = ui.scale.get();
        let hwnd = modal::create(ui, "空间账本", CLASS_NAME, Some(proc), (980, 678))?;
        let window = Box::new(Self {
            hwnd,
            scale: Cell::new(s),
            fonts: RefCell::new(Fonts::new(s)),
            all,
            indices,
            selected_only,
            phase: Cell::default(),
            model: RefCell::default(),
            worker: RefCell::default(),
            manual: Cell::default(),
            detail_text: RefCell::default(),
            result: Cell::default(),
            guarded: Cell::default(),
            hot: Cell::default(),
        });
        unsafe { SetWindowLongPtrW(hwnd, GWLP_USERDATA, (&*window as *const Self) as isize) };
        for id in IDS {
            let (class, flags) = match id {
                APPS | FOLDERS => (
                    WC_LISTBOXW,
                    WS_VSCROLL
                        | (LBS_NOINTEGRALHEIGHT | LBS_HASSTRINGS | LBS_NOTIFY | LBS_OWNERDRAWFIXED)
                            as u32,
                ),
                INFO => (
                    WC_EDITW,
                    WS_VSCROLL | (ES_READONLY | ES_MULTILINE | ES_AUTOVSCROLL) as u32,
                ),
                _ => (WC_BUTTONW, BS_OWNERDRAW as u32),
            };
            let child = unsafe {
                CreateWindowExW(
                    0,
                    class,
                    wide(&window.label(id)).as_ptr(),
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
            if child.is_null() {
                return Err(std::io::Error::last_os_error().to_string());
            }
            if !matches!(id, APPS | FOLDERS | INFO) {
                unsafe { SetWindowSubclass(child, Some(hover), id as usize, 0) };
            }
        }
        window.apply_theme();
        window.rescale(s);
        Ok(window)
    }

    fn apply_theme(&self) {
        theme::title(self.hwnd);
        for id in [APPS, FOLDERS, INFO] {
            theme::controls(self.get(id));
        }
        for id in IDS {
            invalidate(self.get(id));
        }
        invalidate(self.hwnd);
    }

    fn get(&self, id: u32) -> HWND {
        unsafe { GetDlgItem(self.hwnd, id as i32) }
    }

    fn run(&self, ui: &Ui) -> Option<Action> {
        let cached = ui.ledger.take().filter(|c| c.indices == self.indices);
        if self.indices.is_empty() || cached.is_some() {
            {
                let mut m = self.model.borrow_mut();
                m.load(History::load(local::KEY));
                m.time = local::timestamp();
                if let Some(cache) = cached {
                    m.rows = cache.rows;
                    m.time = cache.time;
                    m.filter = cache.filter;
                    m.period = cache.period;
                    m.tab = cache.tab;
                }
            }
            self.phase.set(Phase::Done);
            self.layout();
            self.rebuild(false);
        } else {
            self.start();
        }
        modal::run(
            ui.hwnd,
            self.hwnd,
            self.get(if self.indices.is_empty() {
                CLOSE
            } else {
                AGAIN
            }),
            &self.result,
            |msg| self.key(msg),
        );
        let action = self.action(self.result.get());
        if self.phase.get() == Phase::Done && !self.indices.is_empty() {
            let m = self.model.take();
            ui.ledger.replace(Some(Box::new(Cache {
                indices: self.indices.clone(),
                rows: m.rows,
                time: m.time,
                filter: m.filter,
                period: m.period,
                tab: m.tab,
            })));
        }
        action
    }

    fn action(&self, id: u32) -> Option<Action> {
        let m = self.model.borrow();
        let line = m.view.lines.get(self.selection(APPS)?)?;
        let row = &m.rows[line.row];
        if row.stale {
            return None;
        }
        match id {
            LOCATE | CHECK => Some(Action::Locate(
                self.all[row.index].source.clone(),
                id == CHECK,
            )),
            FIND => {
                let detail = m.panel.get(self.selection(FOLDERS)?)?;
                Some(Action::Lookup(detail.item.path(row)?))
            }
            _ => None,
        }
    }

    fn selection(&self, id: u32) -> Option<usize> {
        send(self.get(id), LB_GETCURSEL, 0, 0).try_into().ok()
    }

    fn selected_row(&self) -> Option<usize> {
        self.model
            .borrow()
            .view
            .lines
            .get(self.selection(APPS)?)
            .map(|l| l.row)
    }

    fn fill(&self, id: u32, names: impl Iterator<Item = String>, select: usize) {
        let list = self.get(id);
        let top = send(list, LB_GETTOPINDEX, 0, 0).max(0) as usize;
        let old_selection = self.selection(id);
        send(list, WM_SETREDRAW, 0, 0);
        send(list, LB_RESETCONTENT, 0, 0);
        let mut count = 0;
        for name in names {
            if send(list, LB_ADDSTRING, 0, wide(&name).as_ptr() as isize) < 0 {
                // A partial list would associate selections with the wrong rows.
                send(list, LB_RESETCONTENT, 0, 0);
                self.result.set(CLOSE);
                count = 0;
                break;
            }
            count += 1;
        }
        if count != 0 {
            let height = send(list, LB_GETITEMHEIGHT, 0, 0).max(1) as i32;
            let page = (client(list).bottom / height).max(1) as usize;
            let index = select.min(count - 1);
            // Don't pull a scrolled list back to its off-screen selection
            // whenever a newly finished app joins the ranking.
            let scrolled = old_selection.is_some_and(|old| old < top || old >= top + page);
            let first = if self.phase.get().running() && scrolled {
                top.min(count - 1)
            } else {
                top.clamp((index + 1).saturating_sub(page), index)
            };
            send(list, LB_SETCURSEL, index, 0);
            send(list, LB_SETTOPINDEX, first, 0);
        }
        send(list, WM_SETREDRAW, 1, 0);
        if count == 0 && unsafe { GetFocus() } == list {
            unsafe { SetFocus(self.get(CLOSE)) };
        }
        show(list, count > 0);
        invalidate(list);
    }

    fn rebuild(&self, preserve: bool) {
        let prev = if preserve { self.selected_row() } else { None };
        let folder = prev.and_then(|row| {
            let m = self.model.borrow();
            Some((row, m.panel.get(self.selection(FOLDERS)?)?.item))
        });
        self.model.borrow_mut().rebuild(&self.all);
        let m = self.model.borrow();
        let selected = m
            .view
            .lines
            .iter()
            .position(|l| Some(l.row) == prev)
            .unwrap_or(0);
        self.fill(
            APPS,
            m.view.lines.iter().map(|line| {
                let title = field(&self.all[m.rows[line.row].index].name);
                let amount = line
                    .amount
                    .total()
                    .map(byte_size)
                    .unwrap_or_else(|| "未计入".into());
                let delta = line.amount.delta().map(delta_text).unwrap_or_default();
                format!("{title}  {amount}  {delta}  {}", line.caption)
            }),
            selected,
        );
        drop(m);
        self.update_folders(folder);
    }

    fn update_folders(&self, previous: Option<(usize, DetailItem)>) {
        let selected = self.selection(APPS);
        let panel = self.model.borrow().build_panel(&self.all, selected);
        self.model.borrow_mut().panel = panel;
        let m = self.model.borrow();
        let pos = selected
            .and_then(|i| m.view.lines.get(i))
            .and_then(|line| {
                m.panel
                    .iter()
                    .position(|d| Some((line.row, d.item)) == previous)
            })
            .unwrap_or(0);
        self.fill(
            FOLDERS,
            m.panel.iter().map(|d| {
                let change = d.delta.map(delta_text).unwrap_or_default();
                format!("{}  {}  {}  {change}", d.title, d.caption, d.size)
            }),
            pos,
        );
        drop(m);
        self.details();
    }

    fn details(&self) {
        let m = self.model.borrow();
        let text = if let Some(line) = self.selection(APPS).and_then(|i| m.view.lines.get(i)) {
            let row = &m.rows[line.row];
            m.details(&self.all[row.index], line, self.selection(FOLDERS))
        } else if self.phase.get().running() && self.indices.len() == 1 {
            "正在单独统计这款软件。大目录可能需要一些时间，可以随时停止。".into()
        } else if self.phase.get().running() {
            "只统计本地目录的文件逻辑大小。可以随时停止统计。".into()
        } else {
            "可以切换磁盘或关闭「仅跨盘」。要改变软件范围，请返回主列表重新选择。".into()
        };
        drop(m);
        if *self.detail_text.borrow() != text {
            unsafe { SetWindowTextW(self.get(INFO), wide(&text).as_ptr()) };
            self.detail_text.replace(text);
            self.info_scroll();
        }
        self.buttons();
        invalidate(self.hwnd);
    }

    fn buttons(&self) {
        let m = self.model.borrow();
        for id in IDS {
            let on = match id {
                APPS | FOLDERS | INFO => continue,
                AGAIN => !self.indices.is_empty(),
                DRIVE => !m.view.drives.is_empty() || m.filter.drive.is_some(),
                CROSS => !m.rows.is_empty() || m.filter.cross,
                GROWTH => m.old().is_some(),
                LEADERS => !self.phase.get().running() && m.view.amount.counted > 0,
                PERIOD => !self.phase.get().running() && m.old().is_some(),
                FIND if m.tab == Tab::Trend => self.chosen_time().is_some(),
                RECORD => {
                    self.phase.get() == Phase::Done
                        && m.load_error.is_none()
                        && !m.saved()
                        && !m.outdated()
                        && m.view.amount.counted > 0
                }
                FORGET => {
                    !self.phase.get().running()
                        && (!m.history.records.is_empty() || m.load_error.is_some())
                }
                FIND | LOCATE | CHECK => self.action(id).is_some(),
                _ => true,
            };
            let target = self.get(id);
            unsafe {
                if !on && GetFocus() == target {
                    SetFocus(self.get(CLOSE));
                }
                EnableWindow(target, on as i32);
                if matches!(id, DRIVE | AGAIN | CROSS | RECORD | PERIOD | FIND | LEADERS) {
                    SetWindowTextW(target, wide(&self.label(id)).as_ptr());
                }
            }
            invalidate(target);
        }
    }

    fn drives(&self) {
        let menu = actions::Menu::new();
        {
            let m = self.model.borrow();
            let flag = |drive| {
                if drive == m.filter.drive {
                    MF_CHECKED
                } else {
                    0
                }
            };
            menu.add(1, "全部磁盘", flag(None));
            for (&letter, amount) in &m.view.drives {
                let size = amount
                    .total()
                    .map(byte_size)
                    .unwrap_or_else(|| "未计入".into());
                menu.add(
                    letter as u32,
                    &format!("{letter}:　{size}"),
                    flag(Some(letter)),
                );
            }
        }
        let mut r = RECT::default();
        unsafe { GetWindowRect(self.get(DRIVE), &mut r) };
        let id = menu.show(
            self.hwnd,
            POINT {
                x: r.left,
                y: r.bottom,
            },
            false,
        );
        if id == 0 {
            return;
        }
        let drive = if id == 1 { None } else { char::from_u32(id) };
        self.model.borrow_mut().filter.drive = drive;
        self.manual.set(false);
        self.rebuild(false);
    }

    fn switch_tab(&self, tab: Tab) {
        self.manual.set(true);
        self.model.borrow_mut().tab = tab;
        self.layout();
        self.update_folders(None);
    }

    fn chosen_time(&self) -> Option<String> {
        let m = self.model.borrow();
        let d = m.panel.get(self.selection(FOLDERS)?)?;
        let DetailItem::Sample(Some(i)) = d.item else {
            return None;
        };
        d.bytes?;
        Some(m.history.records.get(i)?.time.clone())
    }

    fn compare(&self, period: Period) {
        self.manual.set(true);
        {
            let mut m = self.model.borrow_mut();
            m.period = period;
            m.filter.growth = true;
        }
        self.rebuild(true);
    }

    fn periods(&self) {
        let menu = actions::Menu::new();
        let mut choices = Vec::new();
        {
            let m = self.model.borrow();
            let mut add = |p: Period, text: String| {
                let flags = if p == m.period { MF_CHECKED } else { 0 };
                choices.push(p);
                menu.add(choices.len() as u32, &text, flags);
            };
            add(Period::Last, "上一次记录".into());
            for days in [7, 30, 90] {
                let period = Period::Days(days);
                if let Some(i) = m.history.basis(&m.time, &period) {
                    add(
                        period,
                        format!("近 {days} 天　从 {} 起", m.history.records[i].time),
                    );
                } else {
                    menu.add(0, &format!("近 {days} 天　没有记录"), MF_GRAYED);
                }
            }
            menu.add(0, "", MF_SEPARATOR);
            for record in m.history.earlier(&m.time).iter().rev() {
                add(
                    Period::Saved(record.time.clone()),
                    format!("{}　{} 个目录", record.time, record.count()),
                );
            }
        }
        let mut r = RECT::default();
        unsafe { GetWindowRect(self.get(PERIOD), &mut r) };
        let id = menu.show(
            self.hwnd,
            POINT {
                x: r.left,
                y: r.bottom,
            },
            false,
        );
        if id > 0
            && let Some(p) = choices.into_iter().nth(id as usize - 1)
        {
            self.compare(p);
        }
    }

    fn record(&self, clear: bool) {
        let result = if clear {
            if !native::approve(
                self.hwnd,
                "清除全部空间记录？",
                "将删除本账户保存的全部空间历史。当前统计、安装对比和卸载回执都会保留。",
                "清除记录",
            ) {
                return;
            }
            History::clear(local::KEY)
        } else {
            let snapshot = {
                let m = self.model.borrow();
                Baseline::from_scan(m.time.clone(), &self.all, &m.rows)
            };
            let message = format!(
                "记录本次统计中所有磁盘的 {} 个完整目录，包含软件登记标识、路径、类型、目录标识、大小和时间，以及每个目录下最多 {} 个一级子目录的名称、标识和大小。磁盘和跨盘筛选不影响记录范围。\n\n仅在本机用当前 Windows 账户加密保存，最多 {} 次、合计 1 MiB，超出时淘汰最早的整次记录。",
                snapshot.count(),
                space::CHILD_LIMIT,
                space::RETAIN
            );
            if !native::approve(self.hwnd, "添加一条空间记录？", &message, "记录本次")
            {
                return;
            }
            History::append(local::KEY, snapshot)
        };
        match result {
            Ok(history) => {
                self.model.borrow_mut().load(Ok(history));
                self.rebuild(true);
            }
            Err(error) => native::notice(self.hwnd, "空间记录未更改", &error, true),
        }
    }

    fn command(&self, id: u32) {
        if id == CLOSE {
            self.result.set(CLOSE);
            return;
        }
        if self.guarded.get() || !IDS.contains(&id) || unsafe { IsWindowEnabled(self.get(id)) } == 0
        {
            return;
        }
        match id {
            DRIVE => self.drives(),
            LEADERS => self.leaders(),
            PERIOD => self.periods(),
            ROOTS => self.switch_tab(Tab::Folders),
            CHILDREN => self.switch_tab(Tab::Children),
            TREND => self.switch_tab(Tab::Trend),
            FIND if self.model.borrow().tab == Tab::Trend => {
                if let Some(time) = self.chosen_time() {
                    self.switch_tab(Tab::Folders);
                    self.compare(Period::Saved(time));
                }
            }
            SIZE | GROWTH | CROSS => {
                {
                    let mut m = self.model.borrow_mut();
                    if id == CROSS {
                        m.filter.cross = !m.filter.cross;
                    } else {
                        m.filter.growth = id == GROWTH;
                    }
                }
                self.manual.set(false);
                self.rebuild(false);
            }
            AGAIN if self.phase.get().running() => self.stop(),
            AGAIN => self.start(),
            RECORD | FORGET => {
                self.guarded.set(true);
                self.record(id == FORGET);
                self.guarded.set(false);
            }
            FIND | LOCATE | CHECK if self.action(id).is_some() => self.result.set(id),
            _ => {}
        }
    }

    fn key(&self, msg: &MSG) -> bool {
        if msg.message != WM_KEYDOWN {
            return false;
        }
        let focus = unsafe { GetFocus() };
        let key = msg.wParam as u16;
        if msg.lParam & (1 << 30) != 0 && matches!(key, VK_RETURN | VK_F5 | VK_ESCAPE) {
            return true;
        }
        match key {
            VK_ESCAPE => self.command(CLOSE),
            VK_F5 if !self.phase.get().running() => self.command(AGAIN),
            VK_A if focus == self.get(INFO) && unsafe { GetKeyState(VK_CONTROL as i32) } < 0 => {
                send(focus, EM_SETSEL, 0, -1);
            }
            VK_TAB => unsafe {
                let next =
                    GetNextDlgTabItem(self.hwnd, focus, (GetKeyState(VK_SHIFT as i32) < 0) as i32);
                if !next.is_null() {
                    SetFocus(next);
                }
            },
            VK_RETURN if focus == self.get(APPS) => self.command(LOCATE),
            VK_RETURN if focus == self.get(FOLDERS) => self.command(FIND),
            VK_RETURN
                if !focus.is_null()
                    && focus != self.get(INFO)
                    && IDS.iter().any(|&id| self.get(id) == focus) =>
            {
                send(focus, BM_CLICK, 0, 0);
            }
            _ => return false,
        }
        true
    }
}

unsafe extern "system" fn hover(
    h: HWND,
    msg: u32,
    wp: WPARAM,
    lp: LPARAM,
    id: usize,
    _: usize,
) -> LRESULT {
    unsafe {
        let ptr = GetWindowLongPtrW(GetParent(h), GWLP_USERDATA) as *const Window;
        if let Some(window) = ptr.as_ref() {
            if matches!(msg, WM_SETFOCUS | WM_MOUSEMOVE)
                && matches!(id as u32, FIND | LOCATE | CHECK)
            {
                window.manual.set(true);
            }
            match msg {
                WM_MOUSEMOVE if window.hot.get() != id as u32 => {
                    let last = window.hot.replace(id as u32);
                    if last != 0 {
                        invalidate(window.get(last));
                    }
                    let mut track = TRACKMOUSEEVENT {
                        cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
                        dwFlags: TME_LEAVE,
                        hwndTrack: h,
                        dwHoverTime: 0,
                    };
                    TrackMouseEvent(&mut track);
                    invalidate(h);
                }
                WM_MOUSELEAVE | WM_ENABLE if window.hot.get() == id as u32 => {
                    window.hot.set(0);
                    invalidate(h);
                }
                WM_SETCURSOR if IsWindowEnabled(h) != 0 => {
                    SetCursor(LoadCursorW(null_mut(), IDC_HAND));
                    return 1;
                }
                _ => {}
            }
        }
        DefSubclassProc(h, msg, wp, lp)
    }
}

unsafe extern "system" fn proc(h: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    unsafe {
        let ptr = GetWindowLongPtrW(h, GWLP_USERDATA) as *const Window;
        let Some(window) = ptr.as_ref() else {
            return DefWindowProcW(h, msg, wp, lp);
        };
        match msg {
            WM_PAINT => {
                let mut ps = PAINTSTRUCT::default();
                let dc = BeginPaint(h, &mut ps);
                window.background(dc);
                EndPaint(h, &ps);
                0
            }
            WM_PRINTCLIENT => {
                window.background(wp as HDC);
                0
            }
            WM_ERASEBKGND => 1,
            WM_CTLCOLORSTATIC | WM_CTLCOLOREDIT => theme::field(wp as HDC, PALE),
            WM_CTLCOLORLISTBOX => theme::field(wp as HDC, WHITE),
            WM_DRAWITEM if lp != 0 => {
                window.draw(&*(lp as *const DRAWITEMSTRUCT));
                1
            }
            WM_MEASUREITEM if lp != 0 => {
                let measure = &mut *(lp as *mut MEASUREITEMSTRUCT);
                measure.itemHeight = window.height(measure.CtlID) as u32;
                1
            }
            WM_TIMER if wp == jobs::POLL => {
                window.poll();
                0
            }
            WM_COMMAND => {
                let id = (wp & 65535) as u32;
                let code = (wp >> 16) as u32;
                if matches!(id, APPS | FOLDERS) && code == LBN_SELCHANGE {
                    window.manual.set(true);
                    if id == APPS {
                        window.update_folders(None)
                    } else {
                        window.details()
                    }
                } else if id == INFO && code == EN_SETFOCUS {
                    window.manual.set(true);
                } else if code == BN_CLICKED || (id == CROSS && code == BN_DBLCLK) {
                    window.command(id)
                }
                0
            }
            WM_SETTINGCHANGE => {
                // The broadcast can reach the modal window before its owner.
                if let Some(ui) = current().filter(|ui| ui.preference.get().is_none()) {
                    ui.apply_theme();
                }
                window.apply_theme();
                0
            }
            WM_GETMINMAXINFO => {
                let s = window.scale.get();
                (*(lp as *mut MINMAXINFO)).ptMinTrackSize = POINT {
                    x: s.px(740),
                    y: s.px(512),
                };
                0
            }
            WM_DPICHANGED => {
                window.rescale(Scale((wp & 65535) as u32));
                place(h, *(lp as *const RECT));
                0
            }
            WM_SIZE if wp as u32 != SIZE_MINIMIZED => {
                window.layout();
                0
            }
            WM_CLOSE | WM_DESTROY => {
                window.command(CLOSE);
                0
            }
            _ => DefWindowProcW(h, msg, wp, lp),
        }
    }
}
