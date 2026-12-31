//! All window and list state belongs to the UI thread. Workers only post data to a channel.
mod access;
mod actions;
mod activity;
mod analysis;
mod comparison;
mod folders;
mod keep;
mod ledger;
mod modal;
mod motion;
mod paint;
mod placement;
mod preview;
mod review;
mod selection;
#[cfg(test)]
mod tests;
mod theme;
mod tracking;
mod updates;

use crate::{
    batch,
    catalog::{self, COLUMNS, Catalog, Entry, LABELS, Scope, Source},
    cleanup, command, compare, native, receipts, registry, wide,
};
use paint::*;
use selection::mouse_point;
use std::{
    cell::{Cell, RefCell},
    collections::HashSet,
    mem::size_of,
    ptr::{null, null_mut},
    rc::Rc,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
        mpsc::{self, Receiver, Sender},
    },
};
use windows_sys::{
    Win32::{
        Foundation::*,
        Graphics::Gdi::*,
        System::{LibraryLoader::GetModuleHandleW, SystemInformation::GetLocalTime},
        UI::{
            Controls::*,
            HiDpi::*,
            Input::KeyboardAndMouse::*,
            Shell::{DefSubclassProc, SetWindowSubclass},
            WindowsAndMessaging::*,
        },
    },
    core::w,
};

const EDIT: u32 = 101;
const LIST: u32 = 102;
const REFRESH: u32 = 103;
const MENU: u32 = 104;
const CLEAR: u32 = 105;
const ALL: u32 = 106;
const USER: u32 = 107;
const MACHINE: u32 = 108;
const FOLDER: u32 = 109;
const UNINSTALL: u32 = 110;
const DETAILS: u32 = 111;
const SYSTEM: u32 = 112;
const ABOUT: u32 = 113;
const SETTINGS: u32 = 114;
const LICENSES: u32 = 115;
const SCAN: u32 = 116;
const FORCE: u32 = 117;
const RECOVER: u32 = 118;
const THEME: u32 = 119;
const FOLLOW: u32 = 125;
const RESCAN: u32 = 126;
const SELECT_ALL: u32 = 127;
const PATHS: u32 = 128;
const HIDE_PATHS: u32 = 129;
const PATH_LIST: u32 = 130;
const PATH_TEXT: u32 = 131;
const KEEP_PATH: u32 = 132;
const KEEP_LIST: u32 = 133;
const CHECK_UPDATE: u32 = 134;
const CHANGELOG: u32 = 135;
const AUTO_UPDATE: u32 = 136;
const COMPARE: u32 = 137;
const CLEAR_COMPARISON: u32 = 138;
const RECEIPTS: u32 = 139;
const CLEAR_RECEIPTS: u32 = 140;
const LOOKUP: u32 = 141;
const LOOKUP_PATH: u32 = 142;
const ELEVATE: u32 = 143;
const PROMPT_ADMIN: u32 = 144;
const MOTION_SYSTEM: u32 = 145;
const MOTION_ON: u32 = 146;
const MOTION_OFF: u32 = 147;
const LEDGER: u32 = 148;
const LAST_ANALYSIS: u32 = 149;
const TRACK: u32 = 150;
const CANCEL_TRACK: u32 = 151;
const CLEAR_TRACK: u32 = 152;
const FIRST_COL: u32 = 120;
const LAST_COL: u32 = 124;
const DATA_READY: u32 = WM_APP + 1;
const BUTTONS: [u32; 27] = [
    REFRESH,
    MENU,
    CLEAR,
    ALL,
    USER,
    MACHINE,
    FOLDER,
    UNINSTALL,
    120,
    121,
    122,
    123,
    124,
    DETAILS,
    SCAN,
    FORCE,
    RECOVER,
    THEME,
    SELECT_ALL,
    PATHS,
    HIDE_PATHS,
    KEEP_PATH,
    COMPARE,
    RECEIPTS,
    LOOKUP,
    LOOKUP_PATH,
    LEDGER,
];
const CLASS: *const u16 = w!("FoxUninstaller.Window.1");

fn scope_label(id: u32) -> (Scope, &'static str) {
    match id {
        USER => (Scope::Personal, "当前用户"),
        MACHINE => (Scope::Machine, "所有用户"),
        _ => (Scope::All, "全部应用"),
    }
}
fn button_label(id: u32) -> &'static str {
    match id {
        REFRESH => "刷新",
        COMPARE => "安装对比",
        LEDGER => "空间账本",
        RECEIPTS => "卸载回执",
        LOOKUP => "路径反查",
        LOOKUP_PATH => "反查此项",
        MENU => "更多选项",
        CLEAR => "清空搜索",
        ALL | USER | MACHINE => scope_label(id).1,
        DETAILS => "详情",
        SCAN => "卸载预检",
        KEEP_PATH => "清理时保留",
        FORCE => "强制卸载",
        RECOVER => "恢复中心",
        THEME => "切换主题",
        SELECT_ALL => "全选或取消全选",
        PATHS => "切换关联路径预览",
        HIDE_PATHS => "收起关联路径",
        FOLDER => "打开目录",
        UNINSTALL => "卸载",
        FIRST_COL..=LAST_COL => LABELS[(id - FIRST_COL) as usize],
        _ => "",
    }
}

enum Event {
    Entries(
        u64,
        registry::Snapshot,
        Option<Result<Box<compare::Report>, String>>,
    ),
    Baseline(Result<Option<usize>, String>),
    Tracking(
        cleanup::tracking::Action,
        Result<Box<cleanup::tracking::Book>, String>,
    ),
    Images(u64, Vec<(usize, native::Icon)>),
    Paths(u64, Arc<cleanup::Preview>),
    Estimate(u64, Option<cleanup::Estimate>),
    GameFolder(u32, Box<Entry>, Option<std::path::PathBuf>),
    MeasuringBefore,
    Prepared(Option<Arc<cleanup::analysis::Baseline>>),
    WaitingForChildren,
    Finished(batch::Outcome),
    Matches(cleanup::Mode, Box<cleanup::Scan>, Option<receipts::Receipt>),
    Activity(Box<activity::Message>),
    Update(updates::Message),
}

struct Ui {
    access: access::Access,
    placement: placement::State,
    hwnd: HWND,
    list: HWND,
    edit: HWND,
    buttons: [HWND; BUTTONS.len()],
    scale: Cell<Scale>,
    fonts: RefCell<Fonts>,
    logo: Cell<HICON>,
    rows: Cell<HIMAGELIST>,
    layout: Cell<Layout>,
    hot: Cell<u32>,
    motion: motion::Motion,
    motion_preference: Cell<Option<bool>>,
    model: RefCell<Catalog>,
    sidebar: preview::Sidebar,
    ledger: RefCell<Option<Box<ledger::Cache>>>,
    keep: RefCell<cleanup::KeepList>,
    updates: updates::State,
    compare_next: Cell<bool>,
    history: receipts::Store,
    icons: RefCell<Vec<Option<native::Icon>>>,
    scanning: Cell<bool>,
    skipped: Cell<usize>,
    running: Cell<bool>,
    confirming: Cell<bool>,
    applying: Cell<bool>,
    syncing: Cell<bool>,
    resolving_game: Cell<bool>,
    preference: Cell<Option<bool>>,
    queue: RefCell<batch::Queue>,
    analysis: analysis::Session,
    last_removed: RefCell<Vec<Entry>>,
    last_catalog: RefCell<Arc<Vec<Entry>>>,
    status: RefCell<String>,
    generation: Arc<AtomicU64>,
    tx: Sender<Event>,
    rx: Receiver<Event>,
}

thread_local! {static CURRENT:RefCell<Option<Rc<Ui>>>=const{RefCell::new(None)};}
fn current() -> Option<Rc<Ui>> {
    CURRENT.with(|slot| slot.borrow().clone())
}
fn module() -> HINSTANCE {
    unsafe { GetModuleHandleW(null()) }
}
fn logo(size: i32) -> HICON {
    unsafe {
        LoadImageW(
            module(),
            101usize as _,
            IMAGE_ICON,
            size,
            size,
            LR_DEFAULTCOLOR,
        )
    }
}

fn place(hwnd: HWND, r: RECT) {
    unsafe {
        SetWindowPos(
            hwnd,
            null_mut(),
            r.left,
            r.top,
            (r.right - r.left).max(1),
            (r.bottom - r.top).max(1),
            SWP_NOZORDER | SWP_NOACTIVATE,
        );
    }
}
fn show(win: HWND, on: bool) {
    unsafe {
        ShowWindow(win, if on { SW_SHOWNA } else { SW_HIDE });
    }
}
fn send(hwnd: HWND, msg: u32, wp: usize, lp: isize) -> isize {
    unsafe { SendMessageW(hwnd, msg, wp, lp) }
}

fn initial_frame_size(s: Scale, w: i32, h: i32) -> (i32, i32) {
    // Leave room for all five columns alongside the default preview pane.
    // Scale each axis independently to fit the desktop above the taskbar.
    (
        s.px(1280).min(w - s.px(40)).max(520).min(w),
        s.px(840).min(h - s.px(36)).max(350).min(h),
    )
}

fn minimum_frame_size(s: Scale) -> POINT {
    POINT {
        x: s.px(748),
        y: s.px(420),
    }
}

fn create_frame() -> Result<HWND, String> {
    unsafe {
        let init = INITCOMMONCONTROLSEX {
            dwSize: size_of::<INITCOMMONCONTROLSEX>() as u32,
            dwICC: ICC_LISTVIEW_CLASSES | ICC_STANDARD_CLASSES,
        };
        if InitCommonControlsEx(&init) == 0 {
            return Err("Windows 公共控件初始化失败。".into());
        }
        let class = WNDCLASSEXW {
            cbSize: size_of::<WNDCLASSEXW>() as u32,
            hInstance: module(),
            lpszClassName: CLASS,
            hIcon: LoadIconW(module(), 101usize as _),
            hIconSm: LoadImageW(module(), 101usize as _, IMAGE_ICON, 16, 16, LR_SHARED),
            hCursor: LoadCursorW(null_mut(), IDC_ARROW),
            lpfnWndProc: Some(window_proc),
            ..Default::default()
        };
        if RegisterClassExW(&class) == 0 && GetLastError() != ERROR_CLASS_ALREADY_EXISTS {
            return Err(std::io::Error::last_os_error().to_string());
        }
        let s = Scale(GetDpiForSystem().max(96));
        let mut work = RECT::default();
        if SystemParametersInfoW(SPI_GETWORKAREA, 0, (&mut work as *mut RECT).cast(), 0) == 0 {
            work = rect(
                0,
                0,
                GetSystemMetrics(SM_CXSCREEN),
                GetSystemMetrics(SM_CYSCREEN),
            );
        }
        let (w, h) = (work.right - work.left, work.bottom - work.top);
        let (cw, ch) = initial_frame_size(s, w, h);
        let hwnd = CreateWindowExW(
            WS_EX_ACCEPTFILES,
            CLASS,
            w!("Fox Uninstaller · 卸载狐"),
            WS_OVERLAPPEDWINDOW | WS_CLIPCHILDREN,
            work.left + (w - cw) / 2,
            work.top + (h - ch) / 2,
            cw,
            ch,
            null_mut(),
            null_mut(),
            module(),
            null(),
        );
        if hwnd.is_null() {
            return Err(std::io::Error::last_os_error().to_string());
        }
        Ok(hwnd)
    }
}

impl Ui {
    fn new() -> Result<Rc<Self>, String> {
        Self::with_access(access::Access::normal(), None)
    }

    fn with_access(access: access::Access, settings: Option<&str>) -> Result<Rc<Self>, String> {
        let hwnd = create_frame()?;
        let placement = placement::State::restore(hwnd, settings);
        let title = if access.elevated {
            w!("Fox Uninstaller · 卸载狐（管理员）")
        } else {
            w!("Fox Uninstaller · 卸载狐（普通权限）")
        };
        unsafe { SetWindowTextW(hwnd, title) };
        let child = |class: *const u16, label: &str, flags: u32, id: u32| unsafe {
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
        let edit = child(WC_EDITW, "", ES_AUTOHSCROLL as u32, EDIT);
        let buttons =
            BUTTONS.map(|id| child(WC_BUTTONW, button_label(id), BS_OWNERDRAW as u32, id));
        let list = child(
            WC_LISTVIEWW,
            "软件列表",
            LVS_REPORT
                | LVS_OWNERDATA
                | LVS_SHOWSELALWAYS
                | LVS_NOCOLUMNHEADER
                | LVS_SHAREIMAGELISTS,
            LIST,
        );
        if edit.is_null() || list.is_null() || buttons.iter().any(|h| h.is_null()) {
            let err = std::io::Error::last_os_error().to_string();
            unsafe {
                DestroyWindow(hwnd);
            }
            return Err(err);
        }
        let (tx, rx) = mpsc::channel();
        let scale = Scale(unsafe { GetDpiForWindow(hwnd) }.max(96));
        let ui = Rc::new(Self {
            access,
            placement,
            hwnd,
            list,
            edit,
            buttons,
            scale: Cell::new(scale),
            fonts: RefCell::new(Fonts::new(scale)),
            logo: Cell::new(null_mut()),
            rows: Cell::new(0),
            layout: Cell::default(),
            hot: Cell::default(),
            motion: motion::Motion::default(),
            motion_preference: Cell::default(),
            model: RefCell::default(),
            sidebar: preview::Sidebar::default(),
            ledger: RefCell::default(),
            keep: RefCell::default(),
            updates: updates::State::default(),
            compare_next: Cell::default(),
            history: receipts::Store::default(),
            icons: RefCell::default(),
            scanning: Cell::default(),
            skipped: Cell::default(),
            running: Cell::default(),
            confirming: Cell::default(),
            applying: Cell::default(),
            syncing: Cell::default(),
            resolving_game: Cell::default(),
            preference: Cell::default(),
            queue: RefCell::default(),
            analysis: analysis::Session::default(),
            last_removed: RefCell::default(),
            last_catalog: RefCell::default(),
            status: RefCell::default(),
            generation: Arc::new(AtomicU64::new(0)),
            tx,
            rx,
        });
        CURRENT.with(|v| *v.borrow_mut() = Some(ui.clone()));
        for (&handle, &id) in buttons.iter().zip(&BUTTONS) {
            unsafe {
                SetWindowSubclass(handle, Some(button_proc), id as usize, 0);
            }
        }
        unsafe {
            SetWindowSubclass(list, Some(list_proc), LIST as usize, 0);
            SetWindowSubclass(edit, Some(search_proc), EDIT as usize, 0);
        }
        // The extra unit lets the lookup reject an overlong paste instead of
        // looking up a silently truncated path.
        send(
            edit,
            EM_SETLIMITTEXT,
            cleanup::lookup::MAX_PATH_UNITS + 1,
            0,
        );
        show(ui.button(CLEAR), false);
        show(ui.button(KEEP_PATH), false);
        show(ui.button(LOOKUP_PATH), false);
        show(list, false);
        send(list, CCM_SETUNICODEFORMAT, 1, 0);
        let ex = LVS_EX_FULLROWSELECT | LVS_EX_DOUBLEBUFFER | LVS_EX_INFOTIP;
        send(list, LVM_SETEXTENDEDLISTVIEWSTYLE, ex as usize, ex as isize);
        for (i, label) in LABELS.iter().enumerate() {
            let mut text = wide(label);
            let col = LVCOLUMNW {
                mask: LVCF_WIDTH | LVCF_TEXT | LVCF_SUBITEM,
                cx: 1,
                iSubItem: i as i32,
                pszText: text.as_mut_ptr(),
                ..Default::default()
            };
            send(list, LVM_INSERTCOLUMNW, i, &col as *const _ as isize);
        }
        ui.initial_theme();
        ui.initial_motion();
        ui.scale_controls(scale);
        ui.relayout();
        ui.actions();
        Ok(ui)
    }
    fn button(&self, id: u32) -> HWND {
        self.buttons[BUTTONS
            .iter()
            .position(|&id0| id0 == id)
            .expect("known control ID")]
    }
    fn scale_controls(&self, s: Scale) {
        self.sidebar.clear_closing_frame();
        self.scale.set(s);
        let fonts = Fonts::new(s);
        send(self.edit, WM_SETFONT, fonts.body.handle() as usize, 0);
        send(self.list, WM_SETFONT, fonts.body.handle() as usize, 0);
        self.sidebar.set_fonts(&fonts);
        self.fonts.replace(fonts);
        let old = self.logo.replace(logo(s.px(42)));
        if !old.is_null() {
            unsafe {
                DestroyIcon(old);
            }
        }
        let rows = unsafe { ImageList_Create(1, s.px(39), ILC_COLOR32, 1, 1) };
        if rows != 0 {
            send(self.list, LVM_SETIMAGELIST, LVSIL_SMALL as usize, rows);
            let prev = self.rows.replace(rows);
            if prev != 0 {
                unsafe {
                    ImageList_Destroy(prev);
                }
            }
        }
    }
    fn focus_content(&self) {
        let empty = self.model.borrow().visible.is_empty();
        unsafe { SetFocus(if empty { self.edit } else { self.list }) };
    }
    fn relayout(&self) {
        self.apply_layout(true);
    }

    fn layout_panel(&self) {
        self.apply_layout(false);
    }

    fn apply_layout(&self, full: bool) {
        let r = client(self.hwnd);
        if r.right < 1 || r.bottom < 1 {
            return;
        }
        let s = self.scale.get();
        let progress = self.motion.panel_progress(self.sidebar.visible());
        let l = Layout::with_panel_progress(s, r.right, r.bottom, progress);
        let old = self.layout.replace(l);
        for (i, &hwnd) in self.buttons.iter().enumerate() {
            if !full && !matches!(BUTTONS[i], HIDE_PATHS | FIRST_COL..=LAST_COL) {
                continue;
            }
            if matches!(BUTTONS[i], KEEP_PATH | LOOKUP_PATH) {
                continue; // Positioned with the selected path in layout_paths.
            }
            let area = l.buttons[i];
            let visible =
                area.right > area.left && (BUTTONS[i] != HIDE_PATHS || self.sidebar.visible());
            if full || visible {
                place(hwnd, area);
            }
            if matches!(
                BUTTONS[i],
                DETAILS | FOLDER | RECOVER | COMPARE | LEDGER | HIDE_PATHS | FIRST_COL..=LAST_COL
            ) {
                if !visible && unsafe { GetFocus() } == hwnd {
                    self.focus_content();
                }
                if full || visible != shown(hwnd) {
                    show(hwnd, visible);
                }
                if visible && !full {
                    invalidate(hwnd);
                }
            }
        }
        if full {
            let end = if self.model.borrow().query.is_empty() {
                s.px(64)
            } else {
                s.px(35)
            };
            place(
                self.edit,
                RECT {
                    left: l.search.left + s.px(38),
                    top: l.search.top + s.px(9),
                    right: l.search.right - end,
                    bottom: l.search.bottom - s.px(5),
                },
            );
        }
        // Grow the viewport before the columns and shrink it after them.
        // Otherwise the native list briefly adds a horizontal scrollbar.
        let shrinking = l.list.right < old.list.right;
        if !shrinking && (full || l.list.right != old.list.right) {
            place(self.list, l.list);
        }
        for shrink_column in [true, false] {
            for i in 0..5 {
                let before = old.columns[i + 1] - old.columns[i];
                let width = l.columns[i + 1] - l.columns[i];
                if (width < before) == shrink_column && (full || width != before) {
                    send(self.list, LVM_SETCOLUMNWIDTH, i, width.max(0) as isize);
                }
            }
        }
        if shrinking {
            place(self.list, l.list);
        }
        if full {
            self.layout_paths();
            invalidate(self.hwnd);
        } else {
            self.move_paths();
            let body = RECT { left: 0, ..l.panel };
            unsafe { InvalidateRect(self.hwnd, &body, 0) };
        }
        invalidate(self.list);
    }
    fn selection_count(&self) -> usize {
        send(self.list, LVM_GETSELECTEDCOUNT, 0, 0).max(0) as usize
    }
    fn selected(&self) -> Option<usize> {
        let row = send(
            self.list,
            LVM_GETNEXTITEM,
            usize::MAX,
            LVNI_SELECTED as isize,
        );
        (row >= 0).then_some(row as usize)
    }
    fn indices(&self) -> Vec<usize> {
        let mut rows = Vec::new();
        let mut prev = usize::MAX;
        loop {
            let i = send(self.list, LVM_GETNEXTITEM, prev, LVNI_SELECTED as isize);
            if i < 0 || prev == i as usize {
                break;
            }
            prev = i as usize;
            rows.push(prev);
        }
        rows
    }
    fn entries(&self) -> Vec<Entry> {
        let m = self.model.borrow();
        self.indices()
            .into_iter()
            .filter_map(|i| m.row(i).map(|v| v.data.clone()))
            .collect()
    }
    fn state(&self, row: usize, mask: u32, bits: u32) {
        let state = LVITEMW {
            stateMask: mask,
            state: bits,
            ..Default::default()
        };
        send(
            self.list,
            LVM_SETITEMSTATE,
            row,
            &state as *const _ as isize,
        );
    }
    fn entry(&self) -> Option<Entry> {
        if self.selection_count() != 1 {
            return None;
        }
        let row = self.selected()?;
        self.model.borrow().row(row).map(|v| v.data.clone())
    }
    fn issue(&self) -> Option<&'static str> {
        if self.selection_count() != 1 {
            return None;
        }
        let row = self.selected()?;
        self.model.borrow().row(row)?.issue
    }

    fn query_changed(&self) {
        let mut text = vec![0u16; unsafe { GetWindowTextLengthW(self.edit) }.max(0) as usize + 1];
        let n = unsafe { GetWindowTextW(self.edit, text.as_mut_ptr(), text.len() as i32) };
        let query = String::from_utf16_lossy(&text[..n.max(0) as usize]);
        self.update_model(
            |m| {
                m.query = query;
                m.rebuild()
            },
            false,
        );
    }
    fn shortcut(&self, msg: &MSG) -> bool {
        if msg.message != WM_KEYDOWN {
            return false;
        }
        let vk = msg.wParam as u16;
        let focus = unsafe { GetFocus() };
        let ctrl = unsafe { GetKeyState(VK_CONTROL as i32) } < 0;
        if msg.lParam & (1 << 30) != 0
            && (matches!(vk, VK_RETURN | VK_ESCAPE | VK_F5)
                || ctrl && matches!(vk, VK_I | VK_D | VK_H | VK_L | VK_A | VK_S)
                || focus == self.list && matches!(vk, VK_SPACE | VK_DELETE))
        {
            return true;
        }
        match vk {
            VK_F if ctrl => {
                unsafe {
                    SetFocus(self.edit);
                }
                send(self.edit, EM_SETSEL, 0, -1);
            }
            VK_A if ctrl && (focus == self.edit || focus == self.sidebar.text.get()) => {
                send(focus, EM_SETSEL, 0, -1);
            }
            VK_I if ctrl && unsafe { IsWindowEnabled(self.button(PATHS)) } != 0 => {
                self.handle_command(PATHS)
            }
            VK_D if ctrl => self.handle_command(COMPARE),
            VK_T if ctrl => self.handle_command(TRACK),
            VK_S if ctrl => self.handle_command(LEDGER),
            VK_H if ctrl => self.handle_command(RECEIPTS),
            VK_L if ctrl => self.handle_command(LOOKUP),
            VK_A if focus == self.list && ctrl => self.select_all(false),
            VK_SPACE if focus == self.list => {
                self.focus_cues(true);
                if let Some(row) = self.focused().or_else(|| self.top_row()) {
                    send(self.list, LVM_ENSUREVISIBLE, row, 0);
                    self.toggle(row);
                }
            }
            VK_F5 => self.handle_command(REFRESH),
            VK_ESCAPE if self.model.borrow().query.is_empty() => {
                if self.selection_count() > 0 {
                    self.select(None);
                    unsafe { SetFocus(self.list) };
                }
            }
            VK_ESCAPE => self.handle_command(CLEAR),
            VK_TAB => unsafe {
                self.focus_cues(true);
                let next =
                    GetNextDlgTabItem(self.hwnd, focus, (GetKeyState(VK_SHIFT as i32) < 0) as i32);
                if !next.is_null() {
                    SetFocus(next);
                }
            },
            VK_RETURN
                if focus == self.edit && Self::looks_like_path(&self.model.borrow().query) =>
            {
                self.handle_command(LOOKUP);
            }
            VK_RETURN | VK_DOWN if focus == self.edit => {
                if !self.model.borrow().visible.is_empty() {
                    unsafe {
                        SetFocus(self.list);
                    }
                    self.select(Some(0));
                }
            }
            VK_DELETE
                if focus == self.list
                    && !self.running.get()
                    && unsafe { IsWindowEnabled(self.button(UNINSTALL)) } != 0 =>
            {
                self.handle_command(UNINSTALL)
            }
            VK_RETURN if focus == self.list => self.handle_command(DETAILS),
            VK_RETURN if self.buttons.contains(&focus) => {
                send(focus, BM_CLICK, 0, 0);
            }
            _ => return false,
        }
        true
    }
}

impl Drop for Ui {
    fn drop(&mut self) {
        self.generation.fetch_add(1, Ordering::Relaxed);
        unsafe {
            if !self.logo.get().is_null() {
                DestroyIcon(self.logo.get());
            }
            if self.rows.get() != 0 {
                ImageList_Destroy(self.rows.get());
            }
        }
    }
}

unsafe extern "system" fn search_proc(
    h: HWND,
    msg: u32,
    wp: WPARAM,
    lp: LPARAM,
    id: usize,
    _: usize,
) -> LRESULT {
    unsafe {
        let result = DefSubclassProc(h, msg, wp, lp);
        if theme::dark()
            && matches!(msg, WM_PAINT | WM_PRINTCLIENT | WM_PRINT)
            && GetWindowTextLengthW(h) == 0
        {
            let own = msg == WM_PAINT;
            let dc = if own { GetDC(h) } else { wp as HDC };
            if !dc.is_null() {
                let mut area = client(h);
                send(h, EM_GETRECT, 0, &mut area as *mut _ as isize);
                // A lookup window can be on another monitor. Use the actual
                // edit control's DPI and font, not the main window's.
                area.left += Scale(GetDpiForWindow(h).max(96)).px(1);
                let canvas = Canvas::new(dc);
                canvas.text_with_font(
                    if id == EDIT as usize {
                        "搜索名称、发布者或版本"
                    } else {
                        "粘贴完整路径，或把文件拖到这里"
                    },
                    area,
                    send(h, WM_GETFONT, 0, 0) as HFONT,
                    MUTED,
                    DT_LEFT,
                );
                drop(canvas);
                if own {
                    ReleaseDC(h, dc);
                }
            }
        }
        result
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
    if let Some(ui) = current().filter(|u| u.list == h) {
        match msg {
            // A fast second press arrives as DBLCLK in place of DOWN.
            WM_LBUTTONDOWN | WM_LBUTTONDBLCLK => {
                ui.click_list(wp, lp);
                return 0;
            }
            // The native list changes selection on button down, before
            // WM_CONTEXTMENU. Keep the hit row and column under the pointer.
            WM_RBUTTONDOWN | WM_RBUTTONDBLCLK => {
                if let Some(row) = ui.hit_row(mouse_point(lp)) {
                    ui.focus_cues(false);
                    unsafe { SetFocus(ui.list) };
                    ui.select_context_row(row);
                }
                return 0;
            }
            WM_RBUTTONUP => {
                if ui
                    .hit_row(mouse_point(lp))
                    .is_some_and(|row| ui.selected_row(row))
                {
                    return unsafe { DefWindowProcW(h, msg, wp, lp) };
                }
                return 0;
            }
            WM_SETFOCUS | WM_KILLFOCUS | WM_UPDATEUISTATE => {
                let result = unsafe { DefSubclassProc(h, msg, wp, lp) };
                invalidate(h);
                return result;
            }
            WM_KEYDOWN
                if matches!(
                    wp as u16,
                    VK_UP | VK_DOWN | VK_HOME | VK_END | VK_PRIOR | VK_NEXT
                ) =>
            {
                ui.focus_cues(true);
                return ui.change_selection(|| unsafe { DefSubclassProc(h, msg, wp, lp) });
            }
            _ => {}
        }
    }
    unsafe { DefSubclassProc(h, msg, wp, lp) }
}

unsafe extern "system" fn button_proc(
    h: HWND,
    msg: u32,
    wp: WPARAM,
    lp: LPARAM,
    id: usize,
    _: usize,
) -> LRESULT {
    unsafe {
        if let Some(ui) = current() {
            match msg {
                WM_MOUSEMOVE if ui.hot.get() != id as u32 => {
                    ui.set_hot(id as u32);
                    let mut track = TRACKMOUSEEVENT {
                        cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
                        dwFlags: TME_LEAVE,
                        hwndTrack: h,
                        dwHoverTime: 0,
                    };
                    TrackMouseEvent(&mut track);
                    invalidate(h);
                }
                WM_MOUSELEAVE | WM_ENABLE | WM_SHOWWINDOW if msg == WM_MOUSELEAVE || wp == 0 => {
                    if ui.hot.get() == id as u32 {
                        ui.set_hot(0);
                    }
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

unsafe fn copy_text(dst: *mut u16, cap: i32, text: &str) {
    if dst.is_null() || cap <= 0 {
        return;
    }
    let buf = unsafe { std::slice::from_raw_parts_mut(dst, cap as usize) };
    let mut n = 0;
    for ch in text.chars() {
        if n + ch.len_utf16() >= buf.len() {
            break;
        }
        n += ch.encode_utf16(&mut buf[n..]).len();
    }
    buf[n] = 0;
}

unsafe fn notification(ui: &Ui, lp: LPARAM) -> LRESULT {
    if lp == 0 {
        return 0;
    }
    // The common controls message defines the concrete NMHDR type and buffer lifetimes.
    unsafe {
        let hdr = &*(lp as *const NMHDR);
        if hdr.hwndFrom != ui.list {
            return 0;
        }
        match hdr.code {
            NM_CUSTOMDRAW => {
                let draw = &(*(lp as *const NMLVCUSTOMDRAW)).nmcd;
                match draw.dwDrawStage {
                    CDDS_PREPAINT => return CDRF_NOTIFYITEMDRAW as isize,
                    CDDS_ITEMPREPAINT => {
                        ui.draw_row(draw);
                        return CDRF_SKIPDEFAULT as isize;
                    }
                    _ => {}
                }
            }
            LVN_GETDISPINFOW => {
                let info = &mut (*(lp as *mut NMLVDISPINFOW)).item;
                if info.mask & LVIF_TEXT != 0 {
                    let model = ui.model.borrow();
                    if let (Some(item), Some(&col)) = (
                        model.row(info.iItem as usize),
                        COLUMNS.get(info.iSubItem as usize),
                    ) {
                        copy_text(info.pszText, info.cchTextMax, item.field(col));
                    }
                }
            }
            LVN_GETINFOTIPW => {
                let tip = &mut *(lp as *mut NMLVGETINFOTIPW);
                if let Some(item) = ui.model.borrow().row(tip.iItem as usize) {
                    let d = &item.data;
                    copy_text(
                        tip.pszText,
                        tip.cchTextMax,
                        &format!(
                            "{}\n{}  ·  {}  ·  {}",
                            d.name,
                            catalog::known(&d.publisher),
                            catalog::known(&d.version),
                            d.scope()
                        ),
                    );
                }
            }
            LVN_ITEMCHANGED | LVN_ODSTATECHANGED if !ui.syncing.get() => ui.actions(),
            _ => {}
        }
    }
    0
}

unsafe extern "system" fn window_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    unsafe {
        let Some(ui) = current().filter(|u| u.hwnd == hwnd) else {
            return DefWindowProcW(hwnd, msg, wp, lp);
        };
        match msg {
            WM_PAINT => {
                let mut ps = PAINTSTRUCT::default();
                let dc = BeginPaint(hwnd, &mut ps);
                ui.draw_background(dc);
                EndPaint(hwnd, &ps);
                0
            }
            WM_PRINTCLIENT => {
                ui.draw_background(wp as HDC);
                0
            }
            WM_ERASEBKGND => 1,
            WM_CTLCOLOREDIT => theme::field(wp as HDC, WHITE),
            WM_CTLCOLORSTATIC if lp as HWND == ui.sidebar.text.get() => {
                let brush = theme::field(wp as HDC, PALE);
                SetTextColor(wp as HDC, Ink::blend(PALE, TEXT, ui.motion.paths()).0);
                brush
            }
            WM_CTLCOLORLISTBOX if lp as HWND == ui.sidebar.list.get() => {
                theme::field(wp as HDC, WHITE)
            }
            WM_SETTINGCHANGE => {
                if ui.preference.get().is_none() {
                    ui.apply_theme();
                }
                ui.configure_motion(ui.motion_preference.get());
                0
            }
            WM_SIZE => {
                ui.placement.resized(wp as u32);
                if wp as u32 != SIZE_MINIMIZED {
                    ui.resize()
                }
                0
            }
            WM_GETMINMAXINFO => {
                let info = &mut *(lp as *mut MINMAXINFO);
                info.ptMinTrackSize = minimum_frame_size(ui.scale.get());
                0
            }
            WM_DPICHANGED => {
                let top = ui.top_row();
                ui.scale_controls(Scale((wp & 65535) as u32));
                place(hwnd, *(lp as *const RECT));
                ui.relayout();
                if let Some(row) = top {
                    ui.scroll_to_top(row);
                }
                0
            }
            WM_LBUTTONDOWN | WM_LBUTTONDBLCLK
                if PtInRect(&ui.layout.get().search, mouse_point(lp)) != 0 =>
            {
                SetFocus(ui.edit);
                0
            }
            WM_DRAWITEM if lp != 0 => {
                let draw = &*(lp as *const DRAWITEMSTRUCT);
                if draw.CtlType == ODT_BUTTON {
                    ui.draw_button(draw);
                    1
                } else if draw.CtlID == PATH_LIST {
                    ui.draw_path(draw);
                    1
                } else {
                    0
                }
            }
            WM_NOTIFY => notification(&ui, lp),
            WM_COMMAND => {
                let id = (wp & 65535) as u32;
                let notification = (wp >> 16) as u32;
                if id == EDIT {
                    match notification {
                        EN_CHANGE => ui.query_changed(),
                        EN_KILLFOCUS | EN_SETFOCUS => invalidate(hwnd),
                        _ => {}
                    }
                } else if id == PATH_LIST && notification == LBN_SELCHANGE {
                    ui.path_selected();
                } else if notification == BN_CLICKED
                    || notification == BN_DBLCLK
                        && matches!(id, SELECT_ALL | PATHS | THEME | FIRST_COL..=LAST_COL)
                {
                    ui.handle_command(id);
                }
                0
            }
            WM_CONTEXTMENU if wp as HWND == ui.list => {
                ui.context_menu(lp);
                0
            }
            WM_DROPFILES => {
                let path = review::dropped_path(wp);
                if ui.idle() && IsWindowEnabled(hwnd) != 0 {
                    ui.open_lookup(Some(path));
                }
                0
            }
            DATA_READY => {
                ui.dispatch();
                0
            }
            WM_TIMER if wp == 7 => {
                KillTimer(hwnd, 7);
                ui.refresh();
                0
            }
            WM_TIMER if wp == motion::TIMER => {
                ui.advance_motion();
                0
            }
            WM_TIMER if wp == preview::TIMER => {
                ui.start_preview();
                0
            }
            WM_TIMER if wp == updates::TIMER => {
                KillTimer(hwnd, updates::TIMER);
                ui.background_update();
                0
            }
            WM_CLOSE if ui.applying.get() || ui.confirming.get() => 0,
            WM_CLOSE if ui.running.get() && ui.queue.borrow().can_stop() => {
                ui.stop_queue();
                0
            }
            WM_ENDSESSION if wp != 0 => {
                ui.placement.save(hwnd);
                DefWindowProcW(hwnd, msg, wp, lp)
            }
            WM_DESTROY => {
                ui.analysis.cancel();
                ui.placement.save(hwnd);
                ui.sidebar.cancel(hwnd);
                ui.generation.fetch_add(1, Ordering::Relaxed);
                CURRENT.with(|slot| {
                    slot.borrow_mut().take();
                });
                PostQuitMessage(0);
                0
            }
            _ => DefWindowProcW(hwnd, msg, wp, lp),
        }
    }
}

impl Ui {
    /// Exercise the very first WM_PAINT drawing path even when the health check has no visible window.
    fn check_frame(&self) -> Result<(), String> {
        let bounds = client(self.hwnd);
        unsafe {
            let window = GetDC(self.hwnd);
            if window.is_null() {
                return Err("无法取得窗口绘图设备".into());
            }
            let dc = CreateCompatibleDC(window);
            let bmp = CreateCompatibleBitmap(window, bounds.right, bounds.bottom);
            ReleaseDC(self.hwnd, window);
            if dc.is_null() || bmp.is_null() {
                if !dc.is_null() {
                    DeleteDC(dc);
                }
                if !bmp.is_null() {
                    DeleteObject(bmp);
                }
                return Err("无法创建自检画布".into());
            }
            let old = SelectObject(dc, bmp);
            let valid = !old.is_null() && old as isize != -1;
            if valid {
                send(self.hwnd, WM_PRINTCLIENT, dc as usize, PRF_CLIENT as isize);
                if !self.model.borrow().visible.is_empty() {
                    send(
                        self.list,
                        WM_PRINT,
                        dc as usize,
                        (PRF_CLIENT | PRF_ERASEBKGND) as isize,
                    );
                }
                GdiFlush();
                SelectObject(dc, old);
            }
            DeleteObject(bmp);
            DeleteDC(dc);
            if !valid {
                return Err("无法初始化自检画布".into());
            }
        }
        Ok(())
    }
}

/// A no-write health check for a single-file build. No user-supplied command can be run.
pub fn check() -> Result<(), String> {
    let ui = Ui::new()?;
    let result = (|| {
        ui.scanning.set(true);
        ui.check_frame()?;
        let snapshot = registry::enumerate();
        ui.scanning.set(false);
        if snapshot.items.is_empty() && snapshot.skipped > 0 {
            Err("无法访问卸载记录".to_owned())
        } else {
            ui.update_model(|m| m.replace(snapshot.items), false);
            let count = send(ui.list, LVM_GETITEMCOUNT, 0, 0);
            if ui.logo.get().is_null()
                || ui.rows.get() == 0
                || count as usize != ui.model.borrow().visible.len()
                || ui.selected().is_some()
            {
                Err("窗口资源或软件列表初始化失败".to_owned())
            } else {
                ui.check_frame()
            }
        }
    })();
    unsafe {
        DestroyWindow(ui.hwnd);
    }
    result
}

pub fn run() -> Result<(), String> {
    let Some(access) = access::Access::startup() else {
        return Ok(());
    };
    let ui = Ui::with_access(access, Some(crate::local::KEY))?;
    let show = ui.placement.show_command();
    ui.refresh();
    unsafe {
        ShowWindow(ui.hwnd, show);
        // A launcher (including the elevation helper) can override the first show.
        if show == SW_SHOWMAXIMIZED && IsZoomed(ui.hwnd) == 0 && IsWindowVisible(ui.hwnd) != 0 {
            ShowWindow(ui.hwnd, SW_SHOWMAXIMIZED);
        }
        UpdateWindow(ui.hwnd);
        let mut msg = MSG::default();
        loop {
            match GetMessageW(&mut msg, null_mut(), 0, 0) {
                -1 => return Err(std::io::Error::last_os_error().to_string()),
                0 => break,
                _ => {
                    if !ui.shortcut(&msg) {
                        TranslateMessage(&msg);
                        DispatchMessageW(&msg);
                    }
                }
            }
        }
    }
    Ok(())
}
