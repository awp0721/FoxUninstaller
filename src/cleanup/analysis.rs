//! Session-only observations. Never reconstruct a cleanup target from a
//! displayed address. A prior observation alone cannot authorize a move.
mod observation;
#[cfg(test)]
mod tests;
#[cfg(test)]
pub(super) use tests::baseline;
#[cfg(test)]
pub(crate) use tests::example;

use super::{
    Candidate, Entry, KeepList, Mode, Roots, Scan, Target, deep, registry, space::uninstall,
};
use crate::{
    catalog::{self, Source},
    local,
};
use observation::Snapshot;
use std::{
    collections::{HashMap, HashSet},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

pub(crate) struct Baseline {
    started: String,
    entries: HashMap<Source, Entry>,
    snapshot: Snapshot,
    usage: uninstall::Baseline,
    batch: bool,
}

impl Baseline {
    pub(super) fn check_links(&self, scan: &mut Scan) {
        self.snapshot.proofs.recheck(scan, |app| {
            self.recorded(app) && registry::absent(&app.source)
        });
        self.snapshot.tracking.after(scan);
    }
    pub(super) fn link_ready(&self, c: &Candidate, guard: &super::rules::Guard) -> bool {
        self.recorded(&c.entry) && self.snapshot.proofs.ready(c, guard)
    }
    pub(super) fn link_current(&self, c: &Candidate, roots: &Roots) -> bool {
        self.recorded(&c.entry) && self.snapshot.proofs.current(c, roots)
    }
    pub(super) fn blocked(&self, apps: &[Entry], catalog: &[Entry]) -> HashSet<Source> {
        self.usage.blocked(apps, catalog)
    }
    pub fn recorded(&self, entry: &Entry) -> bool {
        self.entries.get(&entry.source) == Some(entry)
    }
}

pub(crate) fn capture(
    entries: &[Entry],
    catalog: &[Entry],
    cancel: &AtomicBool,
    measuring: impl FnOnce(),
) -> Option<Baseline> {
    let stopped = || cancel.load(Ordering::Relaxed);
    if stopped() || entries.is_empty() {
        return None;
    }
    let started = local::timestamp();
    let mut scan = super::inspect_until(
        entries,
        Mode::Preview,
        &Roots::system(),
        catalog,
        true,
        Some(cancel),
    );
    if stopped() {
        return None;
    }
    super::tracking::Evidence::before(&mut scan, entries, Mode::Preview);
    measuring();
    let usage = uninstall::capture(entries, catalog, &stopped);
    if stopped() {
        return None;
    }
    let batch = entries.len() > 1;
    let entries: HashMap<_, _> = entries
        .iter()
        .filter(|e| scan.inspected.contains(&e.source) && registry::unchanged(e))
        .map(|e| (e.source.clone(), e.clone()))
        .collect();
    Some(Baseline {
        started,
        entries,
        snapshot: Snapshot::read(&scan),
        usage,
        batch,
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Change {
    Changed,
    OnlyAfter,
    Present,
    Missing,
    NotSeen,
    Uncertain,
}
impl Change {
    pub fn label(self) -> &'static str {
        match self {
            Self::Missing => "确认缺失",
            Self::Present => "仍检出",
            Self::Changed => "有变化",
            Self::OnlyAfter => "仅后检出",
            Self::NotSeen => "未再检出",
            Self::Uncertain => "待核实",
        }
    }
}

pub(crate) struct Item {
    pub had_after: bool,
    pub earlier_evidence: Option<Arc<str>>,
    pub address: String,
    pub kind: &'static str,
    pub change: Change,
    pub old: &'static str,
    pub new: &'static str,
    pub note: &'static str,
    pub evidence: Arc<str>,
}
#[derive(Default, Debug, Clone, PartialEq, Eq)]
pub(crate) struct Counts {
    pub missing: usize,
    pub present: usize,
    pub changed: usize,
    pub only_after: usize,
    pub not_seen: usize,
    pub unknown: usize,
}
impl Counts {
    fn add(&mut self, change: Change) {
        *match change {
            Change::Missing => &mut self.missing,
            Change::Present => &mut self.present,
            Change::Changed => &mut self.changed,
            Change::OnlyAfter => &mut self.only_after,
            Change::NotSeen => &mut self.not_seen,
            Change::Uncertain => &mut self.unknown,
        } += 1;
    }
    pub fn summary(&self) -> String {
        format!(
            "确认缺失 {}　仍检出 {}　有变化 {}\n仅后检出 {}　未再检出 {}　待核实 {}",
            self.missing, self.present, self.changed, self.only_after, self.not_seen, self.unknown
        )
    }
}

pub(crate) struct Subject {
    pub name: String,
    pub version: String,
    pub scope: String,
    pub publisher: String,
    pub registration: &'static str,
    pub usage: uninstall::Delta,
    pub counts: Counts,
    pub items: Vec<Item>,
}

pub(crate) struct Report {
    pub time: String,
    pub counts: Counts,
    pub subjects: Vec<Subject>,
    pub warning: String,
    pub batch: bool,
    pub selectable: usize,
    pub kept: usize,
    pub protected: usize,
    pub readonly: usize,
    pub shared: usize,
    tags: HashMap<Source, HashMap<String, Change>>,
}
impl Report {
    pub fn candidate_tag(&self, c: &Candidate) -> Option<Change> {
        self.tag(&c.entry.source, &c.detail())
    }
    pub fn tag(&self, source: &Source, address: &str) -> Option<Change> {
        self.tags.get(source)?.get(&address.to_lowercase()).copied()
    }
    pub fn receipt(&self) -> String {
        // No addresses, registry data, task names, command lines or executable
        // identities enter history. A receipt is not an operation token.
        let mut text = format!(
            "{}\n{}\n可供核对 {} 项，保留清单 {} 项，自动保护 {} 组，只读线索 {} 组，路径重叠 {} 处。",
            self.time,
            self.counts.summary(),
            self.selectable,
            self.kept,
            self.protected,
            self.readonly,
            self.shared
        );
        if self.batch {
            text.push_str("\n按整批时间段比较，仅统计已复核的登记，无法将变化归因到单个卸载器。");
        }
        if let [one] = self.subjects.as_slice() {
            text.push_str(&format!("\n{}\n{}", one.registration, one.usage.brief));
        }
        if !self.warning.is_empty() {
            text.push_str(&format!("\n{}", self.warning));
        }
        text.push_str("\n按位置计数。未再检出不代表已删除，变化不能证明归属。");
        text
    }
}

// Start only from the post-uninstall scan. Preserve prior catalog exclusions
// even after the window has refreshed or the user requests another scan.
pub(crate) fn after(before: &Baseline, apps: &[Entry], catalog: &[Entry], keep: &KeepList) -> Scan {
    let mut scan = super::scan(apps, Mode::After, catalog);
    let usage = uninstall::compare(&before.usage, apps, catalog);
    before.check_links(&mut scan);
    let verified: HashSet<_> = apps
        .iter()
        .filter(|e| scan.inspected.contains(&e.source) && registry::absent(&e.source))
        .map(|e| e.source.clone())
        .collect();
    let report = compare(before, apps, &mut scan, keep, usage, &verified);
    scan.analysis = Some(Arc::new(report));
    scan
}

fn compare(
    before: &Baseline,
    apps: &[Entry],
    scan: &mut Scan,
    keep: &KeepList,
    mut usage: HashMap<Source, uninstall::Delta>,
    verified: &HashSet<Source>,
) -> Report {
    let mut invalid = HashSet::new();
    for app in apps {
        if !verified.contains(&app.source) || !before.recorded(app) {
            invalid.insert(app.source.clone());
        }
    }
    // A replacement or a new owner can still satisfy a name-only match.
    // Drop these candidates before the UI assigns any selection indices.
    let old = &before.snapshot;
    let mut blocked = KeepList::default();
    let mut reasons = scan
        .items
        .iter()
        .map(|c| {
            let source = &c.entry.source;
            let why = if invalid.contains(source) {
                Some("卸载前后登记无法完整核实，已保留本次匹配。")
            } else if usage.get(source).is_some_and(|u| u.replaced) {
                Some("原安装目录已被替换、重定向或由其他软件使用，已保护该软件的匹配项。")
            } else {
                old.veto(c)
            };
            if why.is_some()
                && let Some(p) = c.keep_path()
            {
                blocked.add(p);
            }
            why
        })
        .collect::<Vec<_>>()
        .into_iter();
    // The parent may still pass its own checks when a menu entry has
    // been replaced. Compute all vetoes first, regardless of scan order.
    scan.items.retain(|c| {
        let source = &c.entry.source;
        let why = reasons.next().flatten().or_else(|| {
            c.kept(&blocked)
                .then_some("与前后核实中受保护的路径重叠，不能一起隔离。")
        });
        if let Some(reason) = why {
            scan.deep.findings.push(deep::Finding {
                source: source.clone(),
                app: c.entry.name.clone(),
                kind: c.target.kind(),
                address: c.detail(),
                additional: vec![],
                reason: reason.into(),
                protected: true,
                reference: None,
            });
            return false;
        }
        true
    });
    let now = Snapshot::read(scan);
    let mut warning = String::new();
    for (stage, snapshot) in [("卸载前", old), ("卸载后", &now)] {
        if !snapshot.warning.is_empty() {
            warning.push_str(&format!("{stage}{}", snapshot.warning));
        }
    }
    if !invalid.is_empty() {
        warning.push_str(&format!(
            "有 {} 款软件的登记无法核实，已跳过对比。",
            invalid.len()
        ));
    }
    let mut counts = Counts::default();
    let mut subjects = Vec::new();
    let mut tags = HashMap::new();
    let mut seen = HashSet::new();
    for app in apps {
        let source = &app.source;
        if !seen.insert(source) {
            continue;
        }
        let mut rows = Vec::new();
        let mut subtotal = Counts::default();
        let valid = !invalid.contains(source);
        let mut labels = HashMap::new();
        if valid {
            let initial = old.apps.get(source);
            let final_set = now.apps.get(source);
            let mut classify =
                |id: &String,
                 a: Option<&observation::Observation>,
                 b: Option<&observation::Observation>| {
                    let row = observation::compare(a, b, old, &now);
                    labels.insert(id.clone(), row.change);
                    counts.add(row.change);
                    subtotal.add(row.change);
                    rows.push(row);
                };
            for (id, a) in initial.into_iter().flatten() {
                classify(id, Some(a), final_set.and_then(|m| m.get(id)));
            }
            for (id, b) in final_set.into_iter().flatten() {
                if !initial.is_some_and(|m| m.contains_key(id)) {
                    classify(id, None, Some(b));
                }
            }
        }
        rows.sort_by(|a, b| (a.change, a.kind, &a.address).cmp(&(b.change, b.kind, &b.address)));
        tags.insert(source.clone(), labels);
        let registration = if !verified.contains(source) {
            "原卸载登记仍存在或无法核实，未计算变化。"
        } else if !valid {
            "缺少同一版本的卸载前记录，未计算变化。"
        } else {
            "卸载登记　卸载前存在 → 本次复查已不存在。"
        };
        subjects.push(Subject {
            name: app.name.clone(),
            version: catalog::known(&app.version).into(),
            publisher: catalog::known(&app.publisher).into(),
            scope: format!(
                "{} · {} 位视图",
                app.scope(),
                if source.view == super::KEY_WOW64_32KEY {
                    32
                } else {
                    64
                }
            ),
            registration,
            counts: subtotal,
            items: rows,
            usage: if valid {
                usage.remove(source).unwrap_or_default()
            } else {
                uninstall::Delta::default()
            },
        });
    }
    let protected = scan.deep.findings.iter().filter(|f| f.protected).count();
    let kept = scan.items.iter().filter(|c| c.kept(keep)).count();
    Report {
        time: format!("{} → {}", before.started, local::timestamp()),
        subjects,
        tags,
        counts,
        warning,
        batch: before.batch || apps.len() > 1,
        selectable: scan.items.len() - kept,
        kept,
        protected,
        readonly: scan.deep.findings.len() - protected,
        shared: scan.shared.len(),
    }
}
