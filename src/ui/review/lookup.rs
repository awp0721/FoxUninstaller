//! A read-only, repeatable path lookup. A single worker owns no HWND or row
//! pointers. Editing the input immediately invalidates both navigation buttons.
use super::*;
use crate::{
    cleanup::lookup::{self, Found, Isolation, Kind, Report},
    ui::comparison::field,
};
use std::{fmt::Write, thread};
use windows_sys::Win32::{
    System::Registry::KEY_WOW64_32KEY,
    UI::Shell::{DragAcceptFiles, DragFinish, DragQueryFileW, HDROP},
};

mod space;
#[cfg(test)]
mod tests;

pub(super) const INPUT: u32 = 308;
pub(super) const SEARCH: u32 = 309;
pub(super) const MEASURE: u32 = 310;
pub(super) const LOOKUP_READY: u32 = WM_APP + 2;
const PROMPT: &str = "拖入一个文件、快捷方式或文件夹，也可粘贴完整路径后按 Enter";
type Input = Result<String, &'static str>;
type Answer = (u64, Result<Found, &'static str>);
enum Request {
    Search(String),
    Measure(Box<cleanup::Record>),
}

#[derive(Clone)]
pub(super) enum Route {
    App(Source),
    Recovery(Box<cleanup::Record>),
    Receipt(Arc<receipts::Receipt>),
}

pub(in crate::ui) fn dropped_path(wp: WPARAM) -> Input {
    let handle = wp as HDROP;
    let read = || unsafe {
        if DragQueryFileW(handle, u32::MAX, null_mut(), 0) != 1 {
            return Err("一次只能反查一个位置，请单独拖入一个文件、快捷方式或文件夹。");
        }
        let n = DragQueryFileW(handle, 0, null_mut(), 0);
        if n == 0 || n as usize > lookup::MAX_PATH_UNITS {
            return Err("无法读取完整路径，请检查路径长度。");
        }
        let mut path = vec![0; n as usize + 1];
        if DragQueryFileW(handle, 0, path.as_mut_ptr(), n + 1) != n {
            return Err("未能完整读取拖入的路径，请重试。");
        }
        String::from_utf16(&path[..n as usize]).map_err(|_| "路径包含无法识别的字符。")
    };
    let result = read();
    unsafe {
        DragFinish(handle);
    }
    result
}

fn guidance() -> Vec<Row> {
    vec![Row::info(
        "这个文件和谁有关？".into(),
        "用法\n从路径找到相关软件\n把一个文件或文件夹拖到这里，或在上方粘贴路径。可以连续查询，也可以直接把文件拖进主窗口。\n\n卸载狐会比对软件登记的安装目录、卸载器和图标路径。如果记录过安装清单，还会核对当时的安装目录。\n\n卸载后还留着文件？已有回执能帮你查到当时为什么保留或跳过了这个目录。\n\n反查不会运行文件、启动卸载器或保存查询历史。".into(),
    ),Row::info(
        "如何判断关联".into(),
        "提示\n区分登记与线索\n文件引用　软件登记中直接引用了这个文件。\n\n目录内　路径位于登记的安装目录下，可能与多个软件有关。\n\n同名线索　常用目录下的文件夹与软件同名，仍需核对。\n\n旧清单　记录时存在这项关联，当前状态需要另行确认。\n\n路径匹配无法证明文件归属。未匹配到软件也不代表可以删除。".into(),
    ), Row::info(
        "查找隔离前的位置".into(),
        "恢复\n核对 .FoxUndo- 文件夹\n看到 .FoxUndo- 开头的文件夹时，可以把整个文件夹拖进来。卸载狐会核对恢复清单、实际位置和目录标识。\n\n核对成功后，可以查看原软件、隔离时间和原路径，或只打开对应的恢复项。\n\n如果原位置已有新内容，恢复中心不会覆盖它。".into(),
    )]
}

fn isolated(item: Isolation) -> (String, Vec<Row>) {
    let state = match item.occupied {
        Some(true) => "原位置已有内容，恢复会遇到冲突。卸载狐不会覆盖现有内容。",
        Some(false) => "原位置当前空闲。恢复中心执行操作前会再次核对。",
        None => "暂时无法确认原位置是否空闲。请先核对目录和访问权限。",
    };
    let name = field(item.name());
    let detail = format!(
        "已核验\n隔离于 {}\n{state}\n\n原位置\n{}\n\n当前隔离目录\n{}\n\n原软件　　{name}\n隔离时间　{}\n\n已核对当前账户的恢复清单、目录位置和目录标识。隔离项仍占磁盘空间，请在恢复中心处理。",
        item.date(),
        item.record.detail(),
        item.folder.display(),
        item.date(),
    );
    let row = Row {
        route: Some(Route::Recovery(Box::new(item.record))),
        ..Row::change(name, detail, true)
    };
    ("已找到对应的隔离项".into(), vec![row])
}

fn historical_receipt(hit: lookup::ReceiptHit, target: &str) -> Row {
    let receipt = hit.receipt;
    let brief = match hit.lines.as_slice() {
        [i] => receipt.lines[*i].state.label().to_owned(),
        lines => format!("{} 条明细", lines.len()),
    };
    let name = field(&receipt.title);
    let mut detail = format!(
        "卸载回执\n{brief}   ·   {}\n{}　·　{}\n",
        receipt.date,
        receipt.kind.label(),
        receipt.date
    );
    for i in hit.lines {
        let line = &receipt.lines[i];
        let _ = writeln!(
            detail,
            "\n【{}】 {}",
            line.state.label(),
            field(&line.label)
        );
        for part in line.detail.lines() {
            let _ = writeln!(detail, "{}", field(part));
        }
    }
    let _ = write!(
        detail,
        "\n{target}\n\n回执只记录当时的处理结果。这个位置可能已被重新使用，不能据此判断当前文件的归属或能否删除。"
    );
    Row {
        route: Some(Route::Receipt(Arc::new(receipt))),
        ..Row::change(name, detail, true)
    }
}

fn render(report: Report) -> (String, Vec<Row>) {
    let total = report.hits.len();
    let past = report
        .hits
        .iter()
        .filter(|h| h.kind() == Kind::Previous)
        .count();
    let current = total - past;
    let mut summary = format!("当前列表 {current} 项");
    let baseline = match &report.baseline {
        Ok(Some(stamp)) => {
            let _ = write!(summary, "　·　旧清单 {past} 项");
            format!("安装清单　{stamp}")
        }
        Ok(None) => "未记录安装清单。".into(),
        Err(_) => {
            summary.push_str("　·　旧清单不可读");
            "未能读取安装清单。".into()
        }
    };
    let history = match report.history {
        Ok(hits) => {
            if !hits.is_empty() {
                let _ = write!(summary, "　·　回执 {} 份", hits.len());
            }
            hits
        }
        Err(()) => {
            summary.push_str("　·　回执不可读");
            Vec::new()
        }
    };
    if report.skipped > 0 {
        let _ = write!(summary, "　·　跳过 {} 项", report.skipped);
    }
    let target = if let Some(link) = &report.shortcut {
        format!("快捷方式中记录的目标\n{}\n\n快捷方式\n{link}", report.path)
    } else {
        format!("查询路径\n{}", report.path)
    };
    if total == 0 && history.is_empty() {
        return (
            summary,
            vec![Row::info(
                "未找到关联软件".into(),
                format!(
                    "无匹配\n仍需核对，不能据此删除\n{target}\n\n{baseline}\n\n请检查路径，或在主窗口按 F5 刷新后再查。绿色软件和部分安装器没有登记目录。\n\n未找到匹配不代表这个位置可以安全删除。"
                ),
            )],
        );
    }
    let mut rows = Vec::with_capacity(total + history.len());
    for hit in report.hits {
        let badge = match hit.kind() {
            Kind::File => "文件引用",
            Kind::Install => "安装位置",
            Kind::Inside => "目录内",
            Kind::Contains => "包含登记",
            Kind::Neighbor => "同目录",
            Kind::Name => "同名线索",
            Kind::Previous => "旧清单",
        };
        let scope = if hit.user {
            "当前用户"
        } else {
            "所有用户"
        };
        let arch = if hit.view == KEY_WOW64_32KEY { 32 } else { 64 };
        let name = field(&hit.name);
        let publisher = field(&hit.publisher);
        let version = field(&hit.version);
        let brief = if hit.current.is_none() && hit.kind() != Kind::Previous {
            format!("只读组件   ·   {publisher}   ·   {version}")
        } else {
            format!("{publisher}   ·   {version}   ·   {scope}")
        };
        let mut detail = format!("{badge}\n{brief}\n");
        if hit.kind() == Kind::Previous {
            let _ = writeln!(
                detail,
                "{baseline}\n这是当时的登记，软件可能已移除、迁移或更换登记。仅供核对。\n"
            );
        } else if hit.current.is_none() {
            detail.push_str("系统组件或不可移除的登记，仅供核对。\n\n");
        } else if current > 1 {
            let _ = writeln!(
                detail,
                "当前列表有 {current} 项关联，请逐项核对，可能涉及共用目录。\n"
            );
        }
        let mut shown = false;
        for item in &hit.evidence {
            shown |= item.path.eq_ignore_ascii_case(&report.path);
            let _ = writeln!(detail, "{}\n{}\n", item.reason, field(&item.path));
        }
        if !shown || report.shortcut.is_some() {
            let _ = writeln!(detail, "{target}\n");
        }
        let _ = writeln!(
            detail,
            "软件名称　{name}\n发布者　　{publisher}\n版本　　　{version}\n安装范围　{scope}  ·  {arch} 位登记"
        );
        if hit.kind() != Kind::Previous {
            let _ = write!(detail, "\n{baseline}");
        }
        detail.push_str("\n\n路径关联无法证明文件归属。请核对后再决定如何处理。");
        let locatable = hit.current.is_some();
        rows.push(Row {
            route: hit.current.map(Route::App),
            ..Row::change(name, detail, locatable)
        });
    }
    rows.extend(
        history
            .into_iter()
            .map(|hit| historical_receipt(hit, &target)),
    );
    (summary, rows)
}

pub(super) struct Panel {
    apps: Arc<Vec<Entry>>,
    history: receipts::Store,
    skipped: usize,
    caption: RefCell<String>,
    showing_guide: Cell<bool>,
    pub(super) focus: Cell<Option<usize>>,
    version: Arc<AtomicU64>,
    worker: RefCell<Option<Sender<(u64, Request)>>>,
    answers: (Sender<Answer>, Receiver<Answer>),
}

impl Drop for Panel {
    fn drop(&mut self) {
        self.version.fetch_add(1, Ordering::Relaxed);
    }
}

impl Panel {
    pub(super) fn new(ui: Option<&Ui>) -> Self {
        Self {
            apps: ui.map(Ui::catalog_snapshot).unwrap_or_default(),
            history: ui.map(|ui| ui.history.clone()).unwrap_or_default(),
            skipped: ui.map_or(0, |ui| ui.skipped.get()),
            caption: RefCell::new(PROMPT.into()),
            showing_guide: Cell::new(true),
            focus: Cell::new(None),
            version: Arc::default(),
            worker: RefCell::default(),
            answers: mpsc::channel(),
        }
    }

    fn submit(&self, hwnd: HWND, request: Request) -> bool {
        let id = self.version.fetch_add(1, Ordering::Relaxed) + 1;
        let mut worker = self.worker.borrow_mut();
        if worker.is_none() {
            let (tx, rx) = mpsc::channel::<(u64, Request)>();
            let answers = self.answers.0.clone();
            let version = self.version.clone();
            let apps = self.apps.clone();
            let history = self.history.clone();
            let skipped = self.skipped;
            let window = hwnd as isize;
            if thread::Builder::new()
                .name("path-lookup".into())
                .spawn(move || {
                    while let Ok(request) = rx.recv() {
                        let (id, request) = rx.try_iter().last().unwrap_or(request);
                        let cancelled = || version.load(Ordering::Relaxed) != id;
                        if cancelled() {
                            continue;
                        }
                        let answer = match request {
                            Request::Search(path) => {
                                lookup::search(&path, &apps, skipped, &history, &cancelled)
                            }
                            Request::Measure(record) => lookup::measure(&record, &cancelled),
                        };
                        if !cancelled()
                            && (answers.send((id, answer)).is_err()
                                || unsafe { PostMessageW(window as HWND, LOOKUP_READY, 0, 0) } == 0)
                        {
                            return;
                        }
                    }
                })
                .is_err()
            {
                return false;
            }
            *worker = Some(tx);
        }
        worker
            .as_ref()
            .is_some_and(|tx| tx.send((id, request)).is_ok())
    }
}

impl Dialog {
    pub(super) fn prepare_lookup(&self) {
        unsafe {
            DragAcceptFiles(self.hwnd, 1);
        }
        let input = self.get(INPUT);
        send(input, EM_SETLIMITTEXT, lookup::MAX_PATH_UNITS + 1, 0);
        send(
            input,
            EM_SETCUEBANNER,
            1,
            if theme::dark() {
                w!("")
            } else {
                w!("粘贴完整路径，或把文件拖到这里")
            } as isize,
        );
        unsafe {
            SetWindowSubclass(input, Some(search_proc), INPUT as usize, 0);
            EnableWindow(self.get(SEARCH), 0);
        }
    }

    fn query_box(&self, r: RECT) -> RECT {
        let p = |n| self.scale.get().px(n);
        rect(p(21), p(48), r.right - p(136), p(36))
    }

    pub(super) fn focus_lookup_input(&self, lp: LPARAM) -> bool {
        let area = self.query_box(client(self.hwnd));
        unsafe {
            if PtInRect(&area, mouse_point(lp)) == 0 {
                return false;
            }
            SetFocus(self.get(INPUT));
        }
        true
    }

    pub(super) fn layout_query(&self, r: RECT) {
        let p = |n| self.scale.get().px(n);
        let area = self.query_box(r);
        let mut edit = inset(area, p(11), p(7));
        edit.left += p(21);
        place(self.get(INPUT), edit);
        place(
            self.get(SEARCH),
            rect(
                area.right + p(9),
                area.top,
                r.right - area.right - p(30),
                area.bottom - area.top,
            ),
        );
    }

    pub(super) fn draw_query(&self, c: &Canvas, f: &Fonts, r: RECT) {
        let p = |n| self.scale.get().px(n);
        let panel = self.lookup.as_ref().unwrap();
        c.text(
            &self.title,
            rect(p(22), p(10), p(99), p(31)),
            &f.heading,
            TEXT,
            DT_LEFT,
        );
        c.text(
            &panel.caption.borrow(),
            rect(p(121), p(12), r.right - p(143), p(30)),
            &f.regular,
            SOFT,
            DT_RIGHT,
        );
        let area = self.query_box(r);
        let focused = unsafe { GetFocus() } == self.get(INPUT);
        c.round(area, p(12), WHITE, if focused { ACCENT } else { LINE });
        c.text(
            "\u{e721}",
            rect(area.left + p(5), area.top, p(25), area.bottom - area.top),
            &f.mini,
            MUTED,
            DT_CENTER,
        );
    }

    pub(super) fn lookup_key(&self, vk: u16, focus: HWND, ctrl: bool) -> bool {
        let input = self.get(INPUT);
        match vk {
            VK_L | VK_F if ctrl => {
                unsafe {
                    SetFocus(input);
                }
                send(input, EM_SETSEL, 0, -1);
            }
            VK_A if ctrl && focus == input => {
                send(input, EM_SETSEL, 0, -1);
            }
            VK_RETURN if focus == input || focus == self.get(SEARCH) => self.search_path(),
            VK_DOWN if focus == input => unsafe {
                SetFocus(self.get(ROWS));
            },
            _ => return false,
        }
        true
    }

    fn replace_lookup(&self, caption: String, rows: Vec<Row>) {
        let panel = self.lookup.as_ref().unwrap();
        panel.showing_guide.set(false);
        panel.focus.set(None);
        panel.caption.replace(caption);
        let list = self.get(ROWS);
        send(list, LB_RESETCONTENT, 0, 0);
        self.rows.replace(rows);
        if self.fill_list().is_err() {
            self.rows.borrow_mut().clear();
            send(list, LB_RESETCONTENT, 0, 0);
            unsafe {
                SetWindowTextW(self.get(INFO), w!("无法显示完整结果，请关闭后再试。"));
            }
            self.update_buttons();
        }
        invalidate(self.hwnd);
    }

    fn lookup_error(&self, why: &str) {
        self.lookup
            .as_ref()
            .unwrap()
            .version
            .fetch_add(1, Ordering::Relaxed);
        self.replace_lookup(
            "请检查输入".into(),
            vec![Row::info(
                "未能反查路径".into(),
                format!("需核对\n请重新拖入或粘贴路径\n{why}\n\n本次没有运行任何文件，也没有改动软件登记。"),
            )],
        );
    }

    pub(super) fn input_changed(&self) {
        let panel = self.lookup.as_ref().unwrap();
        panel.version.fetch_add(1, Ordering::Relaxed);
        let on = unsafe { GetWindowTextLengthW(self.get(INPUT)) } > 0;
        unsafe {
            EnableWindow(self.get(SEARCH), on as i32);
        }
        invalidate(self.get(SEARCH));
        if !panel.showing_guide.get() {
            self.replace_lookup(PROMPT.into(), guidance());
            panel.showing_guide.set(true);
        }
    }

    pub(super) fn lookup_input(&self, value: Input) {
        let input = self.get(INPUT);
        // A drop starts a new query. Don't leave Enter on the old result's
        // action or take focus from another window during dialog creation.
        unsafe {
            if IsChild(self.hwnd, GetFocus()) != 0 {
                SetFocus(input);
            }
        }
        match value {
            Ok(path) => {
                if unsafe { SetWindowTextW(input, wide(&path).as_ptr()) } == 0 {
                    self.lookup_error("未能完整读取路径。");
                    return;
                }
                send(input, EM_SETSEL, 0, -1);
                self.search_path();
            }
            Err(why) => {
                unsafe {
                    SetWindowTextW(input, w!(""));
                }
                self.lookup_error(why);
            }
        }
    }

    pub(super) fn search_path(&self) {
        let input = self.get(INPUT);
        let n = unsafe { GetWindowTextLengthW(input) }.max(0) as usize;
        if n == 0 {
            return;
        }
        if n > lookup::MAX_PATH_UNITS {
            self.lookup_error("路径过长，请缩短后重试。");
            return;
        }
        let mut buf = vec![0u16; n + 1];
        let read = unsafe { GetWindowTextW(input, buf.as_mut_ptr(), buf.len() as i32) };
        if read as usize != n {
            self.lookup_error("未能完整读取路径。");
            return;
        }
        let Ok(path) = String::from_utf16(&buf[..n]) else {
            self.lookup_error("路径包含无法识别的字符。");
            return;
        };
        self.replace_lookup(
            "正在比对路径…".into(),
            vec![Row::info(
                "正在反查".into(),
                "只读\n正在核对登记、安装清单和回执\n可以继续输入其他路径。".into(),
            )],
        );
        if !self
            .lookup
            .as_ref()
            .unwrap()
            .submit(self.hwnd, Request::Search(path))
        {
            self.lookup_error("无法启动后台查询，请重新打开路径反查。");
        }
    }

    pub(super) fn receive_lookup(&self) {
        let panel = self.lookup.as_ref().unwrap();
        while let Ok((id, answer)) = panel.answers.1.try_recv() {
            if id != panel.version.load(Ordering::Relaxed) {
                continue;
            }
            match answer {
                Ok(Found::Measured(item, size)) => self.show_space(*item, size),
                Err(why) if self.view == View::Recovery => self.measure_error(why),
                Ok(Found::Apps(report)) => {
                    let (caption, rows) = render(report);
                    self.replace_lookup(caption, rows);
                }
                Ok(Found::Isolated(item)) => {
                    let (caption, rows) = isolated(*item);
                    self.replace_lookup(caption, rows);
                }
                Err(why) => self.lookup_error(why),
            }
        }
    }

    pub(super) fn is_isolation(&self) -> bool {
        self.view == View::Lookup
            && self
                .rows
                .borrow()
                .first()
                .is_some_and(|row| matches!(row.route, Some(Route::Recovery(_))))
    }

    pub(super) fn is_receipt_hit(&self) -> bool {
        self.view == View::Lookup
            && self
                .change_target()
                .is_some_and(|i| matches!(self.rows.borrow()[i].route, Some(Route::Receipt(_))))
    }

    pub(super) fn can_preflight(&self) -> bool {
        self.change_target()
            .is_some_and(|i| matches!(self.rows.borrow()[i].route, Some(Route::App(_))))
    }

    pub(super) fn link_text(&self) -> &'static str {
        if self.is_isolation() {
            "打开恢复中心"
        } else if self.is_receipt_hit() {
            "查看卸载回执"
        } else {
            self.view.link_label().unwrap_or_default()
        }
    }

    fn lookup_choice(&self) -> Option<(Route, bool)> {
        if !matches!(self.result.get(), ACCEPT | LOCATE) {
            return None;
        }
        let index = self.change_target()?;
        let route = self.rows.borrow().get(index)?.route.clone()?;
        Some((route, self.result.get() == ACCEPT))
    }
}

impl Ui {
    pub(in crate::ui) fn looks_like_path(text: &str) -> bool {
        let q = text.trim_start().trim_start_matches('"');
        q.starts_with(r"\\")
            || matches!(q.as_bytes(), [letter, b':', b'\\' | b'/', ..] if letter.is_ascii_alphabetic())
    }

    pub(in crate::ui) fn query_path(&self) -> Option<String> {
        let model = self.model.borrow();
        Self::looks_like_path(&model.query).then(|| model.query.clone())
    }

    pub(in crate::ui) fn open_lookup(&self, initial: Option<Input>) {
        if !self.idle() {
            return;
        }
        self.confirming.set(true);
        self.actions();
        let action = match Dialog::create(
            self,
            "路径反查",
            "",
            guidance(),
            Some("卸载预检"),
            View::Lookup,
        ) {
            Ok(d) => {
                if let Some(input) = initial {
                    d.lookup_input(input);
                }
                d.run(self.hwnd);
                d.lookup_choice()
            }
            Err(error) => {
                native::notice(self.hwnd, "无法打开路径反查", &error, true);
                None
            }
        };
        self.confirming.set(false);
        self.actions();
        match action {
            Some((Route::Recovery(record), false)) => self.open_isolation(*record),
            Some((Route::Receipt(receipt), false)) => self.open_recorded_receipt(receipt),
            Some((Route::App(source), preflight)) => {
                self.locate_app(&source);
                if preflight
                    && self
                        .entry()
                        .is_some_and(|e| e.source == source && !e.component)
                {
                    self.handle_command(SCAN);
                }
            }
            _ => {}
        }
    }
}
