//! Explicit installation intervals. Saved addresses are comparison keys only.
//! Only freshly discovered, typed cleanup candidates can reach the journal.
mod inventory;
mod ownership;
mod store;
pub(crate) use store::revision;
#[cfg(test)]
mod tests;

use super::{
    Candidate, Entry, Guard, Mode, Roots, Scan, Target, deep, files, keys, registry, rules,
};
use crate::{catalog::Source, local};
pub(super) use ownership::Evidence;
use std::collections::{BTreeMap, BTreeSet, HashMap};

const APP: &str = "软件登记";
const DIRECTORY: &str = "程序目录";
const PROGRAM: &str = "程序文件";
const LINK: &str = "快捷方式";
const SETTINGS: &str = "设置键";
const START: &str = "启动项";
const ALIAS: &str = "应用路径";
const TASK: &str = "计划任务";
const SERVICE: &str = "系统服务";
const DRIVER: &str = "驱动";
const ADDED: &str = "新增";
const REMOVED: &str = "已移除";
const CHANGED: &str = "有变化";
const UNKNOWN: &str = "待核实";
const MAX_ROWS: usize = 24000;
const MAX_CHANGES: usize = 4096;
const MAX_HISTORY: usize = 12;

#[derive(Default)]
struct Snapshot {
    time: String,
    rows: BTreeMap<String, Row>,
    gaps: BTreeSet<String>,
}

struct Row {
    kind: String,
    address: String,
    stamp: String,
    summary: String,
}

pub(crate) struct Change {
    pub kind: String,
    pub address: String,
    pub state: String,
    pub before: String,
    pub after: String,
    pub basis: String,
    // Binds the target class and its full stamp, never an action or a command.
    proof: String,
}

impl Change {
    pub fn matched(&self) -> bool {
        !self.proof.is_empty()
    }
}

pub(crate) struct Session {
    pub start: String,
    pub end: String,
    pub changes: Vec<Change>,
    pub issues: Vec<String>,
    owner: String,
    pub name: String,
    pub decision: String,
}

#[derive(Default)]
pub(crate) struct Book {
    pending: Option<Snapshot>,
    pub history: Vec<Session>,
    revision: Option<String>,
}

fn source(s: &Source) -> String {
    inventory::key_name(s.user, s.view, &format!(r"{}\{}", registry::ROOT, s.key))
}

fn fingerprint(value: impl std::fmt::Debug) -> String {
    local::sha256(format!("{value:?}").as_bytes()).unwrap_or_default()
}

fn display(r: &Row) -> String {
    if r.stamp.is_empty() {
        return "无法完整读取".to_owned();
    }
    format!(
        "{}　·　指纹 {}",
        r.summary,
        r.stamp.get(7..19).unwrap_or("未知")
    )
}

fn difference(before: &Snapshot, after: &Snapshot) -> Session {
    let mut changes = vec![];
    let gaps: BTreeSet<_> = before.gaps.union(&after.gaps).cloned().collect();
    let mut issues: Vec<_> = gaps.iter().cloned().collect();
    let mut ids: Vec<_> = before
        .rows
        .keys()
        .chain(after.rows.keys())
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    // A noisy program directory must not evict the registration itself.
    ids.sort_by_key(|id| {
        !matches!(
            after
                .rows
                .get(*id)
                .or_else(|| before.rows.get(*id))
                .unwrap()
                .kind
                .as_str(),
            APP | inventory::RAW
        )
    });
    for id in ids {
        let a = before.rows.get(id);
        let b = after.rows.get(id);
        let r = b.or(a).unwrap();
        let incomplete = gaps.contains(&r.kind)
            || (r.kind == inventory::CHILD
                && (!inventory::covered(before, id) || !inventory::covered(after, id)))
            || gaps.contains("项目上限")
            || a.into_iter().chain(b).any(|v| v.stamp.is_empty());
        let kind = match (a, b) {
            (Some(x), Some(y))
                if x.stamp == y.stamp && x.kind == y.kind && x.address == y.address =>
            {
                continue;
            }
            _ if incomplete => UNKNOWN,
            (None, Some(_)) => ADDED,
            (Some(_), None) => REMOVED,
            _ => CHANGED,
        };
        if changes.len() == MAX_CHANGES {
            issues.push("变化过多，明细已截断".into());
            break;
        }
        let missing = if incomplete {
            "无法确认"
        } else {
            "未检出"
        };
        changes.push(Change {
            kind: r.kind.clone(),
            address: r.address.clone(),
            state: kind.into(),
            before: a.map(display).unwrap_or_else(|| missing.to_owned()),
            after: b.map(display).unwrap_or_else(|| missing.to_owned()),
            proof: String::new(),
            basis: String::new(),
        });
    }
    Session {
        start: before.time.clone(),
        end: after.time.clone(),
        changes,
        issues,
        owner: String::new(),
        name: String::new(),
        decision: String::new(),
    }
}

#[derive(Clone, Copy)]
pub(crate) enum Action {
    Open,
    Start,
    Finish,
    Cancel,
    Clear,
}

impl Book {
    pub fn pending(&self) -> Option<(&str, usize, Vec<String>)> {
        self.pending.as_ref().map(|s| {
            (
                s.time.as_str(),
                s.rows.len(),
                s.gaps.iter().cloned().collect(),
            )
        })
    }

    // Carry only the revision out of the dialog. Never hold the write mutex
    // while enumerating files, querying the scheduler, or awaiting the user.
    pub fn revision(&self) -> Option<String> {
        self.revision.clone()
    }

    pub fn run(action: Action, expected: Option<String>) -> Result<Self, String> {
        if matches!(action, Action::Clear) {
            store::clear(&expected)?;
            return Ok(Self::default());
        }
        let mut book = store::read()?;
        if matches!(action, Action::Open) {
            return Ok(book);
        }
        if book.revision != expected {
            return Err(store::STALE.into());
        }
        match action {
            Action::Start if book.pending.is_none() => {
                let (before, _) = inventory::capture(&Roots::system())?;
                book.pending = Some(before);
            }
            Action::Finish if book.pending.is_some() => {
                let before = book.pending.take().unwrap();
                let roots = Roots::system();
                let (after, apps) = inventory::capture(&roots)?;
                let mut session = difference(&before, &after);
                session.attribute(&before, &after, &apps, &roots);
                session
                    .changes
                    .sort_by_key(|v| (!v.matched(), v.kind != APP, v.kind.clone()));
                book.history.insert(0, session);
                book.history.truncate(MAX_HISTORY);
            }
            Action::Cancel if book.pending.is_some() => book.pending = None,
            _ => return Err(store::STALE.into()),
        }
        store::save(&mut book)?;
        Ok(book)
    }
}
