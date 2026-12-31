//! A time interval alone never grants ownership. Match a single registered
//! instance to a newly created program root, then intersect independently
//! verified targets at installation, preflight, post-scan and isolation.
use super::*;
use crate::cleanup::{Contents, KeepList};
use std::slice::from_ref;

const UNCERTAIN: &str = "安装追踪无法排除同时安装、升级、登记复用或读取缺口，继续保护。";
const OLD: &str =
    "安装追踪未证实这是本次独占新增项。原有内容、安装后新增项及仅按名称匹配的目录或设置继续保护。";
const REPLACED: &str =
    "软件登记、程序文件或安装目录身份与安装档案不符，可能已升级或重装，继续保护。";
const CHANGED_ITEM: &str = "同一位置的对象类型、身份或内容已变化，原安装证据失效，继续保护。";
const STALE: &str = "安装档案在核对期间已变化或无法读取，请重新预检。";
const SHARED: &str = "其他安装记录也涉及这个位置，无法确认独占。";
const SAME: &str = "安装追踪确认此位置在单一软件安装期间新增，已与安装结束时的对象类型、身份和独立归属证据逐项核对。";

fn identity(app: &Entry) -> Option<String> {
    let home = app.location.as_deref()?;
    let plan = crate::command::plan(app).ok()?;
    let (exe, _) = crate::command::icon_location(&app.icon)?;
    if !rules::segment(home.file_name()?.to_str()?)
        || !crate::command::local_drive(home)
        || !files::fixed(home.ancestors().last()?)
        || ![&plan.file, &exe].into_iter().all(|file| {
            file != home && rules::below(&rules::reference_path(home), &rules::reference_path(file))
        })
        || !deep::verified::single_source(app)
        || !registry::unchanged(app)
    {
        return None;
    }
    let a = files::product::pin_image(&exe)?;
    let b = files::product::pin_image(&plan.file)?;
    if a.id == "missing" || b.id == "missing" {
        return None;
    }
    let key = keys::Reader::open(
        app.source.user,
        app.source.view,
        &format!(r"{}\{}", registry::ROOT, app.source.key),
    )
    .ok()?;
    let digest = fingerprint((
        app,
        files::inspect(home).ok()?.identity,
        key.last_write().ok()?,
        a.id,
        b.id,
    ));
    (!digest.is_empty()).then_some(digest)
}

// Bind the post-install snapshot to the later independent deep scan. A
// replacement during either pass must not acquire a grant for the old row.
fn observed(c: &Candidate, r: &Row) -> bool {
    if r.address != c.detail() || r.stamp.is_empty() || r.kind == inventory::CHILD {
        return false;
    }
    match &c.target {
        Target::Shortcut(_)
        | Target::UninstallLink(_)
        | Target::Retired(_)
        | Target::StartupLink(_) => {
            matches!(r.kind.as_str(), LINK | START) && r.stamp == fingerprint(&c.stamp)
        }
        Target::VerifiedFolder(path, _) => files::inspect(path).is_ok_and(|s| {
            c.stamp.identity.starts_with(&s.identity)
                && r.stamp == fingerprint((s.identity, s.revision))
        }),
        Target::Run(run) => {
            r.kind == START
                && keys::Reader::open(run.user, run.view, keys::RUN)
                    .and_then(|k| k.raw(&run.name))
                    .ok()
                    .flatten()
                    .is_some_and(|raw| {
                        r.stamp == fingerprint(&raw)
                            && run.inspect().is_ok_and(|(s, _)| s == c.stamp)
                    })
        }
        Target::Task(path) => {
            r.kind == TASK && deep::tasks::matches_inventory(path, &r.stamp, &c.stamp)
        }
        Target::VerifiedKey(key) => {
            matches!(r.kind.as_str(), SETTINGS | ALIAS)
                && keys::Reader::open(key.user, key.physical_view(), &key.path)
                    .and_then(|k| k.last_write())
                    .is_ok_and(|n| r.stamp == fingerprint(n))
                && c.target.probe(&mut files::Probe::default()).as_ref().ok() == Some(&c.stamp)
        }
        Target::Install(s) if !s.key.user => {
            r.kind == SETTINGS
                && keys::Reader::open(false, s.key.view, &s.key.path)
                    .and_then(|k| k.last_write())
                    .is_ok_and(|n| r.stamp == fingerprint(n))
                && c.target.probe(&mut files::Probe::default()).as_ref().ok() == Some(&c.stamp)
        }
        _ => false,
    }
}

fn binding(c: &Candidate) -> Option<String> {
    // No blanket moves of a tree or settings hive. A new service, driver,
    // COM server or association stays diagnostic in installation tracking.
    match &c.target {
        Target::Shortcut(_)
        | Target::UninstallLink(_)
        | Target::Retired(_)
        | Target::StartupLink(_)
        | Target::Run(_)
        | Target::Task(_)
        | Target::VerifiedKey(_)
        | Target::Install(_)
        | Target::VerifiedFolder(_, Contents::Empty | Contents::Child | Contents::Cache) => {}
        _ => return None,
    }
    let hash = fingerprint((&c.entry, &c.target, &c.stamp));
    (!hash.is_empty()).then_some(hash)
}

pub(super) fn exclusive<'a>(session: &Session, apps: &'a [Entry]) -> Option<&'a Entry> {
    let mut regs = session.changes.iter().filter(|v| v.kind == APP);
    let row = regs.next()?;
    if regs.next().is_some()
        || row.state != ADDED
        || session.issues.iter().any(|s| {
            matches!(
                s.as_str(),
                APP | inventory::RAW | DIRECTORY | "项目上限" | "扫描范围" | "变化过多，明细已截断"
            )
        })
    {
        return None;
    }
    let mut raw = session.changes.iter().filter(|v| v.kind == inventory::RAW);
    let marker = raw.next()?;
    if raw.next().is_some()
        || marker.state != ADDED
        || marker.address != format!("登记键 {}", row.address)
    {
        return None;
    }
    let app = apps.iter().find(|a| source(&a.source) == row.address)?;
    let home = app.location.as_deref()?;
    let guard = Guard::new(apps.iter());
    if app.component
        || !rules::clean_text(&app.name)
        || !rules::clean_text(&app.publisher)
        || !rules::clean_text(&app.version)
        || guard.shared_name(app, &app.name)
        || guard.conflict(app, &rules::reference_path(home))
        || !session.changes.iter().any(|v| {
            v.kind == DIRECTORY
                && v.state == ADDED
                && v.address
                    .eq_ignore_ascii_case(home.to_str().unwrap_or_default())
        })
    {
        return None;
    }
    Some(app)
}

fn scan_complete(scan: &Scan) -> bool {
    scan.skipped == 0
        && scan.deep.coverage_for_tracking()
        && scan.shared.is_empty()
        && scan.issues.is_empty()
}

impl Session {
    pub(super) fn attribute(
        &mut self,
        before: &Snapshot,
        after: &Snapshot,
        apps: &[Entry],
        roots: &Roots,
    ) {
        let names: Vec<_> = self
            .changes
            .iter()
            .filter(|v| v.kind == APP && v.state != REMOVED)
            .filter_map(|r| apps.iter().find(|e| source(&e.source) == r.address))
            .map(|a| a.name.as_str())
            .collect();
        self.name = names.iter().copied().take(3).collect::<Vec<_>>().join("、");
        if self.name.is_empty() {
            self.name = "未确认新增软件".into()
        }
        if self.changes.iter().any(|c| c.kind == "扫描范围") {
            self.issues.push("扫描范围".into());
        }
        let registrations = self.changes.iter().filter(|c| c.kind == APP).count();
        self.decision = match registrations {
            0 => "没有可核实的新增软件登记。这段时间的变化仅供查看。".into(),
            1 if names.is_empty() => "仅检测到登记被移除，不能据此判断残留归属。".into(),
            1 if self.changes.iter().any(|v|v.kind==APP&&v.state!=ADDED) => "软件登记已经存在或读取不完整，不能将这次更新作为首次安装。".into(),
            1 if self.changes.iter().filter(|v|v.kind==inventory::RAW).count()!=1 => "同期还有其他卸载键变化，无法将这些位置绑定到单一安装。".into(),
            1 => "未同时确认独立新建的程序目录、唯一卸载键和完整软件身份。范围外的安装位置、旧目录及共用路径继续保护。".into(),
            n => format!("同期有 {n} 项软件或组件登记变化，无法把这一时段的变化只归给其中一款。")
        };
        let Some(app) = exclusive(self, apps) else {
            return;
        };
        let Some(id) = identity(app) else {
            self.decision = "缺少可核实的独立安装路径、程序或卸载器，保留所有线索。".into();
            return;
        };
        let Some(home) = app.location.as_ref() else {
            return;
        };
        let Some(key) = home.to_str().map(str::to_lowercase) else {
            return;
        };
        if before.rows.contains_key(&key)
            || !after.rows.get(&key).is_some_and(|r| {
                files::inspect(home).is_ok_and(|v| r.stamp == fingerprint((v.identity, v.revision)))
            })
        {
            return;
        }
        let mut scan = super::super::inspect(from_ref(app), Mode::Preview, roots, apps, true);
        if !scan_complete(&scan) || !scan.inspected.contains(&app.source) {
            self.decision = "完整复核未通过或存在共用目录，本次变化仅供查看。".into();
            return;
        }
        scan.deep.links.track(
            app,
            &Guard::new(apps.iter()),
            roots,
            &mut scan.deep.findings,
            |_| true,
        );
        let links = scan.deep.links.proofs.links_for(app);
        let mut proven = HashMap::new();
        for c in scan.items.iter().cloned().chain(links) {
            let address = c.detail().to_lowercase();
            if &c.entry != app || before.rows.contains_key(&address) {
                continue;
            }
            if after.rows.get(&address).is_some_and(|r| observed(&c, r))
                && let Some(digest) = binding(&c)
            {
                let basis = scan.retired_basis(&c).unwrap_or_else(|| c.reason());
                proven.insert(address, (digest, basis));
            }
        }
        let final_scan = registry::enumerate();
        if id.is_empty()
            || identity(app).as_ref() != Some(&id)
            || final_scan.skipped != 0
            || final_scan.items.len() != apps.len()
            || final_scan.items.iter().any(|i| !apps.contains(&i.data))
        {
            return;
        }
        self.owner = id;
        for v in &mut self.changes {
            if v.state == ADDED
                && let Some((hash, basis)) = proven.remove(&v.address.to_lowercase())
            {
                v.proof = hash;
                v.basis = basis.into();
            }
        }
        self.decision="已核对唯一新增登记、独立新目录、程序和卸载器。只对有独立归属证据的新增位置保留指纹，其余变化继续保护。".into();
    }
}

#[derive(Default, Clone)]
pub(in crate::cleanup) struct Evidence {
    revision: Option<String>,
    rules: HashMap<Source, Profile>,
    failed: bool,
}
#[derive(Default, Clone)]
struct Profile {
    blocked: Option<&'static str>,
    confirmed: HashMap<String, String>,
    conflict: BTreeSet<String>,
}

impl Profile {
    fn veto(&self, c: &Candidate) -> Option<&'static str> {
        if self.blocked.is_some() {
            return self.blocked;
        }
        let key = c.detail().to_lowercase();
        if self.conflict.contains(&key) {
            return Some(SHARED);
        }
        let Some(hash) = self.confirmed.get(&key) else {
            return Some(OLD);
        };
        (binding(c).as_ref() != Some(hash)).then_some(CHANGED_ITEM)
    }
}

impl Book {
    fn profile(&self, app: &Entry) -> Option<Profile> {
        let address = source(&app.source).to_lowercase();
        if self.pending.as_ref().is_some_and(|s| {
            s.rows
                .get(&address)
                .is_none_or(|r| r.kind != APP || r.stamp != fingerprint(app))
        }) {
            return Some(Profile {
                blocked: Some("本次安装追踪尚未结束，请先完成对比。"),
                ..Default::default()
            });
        }
        let i = self.history.iter().position(|s| {
            s.changes
                .iter()
                .any(|v| v.kind == APP && v.address.to_lowercase() == address)
        })?;
        let session = &self.history[i];
        let blocked = if session.owner.is_empty() {
            Some(UNCERTAIN)
        } else if identity(app).as_ref() != Some(&session.owner) {
            Some(REPLACED)
        } else {
            None
        };
        let mut profile = Profile {
            blocked,
            ..Default::default()
        };
        for c in &session.changes {
            if c.matched() && c.state == ADDED {
                profile
                    .confirmed
                    .insert(c.address.to_lowercase(), c.proof.clone());
            }
        }
        for other in &self.history[..i] {
            for v in &other.changes {
                profile.conflict.insert(v.address.to_lowercase());
            }
        }
        Some(profile)
    }
}

impl Evidence {
    pub(in crate::cleanup) fn before(scan: &mut Scan, apps: &[Entry], mode: Mode) {
        Self::review(scan, apps, mode, store::read())
    }
    pub(super) fn review(scan: &mut Scan, apps: &[Entry], mode: Mode, book: Result<Book, String>) {
        let mut ev = Self::default();
        match book {
            Err(_) => ev.failed = true,
            Ok(book) => {
                ev.revision = book.revision.clone();
                for app in apps {
                    if let Some(profile) = book.profile(app) {
                        ev.rules.insert(app.source.clone(), profile);
                    }
                }
            }
        }
        if mode == Mode::Preview && !ev.rules.is_empty() && scan_complete(scan) {
            let catalog = registry::enumerate();
            if catalog.skipped == 0 {
                let guard = Guard::new(catalog.items.iter().map(|i| &i.data));
                let roots = Roots::system();
                for app in apps {
                    if let Some(profile) = ev.rules.get(&app.source) {
                        scan.deep
                            .links
                            .track(app, &guard, &roots, &mut scan.deep.findings, |c| {
                                profile.veto(c).is_none()
                            });
                    }
                }
            }
        }
        ev.apply(scan);
    }

    pub(in crate::cleanup) fn current(&self) -> bool {
        !self.failed && store::unchanged(&self.revision)
    }
    pub(in crate::cleanup) fn after(&self, scan: &mut Scan) {
        let mut ev = self.clone();
        if !self.current() {
            ev.failed = true
        }
        ev.apply(scan)
    }
    pub(in crate::cleanup) fn basis(&self, c: &Candidate) -> Option<&'static str> {
        (!self.failed && self.rules.get(&c.entry.source)?.veto(c).is_none()).then_some(SAME)
    }
    fn apply(mut self, scan: &mut Scan) {
        if !self.rules.is_empty() && !scan_complete(scan) {
            for p in self.rules.values_mut() {
                p.blocked = Some(UNCERTAIN);
            }
        }
        let mut blocked = KeepList::default();
        let mut reasons = scan
            .items
            .iter()
            .map(|c| {
                let why = if self.failed {
                    Some(STALE)
                } else {
                    self.rules.get(&c.entry.source).and_then(|p| p.veto(c))
                };
                if why.is_some()
                    && let Some(path) = c.keep_path()
                {
                    blocked.add(path)
                }
                why
            })
            .collect::<Vec<_>>()
            .into_iter();
        scan.items.retain(|c| {
            let reason = reasons
                .next()
                .flatten()
                .or_else(|| c.kept(&blocked).then_some(SHARED));
            if let Some(why) = reason {
                scan.deep.findings.push(deep::Finding {
                    source: c.entry.source.clone(),
                    app: c.entry.name.clone(),
                    kind: c.target.kind(),
                    address: c.detail(),
                    additional: vec![],
                    reason: why.into(),
                    protected: true,
                    reference: None,
                });
                false
            } else {
                true
            }
        });
        if self.failed {
            scan.deep.tracking_note = STALE.into()
        } else if !self.rules.is_empty() {
            let n = scan
                .items
                .iter()
                .filter(|c| self.basis(c).is_some())
                .count();
            scan.deep.tracking_note = format!(
                "安装追踪已对照 {} 份档案，本次候选中 {} 项与安装记录一致。",
                self.rules.len(),
                n
            );
        }
        scan.tracking = self;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cleanup::{KeyPath, Stamp};
    #[test]
    fn a_proof_cannot_move_a_replacement_a_parent_or_a_later_shared_target() {
        let mut c = Candidate {
            entry: crate::catalog::fixture("Program Alpha", "Lab", "1", None, true),
            target: Target::Shortcut(r"E:\Desktop\Alpha.lnk".into()),
            stamp: Stamp {
                identity: "one".into(),
                revision: 1,
            },
        };
        let mut profile = Profile::default();
        let address = c.detail().to_lowercase();
        profile
            .confirmed
            .insert(address.clone(), binding(&c).unwrap());
        assert_eq!(profile.veto(&c), None);
        c.stamp.revision = 2;
        assert_eq!(profile.veto(&c), Some(CHANGED_ITEM));
        c.stamp.revision = 1;
        c.stamp.identity = "different".into();
        assert_eq!(profile.veto(&c), Some(CHANGED_ITEM));
        c.stamp.identity = "one".into();
        profile.conflict.insert(address);
        assert_eq!(profile.veto(&c), Some(SHARED));
        c.target = Target::Folder(r"E:\Desktop".into());
        assert!(binding(&c).is_none());
        c.target = Target::Key(KeyPath {
            user: true,
            view: 0,
            path: r"Software\Alpha".into(),
            registration: false,
        });
        assert!(binding(&c).is_none());
    }
}
