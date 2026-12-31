//! Keep recording and reviewing separate from the destructive-action dialog.
use super::*;
use cleanup::tracking::{Action, Book, Session};
use comparison::field;
use review::{ChangeAction, Row};

fn coverage(issues: &[String]) -> String {
    if issues.is_empty() {
        return "已完成所列范围的读取。范围外的变化无法判断。".into();
    }
    format!(
        "核实限制　{}\n相关变化不能用来确认独占。",
        issues
            .iter()
            .map(|s| field(s))
            .collect::<Vec<_>>()
            .join("、")
    )
}

fn counts(session: &Session) -> String {
    let n = |name: &str| session.changes.iter().filter(|v| v.state == name).count();
    format!(
        "新增 {}　有变化 {}　已移除 {}　待核实 {}",
        n("新增"),
        n("有变化"),
        n("已移除"),
        n("待核实")
    )
}

pub(super) fn overview(book: &Book) -> Vec<Row> {
    let mut rows = Vec::new();
    if let Some((time, count, issues)) = book.pending() {
        rows.push(Row::info("已记录安装前状态".into(),format!(
            "追踪中\n{time}　·　{count} 处\n安装前　{time}\n已记录 {count} 处\n\n现在可以关闭此窗口，自行运行安装程序。安装结束后按 Ctrl + T，选择「结束并对比」。重启后仍可继续。\n\n建议一次只安装一款软件，等安装器完全退出再结束追踪。要放弃此次记录，可在「…」选择「取消本次安装追踪」。\n\n{}",
            coverage(&issues))));
    } else {
        rows.push(Row::info("追踪一次安装".into(),
            "准备\n先记录，再安装，最后对比\n1　点击「开始追踪」，等安装前快照完成。\n\n2　照常安装一款软件。追踪期间请尽量避免同时安装或更新其他程序。\n\n3　安装结束后按 Ctrl + T，点击「结束并对比」。展开档案可查看各位置的变化和归属依据。\n\n后续从卸载狐常规卸载时会自动对照档案。历史记录不能直接执行隔离。".into()));
    }
    for s in &book.history {
        let matched = s.changes.iter().filter(|v| v.matched()).count();
        let mut classes = std::collections::BTreeMap::new();
        for v in &s.changes {
            *classes.entry(field(&v.kind)).or_insert(0usize) += 1
        }
        let detail = classes
            .into_iter()
            .map(|(k, n)| format!("{k}  {n}"))
            .collect::<Vec<_>>()
            .join("　");
        rows.push(Row::change(field(&s.name),format!(
            "{}\n{}　·　{} 处变化\n安装前　{}\n安装后　{}\n\n{}\n{}\n\n有独立证据　{matched} 处\n{}\n\n{}\n\n选择「查看明细」逐项核对。安装期间的变化也可能来自其他进程。",
            if matched>0{"已核对"}else{"仅记录"},s.end,s.changes.len(),s.start,s.end,counts(s),detail,
            field(&s.decision),coverage(&s.issues)),true));
    }
    rows.push(Row::info("记录范围与隐私".into(),
        "说明\n仅保存在当前 Windows 账户\n对比两次快照，包括桌面软件登记、常见程序目录和程序文件、数据目录名称、快捷方式、设置键、应用路径、启动项、服务、驱动和计划任务。\n\n只检查指定目录和登记位置，不监视全盘。文件按属性、时间和大小比较，部分入口另核对内容。只存位置和摘要，不存启动命令、任务 XML、设置值原文或文档内容。\n\n本机加密保存一个待完成快照及最近 12 次档案。可在「…」清除。此操作不影响安装对比清单、恢复中心和已安装软件。".into()));
    rows
}

fn details(s: &Session) -> Vec<Row> {
    let mut rows = vec![Row::info(
        field(&s.name),
        format!(
            "总览\n{} 处变化\n{}　→　{}\n\n{}\n\n{}\n\n{}\n\n指纹为比对标识的缩写。软件登记和底层卸载键可分别记录，同一软件可能涉及多个位置。",
            s.changes.len(),
            s.start,
            s.end,
            counts(s),
            field(&s.decision),
            coverage(&s.issues)
        ),
    )];
    for v in &s.changes {
        let address = field(&v.address);
        let title = address
            .rsplit(['\\', '·'])
            .next()
            .unwrap_or(&address)
            .trim();
        let (mark, reason) = if v.matched() {
            (
                "已核对",
                "此位置在安装期间新增，安装结束时也通过独立核实。后续仍须核对原软件、当前对象和共用关系，只能手动选择符合条件的残留。",
            )
        } else if v.state == "有变化" {
            ("原有位置", "安装前已经存在，不能将改动认定为本软件独占。")
        } else if v.state == "已移除" {
            ("仅记录", "安装后未检出该位置。不会自动重建或回滚。")
        } else if v.state == "待核实" {
            ("继续保护", "读取不完整，不能确定该位置何时出现或消失。")
        } else {
            (
                "继续保护",
                match v.kind.as_str() {
                    "驱动" | "系统服务" => {
                        "服务或驱动可能被系统和其他软件使用。追踪只记录变化，不修改配置或启动状态。"
                    }
                    "程序文件" | "程序目录" | "数据目录" | "菜单目录" => {
                        "文件或目录可能包含共享组件、配置或个人数据。仅凭它在安装期间出现，不能隔离整个目录或其中的文件。"
                    }
                    "软件登记" | "卸载键" => {
                        "此登记用于核对软件身份。追踪不会直接移除登记。"
                    }
                    "计划任务" | "启动项" | "快捷方式" => {
                        "尚未核实唯一程序、入口参数、账户范围或共用情况，继续保留。"
                    }
                    _ => "仅能确认出现时间，尚无独占证据或属于受保护类型。",
                },
            )
        };
        let proof = if v.matched() {
            format!("\n\n核实依据\n{}", field(&v.basis))
        } else {
            String::new()
        };
        rows.push(Row::info(
            title.to_owned(),
            format!(
                "{}\n{}　·　{mark}\n{}\n{address}\n\n安装前　{}\n安装后　{}\n\n归属判断\n{reason}{proof}",
                v.state,
                field(&v.kind),
                field(&v.kind),
                field(&v.before),
                field(&v.after)
            ),
        ));
    }
    rows
}

impl Ui {
    fn tracking_work(&self, action: Action, revision: Option<String>) {
        let label = match action {
            Action::Open => "正在读取本机安装档案…",
            Action::Start => "正在记录安装前状态，请先不要运行安装程序…",
            Action::Finish => "正在记录安装后变化并核对残留归属…",
            Action::Cancel | Action::Clear => "正在更新本机安装档案…",
        };
        self.work(label, !matches!(action, Action::Open), move || {
            Event::Tracking(action, Book::run(action, revision).map(Box::new))
        });
    }
    pub(super) fn open_tracking(&self, id: u32) {
        match id {
            CANCEL_TRACK => {
                let revision = match Book::run(Action::Open, None) {
                    Ok(book) if book.pending().is_some() => book.revision(),
                    Ok(_) => {
                        self.note("当前没有待完成的安装追踪".into());
                        return;
                    }
                    Err(e) => {
                        native::notice(self.hwnd, "无法读取安装追踪", &e, true);
                        return;
                    }
                };
                if native::approve(
                    self.hwnd,
                    "取消本次安装追踪？",
                    "只删除尚未对比的安装前快照。已完成的档案和实际软件都会保留。",
                    "取消追踪",
                ) {
                    self.tracking_work(Action::Cancel, revision)
                }
            }
            CLEAR_TRACK => {
                let revision = match cleanup::tracking::revision() {
                    Ok(Some(id)) => Some(id),
                    Ok(None) => {
                        self.note("当前没有安装追踪档案".into());
                        return;
                    }
                    Err(e) => {
                        native::notice(self.hwnd, "无法读取安装追踪", &e, true);
                        return;
                    }
                };
                if native::approve(
                    self.hwnd,
                    "清除本账户的安装追踪档案？",
                    "将删除安装前快照和所有追踪档案，今后卸载时无法再使用这些归属证据。安装对比、恢复中心和软件本身不受影响。",
                    "清除档案",
                ) {
                    self.tracking_work(Action::Clear, revision)
                }
            }
            _ => self.tracking_work(Action::Open, None),
        }
    }

    pub(super) fn tracking_finished(&self, action: Action, result: Result<Box<Book>, String>) {
        let book = match result {
            Ok(book) => book,
            Err(e) => {
                native::notice(self.hwnd, "智能安装追踪", &e, true);
                return;
            }
        };
        match action {
            Action::Start => {
                let Some((time, count, issues)) = book.pending() else {
                    return;
                };
                self.note("安装前快照已保存　·　安装完成后按 Ctrl + T".into());
                native::notice(
                    self.hwnd,
                    "可以开始安装了",
                    &format!(
                        "已在 {time} 记录 {count} 处。\n\n现在请照常安装软件。安装完成后按 Ctrl + T，选择「结束并对比」。\n\n{}",
                        coverage(&issues)
                    ),
                    false,
                );
                return;
            }
            Action::Clear | Action::Cancel => {
                self.note(
                    if matches!(action, Action::Clear) {
                        "已清除安装追踪档案"
                    } else {
                        "已取消本次安装追踪"
                    }
                    .into(),
                );
                return;
            }
            Action::Finish => {
                if let Some(s) = book.history.first() {
                    self.tracking_details(&counts(s), details(s));
                }
                self.refresh();
                return;
            }
            Action::Open => {}
        }
        let (hint, label, next) = if book.pending().is_some() {
            (
                "已保存安装前快照。等安装程序退出后再结束追踪。",
                "结束并对比",
                Action::Finish,
            )
        } else {
            (
                "安装前后各读取一次。选择历史档案可查看变化和归属依据。",
                "开始追踪",
                Action::Start,
            )
        };
        loop {
            match self.tracking_review(hint, overview(&book), label) {
                Some(ChangeAction::Record) => {
                    self.tracking_work(next, book.revision());
                    break;
                }
                Some(ChangeAction::Locate(i)) => {
                    if let Some(s) = i.checked_sub(1).and_then(|j| book.history.get(j)) {
                        self.tracking_details(&counts(s), details(s));
                    } else {
                        break;
                    }
                }
                None => break,
            }
        }
    }
}
