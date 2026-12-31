//! One observation per physical reference. Group order and display names
//! must not affect comparison. Only typed pre-scan targets can be re-probed.
use super::*;
use crate::cleanup::{Stamp, files, keys, rules};
use deep::Kind;
use std::io;

impl Target {
    pub(in crate::cleanup) fn kind(&self) -> Kind {
        match self {
            Self::Folder(_) | Self::VerifiedFolder(..) => Kind::Folder,
            Self::VerifiedKey(k) if rules::app_path(k) => Kind::AppPath,
            Self::Key(_) | Self::VerifiedKey(_) | Self::Install(_) => Kind::Preferences,
            Self::Run(_) | Self::StartupLink(_) => Kind::Startup,
            Self::Shortcut(_) | Self::UninstallLink(_) | Self::Retired(_) => Kind::Shortcut,
            Self::Task(_) => Kind::Task,
            Self::Service(unit) if unit.driver() => Kind::Driver,
            Self::Service(_) => Kind::Service,
            Self::Binding(b) => b.kind(),
        }
    }

    // "Not found" on a reachable volume or a known key is distinct from
    // failing an allowlist test, an unavailable service, or an access error.
    fn missing(&self, original: &Stamp) -> bool {
        let absent = |err: io::Error| err.kind() == io::ErrorKind::NotFound;
        let open =
            |k: &crate::cleanup::KeyPath| keys::Reader::open(k.user, k.physical_view(), &k.path);
        match self {
            Self::Folder(path)
            | Self::VerifiedFolder(path, _)
            | Self::Shortcut(path)
            | Self::UninstallLink(path)
            | Self::StartupLink(path) => files::pin_missing(path).is_ok_and(|pins| {
                // The same drive letter can now refer to a different disk.
                let volume = original.identity.get(..8);
                pins.first()
                    .and_then(|p| files::stamp(p).ok())
                    .is_some_and(|s| volume.is_some_and(|v| s.identity.starts_with(v)))
            }),
            Self::Key(k) | Self::VerifiedKey(k) => open(k).is_err_and(absent),
            Self::Install(s) => match open(&s.key) {
                Err(e) => absent(e),
                Ok(reader) => {
                    s.key.user
                        && ["Path", "Path64"]
                            .iter()
                            .all(|field| matches!(reader.raw(field), Ok(None)))
                }
            },
            Self::Run(v) => match keys::Reader::open(v.user, v.view, keys::RUN) {
                Ok(reader) => matches!(reader.raw(&v.name), Ok(None)),
                Err(e) => absent(e),
            },
            Self::Retired(_) | Self::Task(_) | Self::Binding(_) | Self::Service(_) => false,
        }
    }
    fn filesystem(&self) -> bool {
        matches!(
            self,
            Self::Folder(_)
                | Self::VerifiedFolder(..)
                | Self::Shortcut(_)
                | Self::UninstallLink(_)
                | Self::StartupLink(_)
        )
    }
}

pub(super) struct Observation {
    address: String,
    kind: Kind,
    state: &'static str,
    evidence: Arc<str>,
    protected: bool,
    reference: Option<Arc<str>>,
    target: Option<(Target, Stamp)>,
}
#[derive(Default)]
pub(super) struct Snapshot {
    pub tracking: crate::cleanup::tracking::Evidence,
    pub proofs: deep::retired::Proofs,
    pub apps: HashMap<Source, HashMap<String, Observation>>,
    owners: HashMap<String, Source>,
    pub warning: String,
    partial: bool,
}

impl Snapshot {
    fn push(&mut self, owner: &Source, obs: Observation) {
        let address = obs.address.to_lowercase();
        self.owners.insert(address.clone(), owner.clone());
        self.apps
            .entry(owner.clone())
            .or_default()
            .insert(address, obs);
    }

    pub fn read(scan: &Scan) -> Self {
        let mut out = Self {
            tracking: scan.tracking.clone(),
            warning: scan.deep.warning(),
            proofs: if scan.skipped == 0 && !scan.deep.truncated {
                scan.deep.links.proofs.clone()
            } else {
                Default::default()
            },
            partial: scan.deep.truncated || scan.deep.unreadable > 0 || scan.skipped > 0,
            ..Self::default()
        };
        if scan.skipped > 0 {
            out.warning.push_str(&format!("跳过 {} 项。", scan.skipped));
        }
        for c in &scan.items {
            let state = if c.deep_match() {
                "深度匹配"
            } else if c.direct() {
                "登记匹配"
            } else {
                "名称匹配"
            };
            out.push(
                &c.entry.source,
                Observation {
                    address: c.detail(),
                    kind: c.target.kind(),
                    state,
                    evidence: format!(
                        "{}\n{}{}{}",
                        c.evidence(),
                        scan.installation_basis(c)
                            .map(|s| format!("{s}\n"))
                            .unwrap_or_default(),
                        scan.deep
                            .links
                            .proofs
                            .basis(c)
                            .map(|why| format!("{why}\n"))
                            .unwrap_or_default(),
                        c.review_context()
                    )
                    .into(),
                    protected: false,
                    target: Some((c.target.clone(), c.stamp.clone())),
                    reference: None,
                },
            );
        }
        for f in &scan.deep.findings {
            // A group may contain thousands of references. Share the explanation
            // and don't repeat every other address in each detail row.
            let reference: Option<Arc<str>> =
                f.reference.as_ref().map(|r| r.target.as_str().into());
            let group = f.reference.as_ref().filter(|_| !f.additional.is_empty());
            let common = group.map_or(&f.reason, |g| &g.common);
            let source = f.evidence();
            let mut explanations = HashMap::<&str, Arc<str>>::new();
            for (index, address) in std::iter::once(&f.address).chain(&f.additional).enumerate() {
                let limit = group
                    .and_then(|g| g.limits.get(index))
                    .copied()
                    .unwrap_or_default();
                let evidence = explanations.entry(limit).or_insert_with(|| {
                    let sep = if limit.is_empty() { "" } else { "\n" };
                    format!("{source}\n{common}{sep}{limit}").into()
                });
                out.push(
                    &f.source,
                    Observation {
                        address: address.clone(),
                        kind: f.kind,
                        state: if f.protected {
                            "自动保护"
                        } else {
                            "只读线索"
                        },
                        evidence: evidence.clone(),
                        protected: f.protected,
                        target: None,
                        reference: reference.clone(),
                    },
                );
            }
        }
        out
    }

    pub fn veto(&self, c: &Candidate) -> Option<&'static str> {
        let key = c.detail().to_lowercase();
        let source = &c.entry.source;
        if self.owners.get(&key).is_some_and(|s| s != source) {
            return Some("前后两次扫描将同一位置关联到不同的软件登记，无法确认独占。");
        }
        let previous = self.apps.get(source).and_then(|rows| rows.get(&key));
        if !c.retired()
            && (self.proofs.previous_link(&key)
                || matches!(c.target, Target::Shortcut(_) | Target::UninstallLink(_))
                    && previous.is_some_and(|p| p.kind == Kind::Shortcut && p.target.is_none()))
        {
            return Some("原位置需完整核实卸载前证据和文件状态，不能退回普通匹配。");
        }
        if !c.direct() && !c.deep_match() && previous.is_none_or(|p| p.target.is_none()) {
            return Some("卸载前没有同一目标的可核实记录，仅靠名称无法确认归属，已保护。");
        }
        let previous = previous?;
        if previous.protected {
            return Some("卸载前该位置受到保护，本次仍需保留，不能仅凭卸载登记消失解除保护。");
        }
        let (old, stamp) = previous.target.as_ref()?;
        if matches!(c.target, Target::Key(_)) && (old != &c.target || stamp != &c.stamp) {
            return Some("同名设置键的匹配依据或修改时间发生变化，无法排除新建或其他软件写入。");
        }
        if old.filesystem() && c.target.filesystem() {
            // Folder and shortcut stamps start with the volume, file ID
            // and birth time. Any additional manifest hash can change.
            if stamp
                .identity
                .get(..40)
                .is_none_or(|id| !c.stamp.identity.starts_with(id))
            {
                return Some("同一路径的文件或目录标识已变化，可能已被替换，保留新内容。");
            }
        } else if matches!(old, Target::VerifiedKey(k) if rules::app_path(k))
            && keys::alias_parts(&stamp.identity) != keys::alias_parts(&c.stamp.identity)
        {
            return Some("应用路径登记或目标程序已变化，原证据不再适用。");
        }
        None
    }
}

fn target_change(a: &Observation, b: &Observation) -> &'static str {
    let (Some((old, first)), Some((new, last))) = (&a.target, &b.target) else {
        return "可核实的目标发生变化，请核对两次的归属依据。";
    };
    if old != new {
        return "原位置的目标或核实条件发生变化。";
    }
    if old.filesystem() {
        return match old {
            Target::VerifiedFolder(..) if first.identity != last.identity => {
                "目录标识相同，目录内的文件清单、内容或文件属性发生变化。"
            }
            Target::Folder(_) | Target::VerifiedFolder(..) => {
                "目录标识相同，最后修改时间发生变化。不能据此判断具体增删了哪些文件。"
            }
            _ if first.identity != last.identity => "快捷方式的文件标识相同，文件内容发生变化。",
            _ => "快捷方式的最后修改时间发生变化。",
        };
    }
    match old {
        Target::Run(_) => "启动值或对应的登记信息发生变化。",
        Target::Binding(_) => "核实的登记值或关联信息发生变化。",
        Target::Service(_) => "服务配置或相关登记发生变化。",
        Target::Task(_) => "任务定义或任务状态发生变化。",
        _ if first.identity == last.identity => "注册表键的最后写入时间发生变化。",
        _ => "设置内容或相关的路径核实依据发生变化。",
    }
}

pub(super) fn compare(
    before: Option<&Observation>,
    after: Option<&Observation>,
    old: &Snapshot,
    new: &Snapshot,
) -> Item {
    use Change::*;
    let row = after.or(before).expect("union of two observation sets");
    let id = row.address.to_lowercase();
    let (change, note) = match (before, after) {
        (Some(a), Some(b)) if a.state != b.state || a.kind != b.kind => {
            (Changed, "匹配类别或保护条件发生变化，按当前证据核对。")
        }
        (Some(a), Some(b)) if a.reference != b.reference => {
            (Changed, "引用指向的程序路径或可核实的目标发生变化。")
        }
        (Some(a), Some(b)) if a.target != b.target => (Changed, target_change(a, b)),
        (Some(_), Some(_)) => (
            Present,
            "两个时点都检出此位置，未逐项比较文件内容或个人设置。",
        ),
        (Some(_), None) if new.owners.contains_key(&id) => {
            (Uncertain, "同一位置在本次扫描中关联到了另一条软件登记。")
        }
        (Some(a), None) if a.target.as_ref().is_some_and(|(t, stamp)| t.missing(stamp)) => (
            Missing,
            "已直接复查原位置，确认该目标不存在。无法据此判断由哪个进程移除。",
        ),
        (Some(_), None) if new.partial => (Uncertain, "本次扫描不完整，不能确认原位置是否仍存在。"),
        (Some(_), None) => (
            NotSeen,
            "未再次匹配，可能因引用、读取权限或识别条件变化。未确认删除。",
        ),
        (None, Some(_)) if old.partial || old.owners.contains_key(&id) => (
            Uncertain,
            "卸载前扫描不完整或当时归属不同，不能确定出现时间。",
        ),
        (None, Some(_)) => (
            OnlyAfter,
            "仅卸载后检出，可能是匹配条件发生变化，无法确认创建时间或创建者。",
        ),
        (None, None) => unreachable!(),
    };
    Item {
        kind: row.kind.label(),
        address: row.address.clone(),
        change,
        old: before.map_or("未检出", |a| a.state),
        new: after.map_or(
            if change == Missing {
                "已确认缺失"
            } else {
                "未检出"
            },
            |a| a.state,
        ),
        had_after: after.is_some(),
        earlier_evidence: before
            .filter(|a| change == Changed && a.evidence != row.evidence)
            .map(|a| a.evidence.clone()),
        note,
        evidence: row.evidence.clone(),
    }
}
