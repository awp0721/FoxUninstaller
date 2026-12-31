//! Display-only uninstall history. Receipt data must never provide a file,
//! registry target or command to an operation. Only vault records can do that.
mod store;
#[cfg(test)]
mod tests;
pub use store::Store;

use crate::{
    batch,
    catalog::{self, Entry},
    cleanup::{self, Applied},
    local,
};
use std::collections::{HashMap, HashSet};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Single,
    Batch,
    Force,
    Rescan,
}
impl Kind {
    pub fn label(self) -> &'static str {
        match self {
            Self::Single => "常规卸载",
            Self::Batch => "批量卸载",
            Self::Force => "强制隔离",
            Self::Rescan => "重新扫描",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    Removed,
    Unverified,
    Failed,
    Skipped,
    Kept,
    Isolated,
    Restored,
    Purged,
    Info,
}
impl State {
    pub fn label(self) -> &'static str {
        match self {
            Self::Removed => "登记已移除",
            Self::Unverified => "待核实",
            Self::Failed => "未完成",
            Self::Skipped => "已跳过",
            Self::Kept => "已保留",
            Self::Isolated => "已隔离",
            Self::Restored => "已恢复",
            Self::Purged => "已永久清理",
            Self::Info => "扫描结果",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Line {
    pub state: State,
    pub label: String,
    pub detail: String,
    pub link: Option<String>,
}

impl Line {
    // Version 1 stores the displayed address on its own first line. Only
    // folder rows use this convention. Never search arbitrary outcome/error
    // text for a path, or use receipt text as an operation target.
    pub(crate) fn folder_hint(&self) -> Option<&str> {
        if !matches!(
            self.state,
            State::Skipped
                | State::Kept
                | State::Isolated
                | State::Restored
                | State::Purged
                | State::Failed
        ) || !matches!(
            self.label.split_once("   ·   ")?.0,
            "安装目录" | "关联目录" | "目录重叠"
        ) {
            return None;
        }
        self.detail.lines().next()
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Receipt {
    pub date: String,
    pub kind: Kind,
    pub title: String,
    pub lines: Vec<Line>,
}

// Never let control characters from display names impersonate another line.
fn field(text: &str) -> String {
    text.replace(
        |c: char| c.is_control() || matches!(c,'\u{202a}'..='\u{202e}'|'\u{2066}'..='\u{2069}'),
        " ",
    )
}

impl Receipt {
    pub fn new(kind: Kind, name: &str, count: usize) -> Self {
        let mut title = field(name);
        if count > 1 {
            title.push_str(&format!(" 等 {count} 个应用"));
        }
        Self {
            date: local::timestamp(),
            title,
            kind,
            lines: Vec::new(),
        }
    }

    fn push(&mut self, state: State, label: &str, detail: impl Into<String>) {
        self.lines.push(Line {
            state,
            label: field(label),
            detail: detail.into(),
            link: None,
        });
    }

    pub fn from_queue(queue: &batch::Queue) -> Self {
        use batch::Outcome::*;
        let kind = if queue.multiple() {
            Kind::Batch
        } else {
            Kind::Single
        };
        let mut receipt = Self::new(kind, &queue.reports[0].name, queue.reports.len());
        for app in &queue.reports {
            let (state, reason) = match &app.outcome {
                Removed => (
                    State::Removed,
                    "卸载器正常退出，受跟踪的进程已结束，原卸载登记已消失。".into(),
                ),
                Unverified(reason) => (
                    State::Unverified,
                    format!("{reason}已停止队列。请等卸载器结束，按 F5 刷新后从菜单重新扫描。"),
                ),
                Failed(reason) => (State::Failed, reason.clone()),
                Skipped(reason) => (State::Skipped, reason.to_string()),
            };
            receipt.push(
                state,
                &app.name,
                format!(
                    "{}　·　{}\n{}",
                    field(catalog::known(&app.version)),
                    app.scope,
                    field(&reason)
                ),
            );
        }
        receipt
    }

    pub fn for_scan(mode: cleanup::Mode, apps: &[Entry]) -> Option<Self> {
        let kind = match mode {
            cleanup::Mode::Preview => return None,
            cleanup::Mode::Force => Kind::Force,
            cleanup::Mode::After => Kind::Rescan,
        };
        Some(Self::new(kind, &apps.first()?.name, apps.len()))
    }

    // Log only what was actually found. A cancelled review after a successful
    // vendor uninstall still produces a receipt for that uninstall.
    pub fn scan(
        &mut self,
        scan: &cleanup::Scan,
        keep: &cleanup::KeepList,
        selected: &[usize],
        cancelled: bool,
    ) {
        if let Some(report) = &scan.analysis {
            self.push(State::Info, "卸载前后对比", report.receipt());
        }
        let chosen: HashSet<_> = selected.iter().copied().collect();
        let menus: Vec<_> = selected
            .iter()
            .filter_map(|&i| scan.items.get(i))
            .filter(|c| c.menu_folder())
            .collect();
        for (i, c) in scan.items.iter().enumerate() {
            if !cancelled && (chosen.contains(&i) || menus.iter().any(|m| m.includes_link(c))) {
                continue;
            }
            let (state, reason) = if c.kept(keep) {
                (State::Kept, "与本次保留清单重叠，卸载狐未隔离。")
            } else if cancelled && chosen.contains(&i) {
                (State::Skipped, "已取消确认，未隔离。")
            } else {
                (State::Skipped, "未选择隔离。")
            };
            self.push(state, &c.title(), format!("{}\n{reason}", c.detail()));
        }
        for (name, path) in &scan.shared {
            self.push(
                State::Skipped,
                &format!("目录重叠   ·   {name}"),
                format!("{}\n{}", field(&path.path), field(&path.reason)),
            );
        }
        for (name, why) in &scan.issues {
            self.push(State::Skipped, name, field(why));
        }
        let unknown = scan.skipped.saturating_sub(scan.issues.len());
        if unknown > 0 {
            self.push(
                State::Skipped,
                "登记读取不完整",
                format!("{unknown} 项登记无法读取，扫描结果可能不完整。"),
            );
        }
        let warning = scan.deep.warning();
        if !scan.deep.findings.is_empty() || !warning.is_empty() {
            // No raw startup commands, shortcut targets, or list of COM keys
            // in persistent history. These are read-only associations.
            let mut groups = std::collections::BTreeMap::new();
            for finding in &scan.deep.findings {
                *groups.entry(finding.kind.label()).or_insert(0) += 1;
            }
            let summary = groups
                .into_iter()
                .map(|(name, n)| format!("{name} {n} 项"))
                .collect::<Vec<_>>()
                .join("、");
            self.push(
                State::Info,
                "深度检测 · 只读",
                format!(
                    "{} 项仅供核对，未隔离。{warning}\n{summary}",
                    scan.deep.findings.len()
                ),
            );
        } else if scan.items.is_empty() && scan.shared.is_empty() && scan.skipped == 0 {
            self.push(
                State::Info,
                "未发现可隔离的残留",
                "已检查可访问的专属目录、注册表项和快捷方式。系统路径和不确定的匹配不在处理范围。",
            );
        }
    }

    pub fn isolation(&mut self, report: std::io::Result<cleanup::Report>) {
        let report = match report {
            Ok(r) => r,
            Err(e) => {
                self.push(State::Failed, "无法开始隔离", field(&e.to_string()));
                return;
            }
        };
        for op in report.rows {
            match op.result {
                Applied::Done(id) => self.lines.push(Line {
                    state: State::Isolated,
                    label: field(&op.title),
                    detail: op.path,
                    link: Some(id),
                }),
                Applied::Skipped(why) => {
                    self.push(State::Skipped, &op.title, format!("{}\n{why}", op.path))
                }
                Applied::Failed(why) => self.push(
                    State::Failed,
                    &op.title,
                    format!("{}\n{}", op.path, field(&why)),
                ),
            }
        }
    }

    pub fn count(&self, state: State) -> usize {
        self.lines.iter().filter(|l| l.state == state).count()
    }

    // Only mark successful, exact ID+address matches. An absent recovery
    // record alone is not evidence of either a restoration or a purge.
    fn resolve(&mut self, done: &HashMap<&str, &str>, purge: bool, time: &str) -> bool {
        let mut changed = false;
        for line in &mut self.lines {
            if let Some(id) = &line.link
                && done.get(id.as_str()).copied() == Some(line.detail.as_str())
            {
                line.state = if purge {
                    State::Purged
                } else {
                    State::Restored
                };
                line.link = None;
                line.detail
                    .push_str(&format!("\n{time}  恢复中心 · {}", line.state.label()));
                changed = true;
            }
        }
        changed
    }
}

// Map display rows to freshly verified vault entries. Unrelated, old or
// damaged records remain independent of the history.
pub fn links(receipts: &[Receipt], records: &[cleanup::Record]) -> Vec<Option<usize>> {
    let index: HashMap<_, _> = receipts
        .iter()
        .enumerate()
        .flat_map(|(i, r)| {
            r.lines
                .iter()
                .filter_map(move |line| Some((line.link.as_deref()?, (i, line.detail.as_str()))))
        })
        .collect();
    records
        .iter()
        .map(|r| {
            let &(i, path) = index.get(r.id())?;
            (r.detail() == path).then_some(i)
        })
        .collect()
}
