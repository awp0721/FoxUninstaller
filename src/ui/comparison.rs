//! The report is tied to one fresh registry scan. Navigation uses the current
//! registration's identity, never a path or command from the saved baseline.
use super::*;
use compare::{App, Kind, Report};
use std::collections::HashMap;
use windows_sys::Win32::System::Registry::KEY_WOW64_32KEY;

pub(super) fn field(s: &str) -> String {
    catalog::known(s).replace(
        |c: char| c.is_control() || matches!(c,'\u{202a}'..='\u{202e}'|'\u{2066}'..='\u{2069}'),
        " ",
    )
}

fn describe(old: Option<&App>, current: Option<&App>) -> String {
    let app = current.or(old).expect("a change always has a registration");
    let mut detail = String::new();
    for (label, get) in [
        ("软件名称", (|a: &App| field(&a.name)) as fn(&App) -> String),
        ("发布者", |a| field(&a.publisher)),
        ("版本", |a| field(&a.version)),
        ("登记大小", |a| catalog::size(a.kib)),
        ("登记日期", |a| field(&a.date)),
        ("安装目录", |a| field(&a.location)),
    ] {
        let value = get(app);
        if let (Some(previous), Some(_)) = (old, current) {
            let prior = get(previous);
            if prior != value {
                detail.push_str(&format!("{label}\n{prior}  →  {value}\n\n"));
            } else if label == "登记大小" && previous.kib != app.kib {
                detail.push_str(&format!(
                    "{label}\n{} KB  →  {} KB\n\n",
                    previous.kib.unwrap_or(0),
                    app.kib.unwrap_or(0)
                ));
            }
        }
    }
    if !detail.is_empty() {
        detail.insert_str(0, "记录时  →  本次读取\n\n");
    }
    if let (Some(a), Some(b)) = (old, current)
        && a.source.key.to_lowercase() != b.source.key.to_lowercase()
    {
        detail.push_str("登记键已更换。名称、发布者和安装目录在两份清单中唯一匹配，可能是同一软件换了版本。\n\n");
    }
    let scope = if app.source.user {
        "当前用户"
    } else {
        "所有用户"
    };
    let view = if app.source.view == KEY_WOW64_32KEY {
        32
    } else {
        64
    };
    let time = if current.is_some() {
        "本次登记信息"
    } else {
        "原登记信息"
    };
    detail.push_str(&format!(
        "{time}\n软件名称　{}\n发布者　　{}\n版本　　　{}\n安装范围　{scope}\n登记视图　{view} 位\n登记大小　{}\n安装日期　{}\n\n安装目录\n{}",
        field(&app.name), field(&app.publisher), field(&app.version), catalog::size(app.kib),
        field(&app.date), field(&app.location)
    ));
    detail
}

fn change_rows(report: &Report) -> Vec<review::Row> {
    let mut grouped: HashMap<String, Vec<usize>> = HashMap::new();
    for c in report.changes.iter().filter(|c| c.kind == Kind::Added) {
        if let Some(j) = c.after {
            let publisher = &report.now.apps[j].publisher;
            if !publisher.is_empty() {
                grouped.entry(publisher.to_lowercase()).or_default().push(j);
            }
        }
    }
    report
        .changes
        .iter()
        .map(|c| {
            let old = c.before.map(|i| &report.before.as_ref().unwrap().apps[i]);
            let now = c.after.map(|i| &report.now.apps[i]);
            let app = now.or(old).unwrap();
            let mut brief = format!("{}   ·   {}", field(&app.publisher), field(&app.version));
            let mut detail = describe(old, now);
            let label = match c.kind {
                Kind::Added => {
                    if let Some(group) = grouped.get(&app.publisher.to_lowercase())
                        && group.len() > 1
                    {
                        let peers = group
                            .iter()
                            .copied()
                            .filter(|&j| Some(j) != c.after)
                            .take(3)
                            .map(|i| field(&report.now.apps[i].name))
                            .collect::<Vec<_>>()
                            .join("、");
                        detail.insert_str(
                            0,
                            &format!(
                                "同期新增的 {} 项登记使用同一发布者名称\n其他软件　{peers}{}\n\n",
                                group.len(),
                                if group.len() > 4 { " 等" } else { "" }
                            ),
                        );
                    }
                    "新增"
                }
                Kind::Updated => {
                    brief = format!(
                        "{}  →  {}",
                        field(&old.unwrap().version),
                        field(&app.version)
                    );
                    "版本变化"
                }
                Kind::Changed => "信息变化",
                Kind::Removed => {
                    detail.insert_str(0, "原卸载登记已不存在。程序文件和个人设置可能仍在。\n\n");
                    "已移除"
                }
            };
            review::Row::change(
                field(&app.name),
                format!("{label}\n{brief}\n{detail}"),
                now.is_some(),
            )
        })
        .collect()
}

pub(super) struct View {
    pub title: String,
    pub hint: String,
    pub rows: Vec<review::Row>,
    pub record: Option<&'static str>,
}

fn view(report: &Report) -> View {
    let count = report.now.apps.len();
    let time = &report.now.time;
    let mut title = "安装对比".to_string();
    let mut rows = change_rows(report);
    let mut hint;
    let record = if report.before.is_some() {
        "重新记录"
    } else {
        "记录当前清单"
    };
    if let Some(old) = &report.before {
        title.push_str(&format!("   ·   {}  →  {}", old.time, time));
        let total = |kind| report.changes.iter().filter(|c| c.kind == kind).count();
        hint = format!(
            "新增 {} 项　版本变化 {} 项　信息变化 {} 项　已移除 {} 项",
            total(Kind::Added),
            total(Kind::Updated),
            total(Kind::Changed),
            total(Kind::Removed)
        );
        if rows.is_empty() {
            let label = if report.unconfirmed > 0 || report.skipped > 0 {
                "未确认变化"
            } else {
                "未见变化"
            };
            rows.push(review::Row::info(
                "软件清单".into(),
                format!("{label}\n本次读取 {count} 项\n上次记录　{} 项\n本次读取　{count} 项\n\n在可核对的桌面软件登记中，未发现新增、移除、版本或信息变化。\n\n完成安装后可再次打开「安装对比」。对比不会覆盖原记录。", old.apps.len()),
            ));
        }
    } else if !report.recordable() {
        hint = "当前清单不完整或为空，暂时无法记录。".into();
        rows.push(review::Row::info(
            "未保存清单".into(),
            format!("请重试\n本次读取 {count} 项\n读取时间　{time}\n\n请等其他软件安装或卸载完成，再按 Ctrl + D 重新读取清单。"),
        ));
    } else {
        hint = format!("当前清单共 {count} 项桌面软件。先记录，完成安装后再看变化。");
        rows.push(review::Row::info(
            "记录安装前的清单".into(),
            format!("第 1 步\n{count} 项桌面软件\n读取时间　{time}\n\n点击「记录当前清单」，再像往常一样安装软件。比较范围包括当前用户和所有用户的桌面软件，不受搜索和筛选影响。\n\n仅保存登记标识、软件名称、发布者、版本、大小、日期和安装目录。清单由当前 Windows 账户加密保存在本机，可从右上角菜单清除。"),
        ));
        rows.push(review::Row::info(
            "安装后查看变化".into(),
            "第 2 步\n按 F5 或 Ctrl + D\n完成安装后按 F5，查看哪些软件是新出现的，哪些版本或登记信息有变化。\n\n重启后，点击「安装对比」或按 Ctrl + D 仍可使用这份记录。\n\n可在主列表中定位对应的软件，再查看详情或进行卸载预检。同期变化可能来自其他程序。".into(),
        ));
    }
    if report.skipped > 0 || report.unconfirmed > 0 {
        hint.push_str(&format!(
            "\n跳过 {} 项，另有 {} 项无法确认移除。本次不能保存，请稍后重试。",
            report.skipped, report.unconfirmed
        ));
    } else if count == 0 {
        hint.push_str("\n清单为空，请检查登记信息后重试。");
    } else if report.before.is_some() {
        hint.push_str("\n这些变化发生在两次读取之间，可能来自不同程序。");
    } else {
        hint.push_str("\n只在你点击记录后保存一份清单。关闭程序或重启后仍可对比。");
    }
    View {
        title,
        hint,
        rows,
        record: report.recordable().then_some(record),
    }
}

impl Ui {
    pub(super) fn show_comparison(&self, result: Result<Box<Report>, String>) {
        self.compare_next.set(false);
        invalidate(self.button(COMPARE));
        let report = match result {
            Ok(report) => report,
            Err(e) => {
                native::notice(
                    self.hwnd,
                    "无法读取安装对比记录",
                    &format!("{e}\n\n如需重新开始，可在右上角菜单中清除安装对比记录。"),
                    true,
                );
                return;
            }
        };
        let v = view(&report);
        match self.change_review(&v.title, &v.hint, v.rows, v.record) {
            Some(review::ChangeAction::Locate(index)) => {
                if let Some(app) = report.current_app(index) {
                    self.locate_app(&app.source);
                }
            }
            Some(review::ChangeAction::Record) if report.recordable() => {
                if let Some(old) = &report.before
                    && !native::approve(
                        self.hwnd,
                        "替换安装对比记录？",
                        &format!(
                            "用 {} 读取的 {} 项软件替换 {} 的清单。之前的对比记录将无法恢复。",
                            report.now.time,
                            report.now.apps.len(),
                            old.time
                        ),
                        "替换记录",
                    )
                {
                    return;
                }
                self.work("正在保存安装对比记录…", true, move || {
                    Event::Baseline(report.save().map(Some))
                });
            }
            _ => {}
        }
    }

    pub(super) fn locate_app(&self, source: &Source) {
        let index = self
            .model
            .borrow()
            .items
            .iter()
            .position(|item| &item.data.source == source && !item.data.component);
        let Some(index) = index else {
            self.note("软件列表已变化，请按 F5 刷新后重试".into());
            return;
        };
        let row = || self.model.borrow().visible.iter().position(|&i| i == index);
        if row().is_none() {
            if !self.model.borrow().query.is_empty() {
                unsafe {
                    SetWindowTextW(self.edit, w!(""));
                }
            }
            if row().is_none() {
                self.handle_command(ALL);
            }
        }
        if let Some(pos) = row() {
            self.select(Some(pos));
            unsafe {
                SetFocus(self.list);
            }
        }
    }

    pub(super) fn clear_comparison(&self) {
        if native::approve(
            self.hwnd,
            "清除安装对比记录？",
            "将删除本账户保存的安装前清单。不会卸载软件或改动恢复中心的内容。",
            "清除记录",
        ) {
            self.work("正在清除安装对比记录…", true, || {
                Event::Baseline(compare::clear().map(|()| None))
            });
        }
    }

    pub(super) fn baseline_finished(&self, result: Result<Option<usize>, String>) {
        match result {
            Ok(n) => {
                self.compare_next.set(n.is_some());
                invalidate(self.button(COMPARE));
                self.note(match n {
                    Some(n) => format!("已记录 {n} 项，安装后按 F5 查看变化"),
                    None => "安装对比记录已清除".into(),
                });
            }
            Err(e) => native::notice(self.hwnd, "未能更改安装对比记录", &e, true),
        }
    }
}

#[cfg(test)]
pub(super) fn sample_view(with_record: bool) -> View {
    use catalog::{Item, fixture};
    let item = |name, publisher, version, mb| {
        let mut e = fixture(name, publisher, version, Some(mb * 1024u64), true);
        e.source.view = windows_sys::Win32::System::Registry::KEY_WOW64_64KEY;
        e.date = "2026-12-26".into();
        e.location = Some(std::path::Path::new(r"C:\Users\Example\AppData\Local").join(name));
        Item::new(e)
    };
    let mut before = compare::Snapshot::capture(&[
        item("Fox Notes", "Fox Tools", "0.8.0", 12),
        item("Ink 画板", "Ink Studio", "9.2", 184),
        item("Bluebird Music", "Bluebird", "1.1.0", 65),
    ]);
    before.time = "2026-12-26 16:42:20".into();
    let mut now = compare::Snapshot::capture(&[
        item("Fox Notes", "Fox Tools", "0.8.1", 12),
        item("Harbor Mail", "Harbor", "2.2.0", 174),
        item("Harbor Sync", "Harbor", "1.0.0", 38),
        item("Ink 画板", "Ink Studio", "9.2", 207),
    ]);
    now.time = "2026-12-26 16:48:37".into();
    view(&Report::between(
        with_record.then_some(before),
        now,
        0,
        |_| true,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use catalog::{Item, fixture};

    #[test]
    fn report_shows_peers_and_deltas_and_never_invites_an_incomplete_save() {
        let v = sample_view(true);
        assert_eq!(v.rows.len(), 5);
        assert!(v.rows[0].detail.contains("Harbor Sync"));
        assert!(v.rows[1].detail.contains("Harbor Mail"));
        assert!(v.rows[2].detail.contains("0.8.0  →  0.8.1"));
        assert!(v.rows[3].detail.contains("184 MB  →  207 MB"));
        assert!(v.rows[4].detail.contains("原卸载登记已不存在"));
        assert_eq!(v.record, Some("重新记录"));
        let incomplete = view(&Report::between(
            None,
            compare::Snapshot::capture(&[]),
            1,
            |_| panic!(),
        ));
        assert_eq!(incomplete.record, None);
        assert!(incomplete.hint.contains("暂时无法记录"));
        assert_eq!(field("A\r\nB\u{202e}C"), "A  B C");
    }

    #[test]
    fn locate_uses_the_live_registration_even_with_a_hidden_namesake() {
        let ui = Ui::new().unwrap();
        let items = [true, false].map(|user| Item::new(fixture("Editor", "Lab", "1", None, user)));
        let now = compare::Snapshot::capture(&items);
        let source = now.apps[1].source.clone();
        ui.update_model(|m| m.replace(items.into()), false);
        ui.handle_command(USER);
        unsafe {
            SetWindowTextW(ui.edit, w!("no-match"));
        }
        assert!(ui.model.borrow().visible.is_empty());
        ui.locate_app(&source);
        assert_eq!(ui.entry().unwrap().source, source);
        ui.baseline_finished(Ok(Some(2)));
        assert!(ui.compare_next.get());
        let unchanged = Report::between(Some(now.clone()), now, 0, |_| panic!());
        assert!(view(&unchanged).rows[0].detail.contains("未见变化"));
        ui.show_comparison(Ok(Box::new(unchanged)));
        assert!(ui.idle() && !ui.compare_next.get());
        assert_eq!(ui.entry().unwrap().source, source);
        unsafe {
            DestroyWindow(ui.hwnd);
        }
    }
}
