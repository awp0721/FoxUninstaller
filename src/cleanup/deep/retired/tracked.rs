//! An additional generic proof for a direct current-user program shortcut.
//! Both capture passes must independently rediscover the same typed link.
//! Never read a path or a command from the installation history.
use super::*;

const BASIS: &str = "安装追踪与卸载前两次核对均通过。原个人入口直指登记的主程序，产品名称、发布者、版本及同目录卸载器一致。须整个安装目录已消失且入口未变。";

pub(super) fn pair(link: &Path, target: &Path) -> bool {
    let Some(home) = target.parent() else {
        return false;
    };
    rules::local().is_some_and(|local| home.parent() == Some(local.join("Programs").as_path()))
        && stem(link).is_some_and(|l| {
            stem(target).is_some_and(|t| {
                l == t || l == format!("{t} (64-bit)") || l == format!("{t} (x64)")
            })
        })
}

fn prove(app: &Entry, obs: &Observation, roots: &Roots, guard: &Guard) -> Option<Proof> {
    let path = &obs.path;
    let main = &obs.direct;
    let home = main.parent()?;
    let group = home.file_name()?.to_str()?;
    if !app.source.user
        || app.installer
        || !pair(path, main)
        || !roots.valid_shortcut(path, true)
        || !roots.shortcuts.iter().any(|r| {
            r.user
                && (path.parent() == Some(&r.dir)
                    || r.menu && path.parent() == Some(r.dir.join(group).as_path()))
        })
        || app.location.as_deref() != Some(home)
        || !super::super::locations::usable(group)
        || !rules::clean_text(&app.publisher)
        || !rules::clean_text(&app.version)
        || app.name != group
        || stem(main)? != app.name
        || command::icon_location(&app.icon)?.0.as_os_str() != main.as_os_str()
        || ProductLink::identify(path, main).is_some()
        || !registry::unchanged(app)
        || !verified::single_source(app)
        || files::shortcut(path).ok()? != (obs.stamp.clone(), main.clone())
    {
        return None;
    }
    let plan = command::plan(app).ok()?;
    if !plan.args.is_empty()
        || plan.file.parent() != Some(home)
        || !verified::standard_remover(&stem(&plan.file)?.to_ascii_lowercase())
        || verified::launch_path(plan.file.to_str()?)? != plan.file
        || files::product::pin_image(&plan.file)?.id == "missing"
    {
        return None;
    }
    let (meta, image) = files::product::identified(main)?;
    let stamp = files::inspect(home).ok()?;
    if meta.name != app.name
        || meta.company != app.publisher
        || meta.version != app.version
        || main.file_name()?.to_str()? != meta.original
        || !image.identity.starts_with(stamp.identity.get(..8)?)
        || !registry::unchanged(app)
    {
        return None;
    }
    let proof = Proof {
        seen: obs.clone(),
        entry: app.clone(),
        main: main.clone(),
        remover: Some(plan.file),
        alternate: None,
        home: stamp,
        root_volume: None,
        basis: BASIS,
    };
    proof.clear(guard).then_some(proof)
}

impl Checks {
    // Only the live inventory can supply an observation. A persisted digest
    // can veto a new proof, never supply the missing file, source or stamp.
    pub(in crate::cleanup) fn track(
        &mut self,
        app: &Entry,
        guard: &Guard,
        roots: &Roots,
        findings: &mut [Finding],
        mut accepts: impl FnMut(&Candidate) -> bool,
    ) {
        for row in findings
            .iter_mut()
            .filter(|f| f.kind == Kind::Shortcut && !f.protected && f.source == app.source)
        {
            let Some(reference) = &row.reference else {
                continue;
            };
            let mut limits = reference.limits.clone();
            let mut changed = false;
            for (address, limit) in std::iter::once(&row.address)
                .chain(&row.additional)
                .zip(&mut limits)
            {
                let id = address.to_lowercase();
                let Some(obs) = self.seen.get(&id) else {
                    continue;
                };
                if obs.owner != app.source || self.proofs.links.contains_key(&id) {
                    continue;
                }
                if let Some(p) = prove(app, obs, roots, guard)
                    && p.unshared(&self.system_programs)
                    && p.candidate().is_some_and(|c| accepts(&c))
                {
                    *limit = BASIS;
                    changed = true;
                    self.proofs.links.insert(id, p);
                }
            }
            if changed {
                describe(row, limits)
            }
        }
    }
}

impl Proofs {
    pub(in crate::cleanup) fn links_for(&self, app: &Entry) -> impl Iterator<Item = Candidate> {
        self.links
            .values()
            .filter(move |p| &p.entry == app)
            .filter_map(Proof::candidate)
    }
}
