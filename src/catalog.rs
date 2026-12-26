//! Registry data stays separate from the filtered list. Row numbers are never program IDs.
use std::cmp::Ordering;
use std::path::PathBuf;

#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub struct Source {
    pub user: bool,
    pub view: u32,
    pub key: String,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Entry {
    pub source: Source,
    pub name: String,
    pub publisher: String,
    pub version: String,
    pub kib: Option<u64>,
    pub date: String,
    pub component: bool,
    pub installer: bool,
    pub command: String,
    pub icon: String,
    pub location: Option<PathBuf>,
}

impl Entry {
    pub fn scope(&self) -> &'static str {
        if self.source.user {
            "当前用户"
        } else {
            "所有用户"
        }
    }

    pub fn detail(&self) -> String {
        let location = self
            .location
            .as_deref()
            .and_then(|p| p.to_str())
            .unwrap_or("未提供");
        format!(
            "发布者　{}\n版本　　{}\n安装范围　{}\n安装日期　{}\n估计大小　{}\n\n安装目录\n{}\n\n注册的卸载命令\n{}",
            known(&self.publisher),
            known(&self.version),
            self.scope(),
            known(&self.date),
            size(self.kib),
            location,
            known(&self.command)
        )
    }
}

pub fn known(text: &str) -> &str {
    if text.is_empty() { "—" } else { text }
}

pub fn size(value: Option<u64>) -> String {
    let Some(kib) = value.filter(|v| *v > 0) else {
        return "—".to_owned();
    };
    if kib < 1024 {
        return format!("{kib} KB");
    }
    let mut v = kib as f64;
    let mut unit = "KB";
    for next in ["MB", "GB", "TB", "PB"] {
        if v < 1024.0 {
            break;
        }
        unit = next;
        v /= 1024.0;
    }
    let n = if v >= 100.0 {
        format!("{v:.0}")
    } else {
        format!("{v:.1}")
    };
    format!("{} {unit}", n.trim_end_matches(".0"))
}

pub fn display_date(raw: &str) -> String {
    let compact = raw.replace(['-', '/'], "");
    if compact.len() != 8 || !compact.bytes().all(|b| b.is_ascii_digit()) {
        return String::new();
    }
    let year: u32 = compact[..4].parse().unwrap_or(0);
    let month: usize = compact[4..6].parse().unwrap_or(0);
    let day: u8 = compact[6..].parse().unwrap_or(0);
    let leap = year.is_multiple_of(4) && (!year.is_multiple_of(100) || year.is_multiple_of(400));
    let days = [
        0,
        31,
        if leap { 29 } else { 28 },
        31,
        30,
        31,
        30,
        31,
        31,
        30,
        31,
        30,
        31,
    ];
    if (1601..=9999).contains(&year) && day > 0 && day <= *days.get(month).unwrap_or(&0) {
        format!("{year:04}-{month:02}-{day:02}")
    } else {
        String::new()
    }
}

#[derive(Clone, Copy, PartialEq, Default, Debug)]
pub enum Scope {
    #[default]
    All,
    Personal,
    Machine,
}

#[derive(Clone, Copy, PartialEq, Default, Debug)]
pub enum Column {
    #[default]
    Name,
    Publisher,
    Version,
    Size,
    Date,
}
pub const COLUMNS: [Column; 5] = [
    Column::Name,
    Column::Publisher,
    Column::Version,
    Column::Size,
    Column::Date,
];
pub const LABELS: [&str; 5] = ["软件名称", "发布者", "版本", "大小", "安装日期"];

/// Cached values used by the virtual list and its accessibility provider.
pub struct Item {
    pub data: Entry,
    pub amount: String,
    pub issue: Option<&'static str>,
    name_key: String,
    publisher_key: String,
    query: String,
}

impl Item {
    pub fn new(data: Entry) -> Self {
        let name_key = data.name.to_lowercase();
        let publisher_key = data.publisher.to_lowercase();
        let query = format!(
            "{}\n{}\n{}",
            name_key,
            publisher_key,
            data.version.to_lowercase()
        );
        Self {
            amount: size(data.kib),
            issue: crate::command::unavailable(&data),
            data,
            name_key,
            publisher_key,
            query,
        }
    }

    pub fn field(&self, col: Column) -> &str {
        match col {
            Column::Name => &self.data.name,
            Column::Publisher => known(&self.data.publisher),
            Column::Version => known(&self.data.version),
            Column::Size => &self.amount,
            Column::Date => known(&self.data.date),
        }
    }
}

#[derive(Default)]
pub struct Catalog {
    pub items: Vec<Item>,
    pub visible: Vec<usize>,
    pub scope: Scope,
    pub query: String,
    pub show_components: bool,
    pub sort: Column,
    pub descending: bool,
    pub total_kib: u64,
    pub known_sizes: usize,
}

/// Sort runs of digits numerically without overflowing on vendor-specific build numbers.
fn version_compare(a: &str, b: &str) -> Ordering {
    let (mut a, mut b) = (a.as_bytes(), b.as_bytes());
    while let (Some(&l), Some(&r)) = (a.first(), b.first()) {
        let cmp = if l.is_ascii_digit() && r.is_ascii_digit() {
            let (x, y) = (
                a.iter().take_while(|d| d.is_ascii_digit()).count(),
                b.iter().take_while(|d| d.is_ascii_digit()).count(),
            );
            let (al, bl) = (&a[..x], &b[..y]);
            let al = &al[al.iter().take_while(|&&d| d == b'0').count()..];
            let bl = &bl[bl.iter().take_while(|&&d| d == b'0').count()..];
            a = &a[x..];
            b = &b[y..];
            al.len().cmp(&bl.len()).then_with(|| al.cmp(bl))
        } else {
            a = &a[1..];
            b = &b[1..];
            l.to_ascii_lowercase().cmp(&r.to_ascii_lowercase())
        };
        if cmp != Ordering::Equal {
            return cmp;
        }
    }
    a.len().cmp(&b.len())
}

impl Catalog {
    pub fn replace(&mut self, items: Vec<Item>) {
        self.items = items;
        self.rebuild();
    }
    pub fn set_sort(&mut self, col: Column) {
        self.descending = if col == self.sort {
            !self.descending
        } else {
            matches!(col, Column::Size | Column::Date)
        };
        self.sort = col;
        self.rebuild();
    }
    pub fn row(&self, index: usize) -> Option<&Item> {
        self.visible.get(index).and_then(|&i| self.items.get(i))
    }
    pub fn rebuild(&mut self) {
        self.visible.clear();
        self.total_kib = 0;
        self.known_sizes = 0;
        let q = self.query.to_lowercase();
        let terms: Vec<_> = q.split_whitespace().collect();
        for (i, item) in self.items.iter().enumerate() {
            let d = &item.data;
            if (!self.show_components && d.component)
                || (self.scope == Scope::Personal && !d.source.user)
                || (self.scope == Scope::Machine && d.source.user)
                || !terms.iter().all(|term| item.query.contains(term))
            {
                continue;
            }
            if let Some(v) = d.kib {
                self.total_kib = self.total_kib.saturating_add(v);
                self.known_sizes += 1;
            }
            self.visible.push(i);
        }
        let asc = |o: Ordering| if self.descending { o.reverse() } else { o };
        self.visible.sort_unstable_by(|&x, &y| {
            let (a, b) = (&self.items[x], &self.items[y]);
            let (d, e) = (&a.data, &b.data);
            let cmp = match self.sort {
                Column::Name => asc(a.name_key.cmp(&b.name_key)),
                Column::Publisher => a
                    .publisher_key
                    .is_empty()
                    .cmp(&b.publisher_key.is_empty())
                    .then_with(|| asc(a.publisher_key.cmp(&b.publisher_key))),
                Column::Version => d
                    .version
                    .is_empty()
                    .cmp(&e.version.is_empty())
                    .then_with(|| asc(version_compare(&d.version, &e.version))),
                Column::Size => d
                    .kib
                    .is_none()
                    .cmp(&e.kib.is_none())
                    .then_with(|| asc(d.kib.cmp(&e.kib))),
                Column::Date => d
                    .date
                    .is_empty()
                    .cmp(&e.date.is_empty())
                    .then_with(|| asc(d.date.cmp(&e.date))),
            };
            cmp.then_with(|| a.name_key.cmp(&b.name_key))
                .then_with(|| x.cmp(&y))
        });
    }
}

#[cfg(test)]
pub fn fixture(name: &str, publisher: &str, version: &str, kib: Option<u64>, user: bool) -> Entry {
    Entry {
        source: Source {
            user,
            view: 0,
            key: name.to_owned(),
        },
        name: name.into(),
        publisher: publisher.into(),
        version: version.into(),
        kib,
        date: "2026-03-18".into(),
        component: false,
        installer: false,
        command: String::new(),
        icon: String::new(),
        location: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn sample() -> Catalog {
        let mut c = Catalog::default();
        let mut hidden = fixture("隐藏", "Example", "", Some(1), true);
        hidden.component = true;
        c.replace(
            vec![
                fixture("甲文档", "Studio", "3.10", Some(2048), true),
                fixture("Beta", "Studio", "3.9", None, false),
                fixture("Omega", "Gamma", "3.7", Some(1024), false),
                hidden,
            ]
            .into_iter()
            .map(Item::new)
            .collect(),
        );
        c
    }
    #[test]
    fn date_validation() {
        assert_eq!(display_date("20240229"), "2024-02-29");
        assert_eq!(display_date("2025-02-29"), "");
        assert_eq!(display_date("2026/13/99"), "");
        assert_eq!(display_date("非日期"), "");
    }
    #[test]
    fn filter_scope_and_counts() {
        let mut c = sample();
        assert_eq!((c.visible.len(), c.total_kib, c.known_sizes), (3, 3072, 2));
        c.scope = Scope::Personal;
        c.query = " STUdio   文档 3.1".into();
        c.rebuild();
        assert_eq!(c.visible, [0]);
        c.scope = Scope::Machine;
        c.rebuild();
        assert!(c.visible.is_empty());
        c.scope = Scope::All;
        c.query.clear();
        c.show_components = true;
        c.rebuild();
        assert_eq!(c.visible.len(), 4);
    }
    #[test]
    fn sorting_and_missing_values() {
        let mut c = sample();
        c.set_sort(Column::Size);
        assert_eq!(c.visible, [0, 2, 1]);
        c.set_sort(Column::Size);
        assert_eq!(c.visible, [2, 0, 1]);
        c.set_sort(Column::Version);
        assert_eq!(c.visible, [2, 1, 0]);
        assert_eq!(size(Some(1536)), "1.5 MB");
        assert_eq!(size(None), "—");
    }
}
