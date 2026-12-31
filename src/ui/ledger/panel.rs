//! The right pane is built only for the selected app and the visible drives.
//! Paths for reverse lookup always come from this scan, never a saved record.
use super::*;
use std::{cmp::Reverse, path::Path};

#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
pub(super) enum Tab {
    #[default]
    Folders,
    Children,
    Trend,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Item {
    Folder(usize),
    Child(usize, usize),
    Sample(Option<usize>),
}

pub(super) struct Detail {
    pub item: Item,
    pub title: String,
    pub caption: String,
    pub size: String,
    pub delta: Option<i128>,
    pub bytes: Option<u64>,
    pub ink: u32,
}

impl Item {
    pub fn path(self, row: &Usage) -> Option<String> {
        match self {
            Self::Folder(j) => Some(row.folders.get(j)?.path.clone()),
            Self::Child(j, k) => {
                let folder = row.folders.get(j)?;
                let child = folder.breakdown.children.get(k)?;
                Path::new(&folder.path)
                    .join(&child.name)
                    .to_str()
                    .map(str::to_owned)
            }
            Self::Sample(_) => None,
        }
    }
}

fn color(kind: Kind) -> u32 {
    match kind {
        Kind::Program => draw::PROGRAM,
        Kind::Related => draw::RELATED,
        Kind::Shared => MUTED,
    }
}

fn difference(n: u64, before: u64) -> i128 {
    i128::from(n) - i128::from(before)
}

pub(super) struct Leader {
    pub line: usize,
    pub item: Item,
    pub value: i128,
    label: String,
}

impl Model {
    // Project the same filters as the application list. A large increase
    // in one child can otherwise be hidden by decreases in its siblings.
    pub(super) fn leaders(&self, all: &[Entry]) -> Vec<Leader> {
        let mut top = Vec::new();
        for (i, line) in self.view.lines.iter().enumerate() {
            let row = &self.rows[line.row];
            let app = &all[row.index];
            for &j in &line.folders {
                let f = &row.folders[j];
                if f.bytes().is_none() {
                    continue;
                }
                for (k, child) in f.breakdown.children.iter().enumerate() {
                    let value = if self.filter.growth {
                        let Some(previous) = self
                            .old()
                            .and_then(|b| b.previous_child(&app.source, f, child))
                        else {
                            continue;
                        };
                        difference(child.bytes, previous)
                    } else {
                        i128::from(child.bytes)
                    };
                    if value > 0 {
                        top.push((Reverse(value), i, j, k));
                    }
                }
            }
        }
        top.sort_unstable();
        let short = |s: &str| {
            let s = field(s);
            let mut text = s.chars().take(28).collect::<String>();
            if text.len() < s.len() {
                text.push('…');
            }
            text.replace('&', "&&")
        };
        top.into_iter()
            .take(15)
            .map(|(Reverse(value), line, j, k)| {
                let row = &self.rows[self.view.lines[line].row];
                let f = &row.folders[j];
                let name = short(&all[row.index].name);
                let child = short(&f.breakdown.children[k].name);
                let label = format!("{}:　{name}　·　{child}", f.drive());
                Leader {
                    line,
                    item: Item::Child(j, k),
                    value,
                    label,
                }
            })
            .collect()
    }

    pub(super) fn build_panel(&self, all: &[Entry], selected: Option<usize>) -> Vec<Detail> {
        let Some(line) = selected.and_then(|i| self.view.lines.get(i)) else {
            return vec![];
        };
        let row = &self.rows[line.row];
        let app = &all[row.index];
        let mut items = Vec::new();
        match self.tab {
            Tab::Folders => {
                for &j in &line.folders {
                    let f = &row.folders[j];
                    items.push(Detail {
                        item: Item::Folder(j),
                        title: format!("{}   ·   {}:", kind_label(f.kind), f.drive()),
                        caption: rows::short_path(&f.path),
                        size: folder_size(f),
                        bytes: f.bytes(),
                        delta: f
                            .bytes()
                            .zip(self.previous(app, f))
                            .map(|(n, b)| difference(n, b)),
                        ink: color(f.kind),
                    });
                }
            }
            Tab::Children => {
                for &j in &line.folders {
                    let f = &row.folders[j];
                    if f.bytes().is_none() {
                        continue;
                    }
                    for (k, child) in f.breakdown.children.iter().enumerate() {
                        let old = self
                            .old()
                            .and_then(|b| b.previous_child(&app.source, f, child));
                        items.push(Detail {
                            item: Item::Child(j, k),
                            title: child.name.clone(),
                            caption: format!("{}:  ·  {}", f.drive(), rows::short_path(&f.path)),
                            size: byte_size(child.bytes),
                            bytes: Some(child.bytes),
                            delta: old.map(|b| difference(child.bytes, b)),
                            ink: color(f.kind),
                        });
                    }
                }
                items.sort_by_key(|d| {
                    (
                        Reverse(if self.filter.growth { d.delta } else { None }),
                        Reverse(d.bytes),
                    )
                });
            }
            Tab::Trend => {
                let Some(current) = line.amount.total() else {
                    return items;
                };
                let prior = self.history.earlier(&self.time);
                let start = if matches!(self.period, Period::Last) {
                    0
                } else {
                    self.basis.unwrap_or(0)
                };
                let mut preceding = None;
                for i in start..=prior.len() {
                    let entry = prior.get(i);
                    // Use a fixed cohort of all complete folders currently in
                    // scope. A partial historical match creates a gap, not a dip.
                    let bytes = match entry {
                        None => Some(current),
                        Some(b) => line
                            .folders
                            .iter()
                            .map(|&j| &row.folders[j])
                            .filter(|f| f.bytes().is_some())
                            .try_fold(0u64, |sum, f| sum.checked_add(b.previous(&app.source, f)?)),
                    };
                    let delta = bytes.zip(preceding).map(|(n, b)| difference(n, b));
                    let caption = match entry {
                        None if self.saved() => "本次统计 · 已记录",
                        None => "本次统计",
                        Some(_) if bytes.is_none() => "缺少可比目录",
                        Some(_) if self.basis == Some(i) => "对比起点",
                        Some(_) => "历史记录",
                    };
                    items.push(Detail {
                        item: Item::Sample(entry.map(|_| i)),
                        title: entry.map_or(&self.time, |b| &b.time).clone(),
                        caption: if delta.is_some() {
                            format!("{caption} · 较上次可比记录")
                        } else {
                            caption.into()
                        },
                        size: bytes.map(byte_size).unwrap_or_else(|| "—".into()),
                        bytes,
                        delta,
                        ink: if entry.is_none() {
                            ACCENT
                        } else if bytes.is_some() {
                            draw::RELATED
                        } else {
                            MUTED
                        },
                    });
                    if bytes.is_some() {
                        preceding = bytes;
                    }
                }
                items.reverse();
            }
        }
        items
    }

    pub(super) fn details(&self, app: &Entry, line: &model::Line, pos: Option<usize>) -> String {
        let row = &self.rows[line.row];
        let Some(d) = pos.and_then(|i| self.panel.get(i)) else {
            if self.tab == Tab::Children && line.amount.counted > 0 {
                return "仅展示完整目录下可核实的一级子目录。直接放在父目录里的文件只计入父目录。"
                    .into();
            }
            return self.folder_details(app, row, None);
        };
        match d.item {
            Item::Folder(j) => self.folder_details(app, row, Some(j)),
            Item::Child(j, k) => {
                let f = &row.folders[j];
                let child = &f.breakdown.children[k];
                let change = match self.old() {
                    Some(old) => match old.previous_child(&app.source, f, child) {
                        Some(before) => format!(
                            "对比时 {}　现在 {}　{}",
                            byte_size(before),
                            d.size,
                            delta_text(difference(child.bytes, before))
                        ),
                        None => "没有可比的同一子目录，未计算变化。".into(),
                    },
                    None => "记录本次，之后可按子目录增长排序。".into(),
                };
                let note = if line
                    .folders
                    .iter()
                    .any(|&i| row.folders[i].breakdown.limited)
                {
                    format!(
                        "仅展示各目录下可核实的最大 {} 个一级子目录，含下级文件。",
                        space::CHILD_LIMIT
                    )
                } else {
                    "一级子目录包含下级文件，已计入父目录。".to_owned()
                };
                format!(
                    "{}\r\n\r\n{change}\r\n{note}",
                    d.item.path(row).unwrap_or_default()
                )
            }
            Item::Sample(_) => {
                let count = self.panel.iter().filter(|d| d.bytes.is_some()).count();
                let hint = if d.bytes.is_none() {
                    "这次记录缺少可比目录，以灰线标出。"
                } else if count == 1 && self.saved() {
                    "本次已记录，过一段时间按 F5 重新统计即可查看变化。"
                } else if count == 1 {
                    "保存本次记录后，过一段时间按 F5 重新统计即可查看变化。"
                } else {
                    "从左到右按时间排列，灰线表示缺少可比数据。"
                };
                format!(
                    "{}　·　{} 个完整目录　·　{count} 次有效统计\r\n{hint}",
                    field(&app.name),
                    line.amount.counted
                )
            }
        }
    }
}

impl Window {
    pub(super) fn leaders(&self) {
        let menu = actions::Menu::new();
        let leaders = {
            let m = self.model.borrow();
            let growth = m.filter.growth;
            let header = if growth {
                "子目录增长前 15 名"
            } else {
                "子目录占用前 15 名"
            };
            menu.add(0, header, MF_GRAYED);
            menu.add(0, "", MF_SEPARATOR);
            let entries = m.leaders(&self.all);
            if entries.is_empty() {
                menu.add(
                    0,
                    if growth {
                        "没有可比且增长的子目录"
                    } else {
                        "没有可计入的非空子目录"
                    },
                    MF_GRAYED,
                );
            }
            for (i, item) in entries.iter().enumerate() {
                let amount = if growth {
                    delta_text(item.value)
                } else {
                    byte_size(item.value as u64)
                };
                menu.add(
                    i as u32 + 1,
                    &format!("{}　{}\t{amount}", i + 1, item.label),
                    0,
                );
            }
            entries
        };
        let mut r = RECT::default();
        unsafe { GetWindowRect(self.get(LEADERS), &mut r) };
        let id = menu.show(
            self.hwnd,
            POINT {
                x: r.left,
                y: r.bottom,
            },
            false,
        );
        if id > 0
            && let Some(leader) = leaders.get(id as usize - 1)
        {
            self.show_leader(leader);
        }
    }

    pub(super) fn show_leader(&self, leader: &Leader) {
        self.manual.set(true);
        self.model.borrow_mut().tab = Tab::Children;
        self.layout();
        send(self.get(APPS), LB_SETCURSEL, leader.line, 0);
        let key = self.selected_row().map(|row| (row, leader.item));
        self.update_folders(key);
    }
}
