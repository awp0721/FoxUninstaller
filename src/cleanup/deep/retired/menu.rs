//! Only an empty, unchanged product menu can be offered.
//! A manifest before uninstall proves every former member independently.
//! This rule never moves the contents of a folder.
use super::*;
#[cfg(test)]
mod tests;

pub(super) const BASIS: &str = "卸载前该账户的产品菜单只含已核实的主入口和配套文档入口。卸载后仅当原目录仍是同一目录、已完全清空且原程序和文档均缺失时才可隔离。";
const PUBLIC_BASIS: &str = "已逐项核实全机产品登记、公共菜单主入口及所有配套入口。卸载后须原安装目录已消失、原公共菜单仍为同一目录且完全清空、没有重装或共用，才可手选隔离空目录。";

fn private_menu(roots: &Roots, path: &Path) -> bool {
    roots.valid_menu_folder(path)
        && roots
            .shortcuts
            .iter()
            .any(|r| r.menu && r.user && path.parent() == Some(r.dir.as_path()))
}

fn unclaimed(path: &Path, guard: &Guard) -> bool {
    let Some(key) = rules::public_menu_key(path) else {
        return false;
    };
    let product = match key {
        "7-Zip-Zstandard" => "7-Zip ZS",
        "FileZilla Client" => "FileZilla",
        "WinRAR archiver" => "WinRAR",
        rules::HEADSET_KEY => "USB Gaming Headset",
        _ => return false,
    };
    let prefix = format!("{product} ");
    !guard.claimed(&rules::reference_path(path))
        && !guard.entries.iter().any(|e| {
            e.source.key.eq_ignore_ascii_case(key)
                || key == rules::HEADSET_KEY && headset::same_product(e)
                || e.name
                    .get(..prefix.len())
                    .is_some_and(|n| n.eq_ignore_ascii_case(&prefix))
                || rules::aliases(e)
                    .iter()
                    .any(|a| a.eq_ignore_ascii_case(product))
        })
}

pub(in crate::cleanup) fn restore_allowed(path: &Path, roots: &Roots) -> bool {
    let Some(key) = rules::public_menu_key(path) else {
        return false;
    };
    if !roots.valid_public_menu(path)
        || !std::fs::symlink_metadata(path).is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound)
    {
        return false;
    }
    let current = registry::enumerate();
    current.skipped == 0
        && unclaimed(path, &Guard::new(current.items.iter().map(|r| &r.data)))
        && registration_missing(key)
        && (key != rules::HEADSET_KEY || headset::gone())
}

#[derive(Clone, Debug)]
pub(super) struct Original {
    path: PathBuf,
    identity: String,
    product: Proof,
    documents: Vec<PathBuf>,
    scope: Contents,
}

impl Original {
    pub(super) fn basis(&self) -> &'static str {
        if self.scope == Contents::VacatedPublic
            && self.product.entry.source.key == rules::HEADSET_KEY
        {
            "已核实耳机控制面板的唯一公共菜单入口、桌面副本、安装登记和同一产品的启动值。卸载后原安装目录、启动值和关联驱动登记均须消失，且原菜单完全为空。只允许手选空目录。"
        } else if self.scope == Contents::VacatedPublic {
            PUBLIC_BASIS
        } else {
            BASIS
        }
    }

    fn unshared(&self, system: &HashSet<String>) -> bool {
        if self.scope == Contents::VacatedPublic {
            let Some(home) = self.product.folder().map(rules::reference_path) else {
                return false;
            };
            let menu = rules::reference_path(&self.path);
            if system
                .iter()
                .any(|p| rules::below(&home, p) || rules::below(&menu, p))
            {
                return false;
            }
        }
        self.product.unshared(system)
    }

    fn capture(
        dir: &Path,
        owner: &Source,
        proofs: &Proofs,
        items: &[Candidate],
        roots: &Roots,
    ) -> Option<Self> {
        let public = roots.valid_public_menu(dir);
        if public {
            if owner.user || rules::public_menu_key(dir) != Some(owner.key.as_str()) {
                return None;
            }
        } else if !private_menu(roots, dir) {
            return None;
        }
        let product = proofs.links.values().find(|p| {
            p.entry.source == *owner
                && p.seen.path.parent() == Some(dir)
                && (manual::pair(&p.seen.path, &p.seen.direct)
                    || public
                        && (product::filezilla_pair(&p.seen.path, &p.seen.direct)
                            || headset::pair(&p.seen.path, &p.seen.direct)))
        })?;
        let home = product.remover.as_deref()?.parent()?;
        if !dir.file_name()?.eq_ignore_ascii_case(home.file_name()?)
            || !(same(product.main.parent()?, home)
                || public
                    && owner.key == rules::HEADSET_KEY
                    && headset::pair(&product.seen.path, &product.main)
                    && product.main.parent()?.parent() == Some(home))
            || !registry::unchanged(&product.entry)
        {
            return None;
        }
        let record = Self::inventory(dir, product, proofs, items, public)?;
        registry::unchanged(&product.entry).then_some(record)
    }

    fn inventory(
        dir: &Path,
        product: &Proof,
        proofs: &Proofs,
        items: &[Candidate],
        public: bool,
    ) -> Option<Self> {
        let single = public && rules::public_menu_key(dir) == Some(rules::HEADSET_KEY);
        let mut main = false;
        let mut documents = Vec::new();
        let verify = |path: &Path, target: &Path| {
            let Ok((stamp, direct)) = files::shortcut(path) else {
                return false;
            };
            if target != direct {
                return false;
            }
            let witnessed = proofs.links.get(&rules::lower(path)).is_some_and(|p| {
                p.entry == product.entry
                    && p.main == product.main
                    && p.remover == product.remover
                    && p.home == product.home
                    && p.seen.path == path
                    && p.seen.stamp == stamp
                    && p.seen.direct == target
            });
            if same(target, &product.main) {
                if main
                    || single
                        && !(witnessed
                            && product.entry.source.key == rules::HEADSET_KEY
                            && headset::pair(path, target)
                            && product.seen.path == path)
                    || !(public && witnessed
                        || items.iter().any(|c| {
                            c.entry == product.entry
                                && c.stamp == stamp
                                && matches!(&c.target,Target::Shortcut(p) if p==path)
                        }))
                {
                    return false;
                }
                main = true;
                return true;
            }
            if witnessed
                && (manual::pair(path, target) || public && product::filezilla_pair(path, target))
                && !documents.iter().any(|p: &PathBuf| same(p, target))
            {
                documents.push(target.to_owned());
                return true;
            }
            false
        };
        let stamp = if public {
            files::private::public_menu_members(dir, verify)
        } else {
            files::private::inspect_as(dir, Contents::Menu, verify)
        }
        .ok()?;
        let expected = match rules::public_menu_key(dir) {
            Some("WinRAR archiver") => 3,
            Some(rules::HEADSET_KEY) if single => 0,
            _ => 1,
        };
        if !main || !public && documents.is_empty() || public && documents.len() != expected {
            return None;
        }
        Some(Self {
            path: dir.into(),
            identity: stamp.identity.get(..40)?.into(),
            product: product.clone(),
            documents,
            scope: if public {
                Contents::VacatedPublic
            } else {
                Contents::Vacated
            },
        })
    }

    fn empty(&self, guard: &Guard) -> Option<Candidate> {
        let p = &self.product;
        if !registry::absent(&p.entry.source)
            || !p.clear(guard)
            || !p.absent()
            || guard.claimed(&rules::reference_path(&self.path))
            || guard.shared_name(&p.entry, self.path.file_name()?.to_str()?)
        {
            return None;
        }
        let volume = p.volume()?;
        if self.scope == Contents::VacatedPublic {
            if !unclaimed(&self.path, guard) {
                return None;
            }
            files::missing_on_volume(p.folder()?, volume).ok()?;
        }
        for doc in &self.documents {
            files::missing_on_volume(doc, volume).ok()?;
        }
        let stamp = files::private::inspect_as(&self.path, self.scope, |_, _| false).ok()?;
        if stamp.identity.get(..40)? != self.identity {
            return None;
        }
        Some(Candidate {
            entry: p.entry.clone(),
            target: Target::VerifiedFolder(self.path.clone(), self.scope),
            stamp,
        })
    }
}

impl Checks {
    pub(super) fn capture_menus(
        &mut self,
        findings: &mut [Finding],
        items: &[Candidate],
        roots: &Roots,
    ) {
        for row in findings
            .iter_mut()
            .filter(|r| r.kind == Kind::Folder && !r.protected && r.additional.is_empty())
        {
            let id = row.address.to_lowercase();
            if let Some((owner, path)) = self.menu_paths.get(&id)
                && *owner == row.source
                && let Some(record) = Original::capture(path, owner, &self.proofs, items, roots)
                && record.unshared(&self.system_programs)
            {
                if record.scope == Contents::VacatedPublic {
                    row.reason = record.basis().to_owned();
                } else {
                    row.reason.push('\n');
                    row.reason.push_str(record.basis());
                }
                self.proofs.menus.insert(id, record);
            }
        }
    }
}

impl Proofs {
    pub(super) fn recheck_menus(
        &self,
        scan: &mut Scan,
        guard: &Guard,
        registered: &impl Fn(&Entry) -> bool,
    ) {
        if self.menus.is_empty() {
            return;
        }
        let roots = std::cell::OnceCell::new();
        scan.deep.findings.retain_mut(|row| {
            if row.protected || row.kind != Kind::Folder || !row.additional.is_empty() {
                return true;
            }
            let id = row.address.to_lowercase();
            let Some(record) = self.menus.get(&id) else {
                return true;
            };
            let p = &record.product;
            if p.entry.source != row.source
                || !registered(&p.entry)
                || !scan
                    .deep
                    .links
                    .menu_paths
                    .get(&id)
                    .is_some_and(|(owner, path)| *owner == row.source && *path == record.path)
                || record.scope == Contents::VacatedPublic
                    && !roots
                        .get_or_init(Roots::system)
                        .valid_public_menu(&record.path)
                || !record.unshared(&scan.deep.links.system_programs)
                || scan.items.iter().any(|c| match &c.target {
                    Target::Folder(path) | Target::VerifiedFolder(path, _) => {
                        let other = rules::reference_path(path);
                        rules::below(&id, &other) || rules::below(&other, &id)
                    }
                    _ => rules::below(&id, &c.detail().to_lowercase()),
                })
            {
                return true;
            }
            if let Some(c) = record.empty(guard) {
                scan.deep.links.proofs.menus.insert(id, record.clone());
                scan.items.push(c);
                return false;
            }
            row.reason
                .push_str("\n未能同时确认原菜单已经清空、身份一致且原目标全部缺失，保留整个目录。");
            true
        });
    }

    pub(super) fn menu_current(&self, c: &Candidate, roots: &Roots) -> bool {
        let Target::VerifiedFolder(path, scope) = &c.target else {
            return false;
        };
        let Some(record) = self.menus.get(&rules::lower(path)) else {
            return false;
        };
        let valid = match scope {
            Contents::Vacated => private_menu(roots, path),
            Contents::VacatedPublic => roots.valid_public_menu(path),
            _ => false,
        };
        if !valid || *scope != record.scope {
            return false;
        }
        let current = registry::enumerate();
        if current.skipped != 0 {
            return false;
        }
        let guard = Guard::new(current.items.iter().map(|row| &row.data));
        let apps = [&c.entry];
        let mut probe = Probe::new(&apps, &guard, false);
        probe.system_references()
            && !probe.report.truncated
            && !probe.service_inventory_incomplete
            && record.unshared(&probe.system_programs)
            && record.empty(&guard).as_ref() == Some(c)
    }
}

#[cfg(test)]
impl Original {
    pub(super) fn fixture(product: Proof, path: &Path, document: PathBuf) -> Self {
        Self {
            identity: files::inspect(path).unwrap().identity,
            path: path.into(),
            product,
            documents: vec![document],
            scope: Contents::Vacated,
        }
    }
}
