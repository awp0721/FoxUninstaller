//! One projection drives the totals, rankings, folder list and commands.
//! A missing measurement is different from an empty directory.
use super::*;
use std::{cmp::Reverse, collections::BTreeMap};

#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub(super) struct Filter {
    pub drive: Option<char>,
    pub cross: bool,
    pub growth: bool,
}

#[derive(Default, Clone, Copy, Debug)]
pub(super) struct Amount {
    pub program: u64,
    pub related: u64,
    pub counted: usize,
    pub program_count: usize,
    pub comparable: usize,
    pub change: i128,
}

impl Amount {
    pub fn total(self) -> Option<u64> {
        (self.counted > 0).then(|| self.program.saturating_add(self.related))
    }
    pub fn delta(self) -> Option<i128> {
        (self.comparable > 0).then_some(self.change)
    }
    fn add(&mut self, other: Self) {
        self.program = self.program.saturating_add(other.program);
        self.related = self.related.saturating_add(other.related);
        self.counted += other.counted;
        self.program_count += other.program_count;
        self.comparable += other.comparable;
        self.change += other.change;
    }
}

pub(super) fn delta_text(delta: i128) -> String {
    match delta {
        0 => "无变化".into(),
        _ => format!(
            "{}{}",
            if delta > 0 { "+" } else { "−" },
            byte_size(delta.unsigned_abs().min(u64::MAX as u128) as u64)
        ),
    }
}

pub(super) fn kind_label(kind: Kind) -> &'static str {
    match kind {
        Kind::Program => "程序目录",
        Kind::Related => "同名数据",
        Kind::Shared => "路径重叠",
    }
}

pub(super) fn folder_size(folder: &Folder) -> String {
    match folder.size {
        Some(size) if size.complete => byte_size(size.bytes),
        Some(size) => format!("{} · 不完整", byte_size(size.bytes)),
        _ => "未计入".into(),
    }
}

#[derive(Default)]
pub(super) struct Line {
    pub row: usize,
    pub amount: Amount,
    pub folders: Vec<usize>,
    pub caption: String,
}

#[derive(Default)]
pub(super) struct View {
    pub lines: Vec<Line>,
    pub amount: Amount,
    pub counted_apps: usize,
    pub max: u64,
    pub drives: BTreeMap<char, Amount>,
}

#[derive(Default)]
pub(super) struct Model {
    pub rows: Vec<Usage>,
    pub history: History,
    pub period: Period,
    pub basis: Option<usize>,
    pub tab: Tab,
    pub panel: Vec<Detail>,
    pub load_error: Option<String>,
    pub filter: Filter,
    pub view: View,
    pub time: String,
}

impl Model {
    pub fn old(&self) -> Option<&Baseline> {
        self.history.records.get(self.basis?)
    }

    pub fn saved(&self) -> bool {
        self.history
            .records
            .last()
            .is_some_and(|b| b.time == self.time)
    }

    pub fn outdated(&self) -> bool {
        self.history
            .records
            .last()
            .is_some_and(|b| b.time > self.time)
    }

    pub fn previous(&self, app: &Entry, folder: &Folder) -> Option<u64> {
        self.old()?.previous(&app.source, folder)
    }

    pub fn folder_details(&self, app: &Entry, row: &Usage, selected: Option<usize>) -> String {
        let Some(folder) = selected.and_then(|j| row.folders.get(j)) else {
            let why = if row.stale {
                "卸载登记已变化。请关闭账本，按 F5 刷新软件列表。"
            } else if row.skipped > 0 {
                "部分路径无法读取或含有链接，没有可计入的目录。"
            } else if native::is_steam_game(app) {
                "没有核实到独立的游戏目录。请确认 Steam 游戏库所在磁盘可用。"
            } else if app.location.is_none() {
                "未登记安装位置，也未从程序文件核实到独立目录。"
            } else {
                "登记位置失效、与其他软件共用或缺少佐证，未计入。"
            };
            return format!(
                "{}\r\n\r\n{}\r\n厂商登记　{}",
                field(&app.name),
                why,
                catalog::size(app.kib)
            );
        };
        let comparison = match folder.size {
            Some(Estimate {
                complete: false, ..
            }) => "统计不完整，未计入合计和增长。".into(),
            None => "未计入合计和增长。".into(),
            Some(Estimate { bytes, .. }) => match self.previous(app, folder) {
                Some(before) => format!(
                    "对比时 {}　现在 {}　{}",
                    byte_size(before),
                    byte_size(bytes),
                    delta_text(i128::from(bytes) - i128::from(before))
                ),
                None if self.old().is_some() => "所选记录里没有可比的同一目录，未计算变化。".into(),
                None => format!("文件逻辑大小　{}", byte_size(bytes)),
            },
        };
        format!("{}\r\n\r\n{}\r\n{}", folder.path, comparison, folder.reason)
    }

    pub fn rebuild(&mut self, all: &[Entry]) {
        self.basis = self.history.basis(&self.time, &self.period);
        if self.basis.is_none() && !matches!(self.period, Period::Last) {
            self.period = Period::Last;
            self.basis = self.history.basis(&self.time, &self.period);
        }
        if self.basis.is_none() {
            self.filter.growth = false;
        }
        let mut view = View::default();
        for (i, row) in self.rows.iter().enumerate() {
            let app = &all[row.index];
            let cross = row.cross_drive();
            if self.filter.cross && !cross {
                continue;
            }
            let mut line = Line {
                row: i,
                ..Default::default()
            };
            let mut letters = Vec::new();
            for (j, folder) in row.folders.iter().enumerate() {
                let drive = folder.drive();
                let mut amount = Amount::default();
                if let Some(bytes) = folder.bytes() {
                    amount.counted = 1;
                    if folder.kind == Kind::Program {
                        amount.program = bytes;
                        amount.program_count = 1;
                    } else {
                        amount.related = bytes;
                    }
                    if let Some(before) = self.previous(app, folder) {
                        amount.change = i128::from(bytes) - i128::from(before);
                        amount.comparable = 1;
                    }
                }
                view.drives.entry(drive).or_default().add(amount);
                if amount.counted > 0 && !letters.contains(&drive) {
                    letters.push(drive);
                }
                if self.filter.drive.is_some_and(|d| d != drive) {
                    continue;
                }
                line.folders.push(j);
                line.amount.add(amount);
            }
            if self.filter.drive.is_some() && line.folders.is_empty() {
                continue;
            }
            let delta = |f: &Folder| {
                f.bytes()
                    .zip(self.previous(app, f))
                    .map(|(n, b)| i128::from(n) - i128::from(b))
            };
            line.folders.sort_by_cached_key(|&j| {
                let f = &row.folders[j];
                (
                    Reverse(if self.filter.growth { delta(f) } else { None }),
                    Reverse(f.bytes()),
                )
            });
            let size = line.amount;
            if let Some(total) = size.total() {
                view.counted_apps += 1;
                view.max = view.max.max(total);
                view.amount.add(size);
            }
            line.caption = if row.stale {
                "登记已变化".into()
            } else if size.counted == 0 {
                if line.folders.iter().any(|&j| row.folders[j].size.is_some()) {
                    "统计不完整"
                } else if line
                    .folders
                    .iter()
                    .any(|&j| row.folders[j].kind == Kind::Shared)
                {
                    "路径重叠"
                } else if row.skipped > 0 || !line.folders.is_empty() {
                    "无法读取或核实"
                } else if app.location.is_none() {
                    "未登记安装位置"
                } else {
                    "未核实到目录"
                }
                .into()
            } else {
                letters.sort_unstable();
                let drives = letters
                    .iter()
                    .map(|c| format!("{c}:"))
                    .collect::<Vec<_>>()
                    .join(" ");
                let prefix = if cross { "跨盘 · " } else { "" };
                let suffix = if self.old().is_some() && size.comparable < size.counted {
                    format!(" · {}/{} 可比", size.comparable, size.counted)
                } else if size.counted < line.folders.len() || row.skipped > 0 {
                    " · 部分未计入".to_owned()
                } else {
                    String::new()
                };
                format!("{prefix}{drives}{suffix}")
            };
            view.lines.push(line);
        }
        view.lines.sort_by_key(|l| {
            (
                Reverse(if self.filter.growth {
                    l.amount.delta()
                } else {
                    None
                }),
                Reverse(l.amount.total()),
                self.rows[l.row].index,
            )
        });
        self.view = view;
    }
}
