//! Each target is one proven orphaned registration for a specific file.
//! Inventory rows, including their localized addresses, are never input.
mod references;
mod settings;
#[cfg(test)]
pub(in crate::cleanup) mod tests;

use super::{
    Candidate, Entry, Kind, Probe, Reader, Target,
    inventory::{CLASSES, SHARED, address},
    locations, rules,
    verified::Program,
};
use crate::{
    cleanup::{KeyPath, Stamp, files},
    command,
};
use std::{
    collections::HashSet,
    path::{Path, PathBuf},
};
use windows_sys::Win32::{
    System::Registry::{KEY_WOW64_32KEY as X86, KEY_WOW64_64KEY as X64},
    UI::Shell::{FOLDERID_ProgramFiles, FOLDERID_ProgramFilesX86},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::cleanup) enum Slot {
    Inproc,
    Local,
    Application,
    ProgId,
    Shared,
    Layers,
    Display,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::cleanup) struct Binding {
    pub slot: Slot,
    pub user: bool,
    pub view: u32,
    // For Display this is the expected publisher of a paired cache entry,
    // or empty for a standalone title. It never supplies a registry path.
    pub name: String,
    pub file: PathBuf,
}

pub(super) struct Match {
    owner: usize,
    binding: Binding,
    veto: Option<String>,
}

impl Binding {
    pub(in crate::cleanup) fn new(
        slot: Slot,
        user: bool,
        view: u32,
        name: &str,
        file: PathBuf,
    ) -> Self {
        Self {
            slot,
            user,
            view,
            name: name.into(),
            file,
        }
    }

    pub(in crate::cleanup) fn kind(&self) -> Kind {
        match self.slot {
            Slot::Layers => Kind::Compatibility,
            Slot::Display => Kind::MuiCache,
            Slot::Shared => Kind::SharedDll,
            Slot::Local | Slot::Inproc => Kind::Com,
            Slot::ProgId | Slot::Application => Kind::Association,
        }
    }

    pub fn label(&self) -> &'static str {
        match self.slot {
            Slot::Layers | Slot::Display => self.kind().label(),
            Slot::Shared => "共享 DLL 登记",
            Slot::Local | Slot::Inproc => "COM 登记",
            Slot::ProgId | Slot::Application => "文件关联",
        }
    }

    pub fn reason(&self) -> &'static str {
        match self.slot {
            Slot::Layers => {
                "原程序缺失，路径与产品登记一致。只隔离此程序的兼容性设置，保留其他程序的设置。"
            }
            Slot::Display if self.name.is_empty() => {
                "原程序缺失，显示名与产品匹配。只隔离此程序的显示名缓存。"
            }
            Slot::Display => {
                "原程序缺失，显示名和发布者均匹配。一起隔离这两个缓存值，恢复时也一起写回。"
            }
            Slot::Shared => {
                "原文件缺失，引用计数为 0。仅隔离此程序的计数值，保留其他登记和 DLL 文件。"
            }
            Slot::Local | Slot::Inproc => {
                "原文件缺失，组件名称与独占目录匹配。只隔离服务器路径，保留类和其他设置。"
            }
            Slot::ProgId | Slot::Application => {
                "原程序缺失，未发现默认关联或其他引用。只隔离此打开命令，保留扩展名和默认选择。"
            }
        }
    }

    pub fn base(&self) -> String {
        match self.slot {
            Slot::Layers => settings::LAYERS.into(),
            Slot::Display => settings::CACHE.into(),
            Slot::Inproc | Slot::Local => format!(r"{CLASSES}\CLSID\{}", self.name),
            Slot::Application => format!(r"{CLASSES}\Applications\{}", self.name),
            Slot::ProgId => format!(r"{CLASSES}\{}", self.name),
            Slot::Shared => SHARED.into(),
        }
    }

    pub fn path(&self) -> KeyPath {
        let base = self.base();
        let path = match self.slot {
            Slot::Shared | Slot::Layers | Slot::Display => base,
            Slot::Inproc => format!(r"{base}\InprocServer32"),
            Slot::Local => format!(r"{base}\LocalServer32"),
            Slot::Application | Slot::ProgId => format!(r"{base}\shell\open\command"),
        };
        KeyPath {
            user: self.user,
            view: self.view,
            path,
            registration: false,
        }
    }

    pub fn registry_key(&self) -> String {
        address(self.user, self.view, &self.path().path)
    }

    pub fn address(&self) -> String {
        let key = self.registry_key();
        if self.slot == Slot::Shared || self.setting() {
            format!("{key}　·　{}", self.file.display())
        } else {
            key
        }
    }

    pub fn encode(&self) -> String {
        let tag = match self.slot {
            Slot::Layers => "layers",
            Slot::Display => "display",
            Slot::Shared => "shared",
            Slot::Local => "local",
            Slot::Inproc => "inproc",
            Slot::Application => "application",
            Slot::ProgId => "progId",
        };
        format!("{tag}\t{}\t{}", self.name, self.file.display())
    }

    pub fn decode(user: bool, view: u32, value: &str) -> Option<Self> {
        let (tag, tail) = value.split_once('\t')?;
        let (name, file) = tail.split_once('\t')?;
        let slot = match tag {
            "layers" => Slot::Layers,
            "display" => Slot::Display,
            "shared" => Slot::Shared,
            "local" => Slot::Local,
            "inproc" => Slot::Inproc,
            "application" => Slot::Application,
            "progId" => Slot::ProgId,
            _ => return None,
        };
        let binding = Self::new(slot, user, view, name, file.into());
        binding.valid().then_some(binding)
    }

    pub fn product(&self) -> Option<&str> {
        self.file.parent()?.file_name()?.to_str()
    }

    fn valid_at(&self, root: &Path) -> bool {
        let (Some(raw), Some(product), Some(stem), Some(ext)) = (
            self.file.to_str(),
            self.product(),
            self.file.file_stem().and_then(|s| s.to_str()),
            self.file.extension(),
        ) else {
            return false;
        };
        let path = rules::lower(&self.file);
        let Some(rel) = path
            .strip_prefix(&rules::reference_path(root))
            .and_then(|s| s.strip_prefix('\\'))
        else {
            return false;
        };
        let key = rules::compact(product);
        if !matches!(self.view, X86 | X64)
            || !rules::clean_text(raw)
            || raw.contains(['%', '$', '/'])
            || command::local_path(raw).is_none()
            || !(2..=3).contains(&rel.split('\\').count())
            || !rel.split('\\').all(rules::segment)
            || !locations::usable(product)
            || key.chars().count() < 4
            || [
                "windows",
                "microsoft",
                "system",
                "security",
                "defender",
                "shared",
                "common",
                "runtime",
                "shell",
            ]
            .iter()
            .any(|p| key.starts_with(p))
        {
            return false;
        }
        let exe = ext.eq_ignore_ascii_case("exe")
            && rules::compact(stem) == key
            && super::verified::launch_path(raw).is_some();
        let dll = ext.eq_ignore_ascii_case("dll") && rules::compact(stem) == key;
        match self.slot {
            Slot::Layers => exe && self.name.is_empty() && (!self.user || self.view == X64),
            Slot::Display => {
                exe && self.user
                    && self.view == X64
                    && (self.name.is_empty() || settings::publisher(&self.name))
            }
            Slot::Shared => !self.user && self.name.is_empty() && dll,
            Slot::Inproc | Slot::Local => {
                let id = self.name.to_ascii_lowercase();
                command::valid_id(&id)
                    && !id.starts_with("{0000")
                    && !id.ends_with("-c000-000000000046}")
                    && if self.slot == Slot::Inproc { dll } else { exe }
            }
            Slot::Application => {
                self.user
                    && self.view == X64
                    && exe
                    && self
                        .file
                        .file_name()
                        .is_some_and(|f| f.eq_ignore_ascii_case(&self.name))
            }
            Slot::ProgId => {
                self.user
                    && self.view == X64
                    && exe
                    && rules::segment(&self.name)
                    && self.name.rsplit_once('.').is_some_and(|(prefix, suffix)| {
                        !prefix.contains('.')
                            && rules::compact(prefix) == key
                            && suffix.eq_ignore_ascii_case("file")
                    })
            }
        }
    }

    pub fn valid(&self) -> bool {
        self.installed_for(self.user) || (self.setting() && self.user && self.installed_for(false))
    }

    fn installed_for(&self, user: bool) -> bool {
        if user {
            rules::local().is_some_and(|p| self.valid_at(&p.join("Programs")))
        } else {
            [FOLDERID_ProgramFiles, FOLDERID_ProgramFilesX86]
                .iter()
                .filter_map(rules::known)
                .any(|p| self.valid_at(&p))
        }
    }

    fn owned_by(&self, app: &Entry, guard: &rules::Guard) -> bool {
        let (Some(install), Some(product), Some((icon, _))) = (
            app.location.as_deref(),
            self.product(),
            command::icon_location(&app.icon),
        ) else {
            return false;
        };
        let base = rules::reference_path(install);
        let scope_ok = if self.setting() {
            self.installed_for(app.source.user)
                && !app.command.to_ascii_lowercase().contains("msiexec")
                && (self.user || (!app.source.user && self.view == app.source.view))
                && settings::publisher(&app.publisher)
                && (self.name.is_empty() || self.name == app.publisher)
        } else {
            self.user == app.source.user && !guard.shared_name(app, &self.name)
        };
        scope_ok
            && !app.installer
            && rules::clean_text(&app.publisher)
            && !rules::compact(&app.publisher).starts_with("microsoft")
            && rules::compact(product) != rules::compact(&app.publisher)
            && self
                .file
                .parent()
                .is_some_and(|p| rules::reference_path(p) == base)
            && icon
                .parent()
                .is_some_and(|p| rules::reference_path(p) == base)
            && icon
                .file_stem()
                .and_then(|s| s.to_str())
                .is_some_and(|s| rules::compact(s) == rules::compact(product))
            && (!self
                .file
                .extension()
                .is_some_and(|e| e.eq_ignore_ascii_case("exe"))
                || rules::reference_path(&icon) == rules::reference_path(&self.file))
            && Program::identify(app, guard).is_some_and(|p| p.named(product))
    }
}

type Review<T> = Result<T, &'static str>;
const OWNERSHIP: &str = "未能确认软件独占此登记，或位置、类型、安装范围不符合条件。";
const REFERENCED: &str = "发现同名登记、其他引用或默认关联，已保护。";
const INCOMPLETE: &str = "引用或登记未能完整核对，已保护。";

impl Probe<'_, '_> {
    pub(super) fn note_binding(&mut self, binding: Binding, veto: Option<String>) {
        let kind = binding.kind();
        if !self.full {
            self.reference(kind, String::new(), &binding.file);
            return;
        }
        let address = binding.address();
        self.reference(kind, address.clone(), &binding.file);
        let id = rules::reference_path(&binding.file);
        if let Some((owner, _)) = self.index.find(&id, kind)
            && let Some(row) = self.groups.get(&(kind, id))
        {
            // Quoted, expanded or argument-bearing names may collapse
            // to the same displayed address. Never let one win by order.
            if let Some(first) = self.bindings.get_mut(row) {
                first.veto = Some(REFERENCED.into());
            } else if self.report.findings[*row].address == address {
                self.bindings.insert(
                    *row,
                    Match {
                        owner,
                        binding,
                        veto,
                    },
                );
            }
        }
    }

    pub(super) fn review_components(&mut self, items: &mut Vec<Candidate>, incomplete: bool) {
        let refs = references::References::default();
        self.promote_components(items, incomplete, |binding| {
            let _pins = files::pin_missing(&binding.file)
                .map_err(|_| "原文件仍存在，或无法确认文件确实缺失。")?;
            let stamp = binding.inspect().map_err(|_| match binding.slot {
                Slot::Layers => "兼容性设置涉及权限、未知选项或异常数据，整条保留。",
                Slot::Display => "显示名或发布者不符、字段不完整或含其他设置，已保护。",
                _ => "登记含额外设置、复杂命令或不匹配的名称，已保护。",
            })?;
            refs.verify(binding)?;
            Ok(stamp)
        });
    }

    fn promote_components(
        &mut self,
        items: &mut Vec<Candidate>,
        incomplete: bool,
        verify: impl Fn(&Binding) -> Review<Stamp>,
    ) {
        // The supplemental reference lists have their own bounded, lazy reads.
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(22);
        // Separately verified shortcuts, App Paths and autostarts have no read-only row.
        // Keep the real target as a veto even after a shortcut becomes selectable.
        let launches: HashSet<_> = items
            .iter()
            .filter_map(|c| {
                if matches!(c.target, Target::UninstallLink(_)) {
                    return command::plan(&c.entry).ok().map(|p| p.file);
                }
                if matches!(c.target, Target::Shortcut(_)) {
                    return super::verified::shortcut_program(&c.entry);
                }
                if c.autostart() || matches!(&c.target,Target::VerifiedKey(k) if rules::app_path(k))
                {
                    return command::icon_location(&c.entry.icon).map(|(path, _)| path);
                }
                None
            })
            .map(|path| rules::reference_path(&path))
            .collect();
        let mut approved = Vec::new();
        let mut checked_settings = HashSet::new();
        for Match {
            owner,
            binding,
            veto,
        } in std::mem::take(&mut self.bindings).into_values()
        {
            let app = self.apps[owner];
            let id = rules::reference_path(&binding.file);
            let address = binding.address();
            let kind = binding.kind();
            let Some(i) = self
                .report
                .findings
                .iter()
                .position(|f| f.address == address && f.kind == kind)
            else {
                continue;
            };
            let result = if let Some(why) = veto.as_deref() {
                Err(why)
            } else if launches.contains(&id)
                || !self.report.findings[i].additional.is_empty()
                || self.groups.keys().any(|(k, p)| {
                    *k != kind && *p == id && !(kind.program_setting() && k.program_setting())
                })
            {
                Err(REFERENCED)
            } else if self.guard.conflict(app, &id)
                || !binding.valid()
                || !binding.owned_by(app, self.guard)
            {
                Err(OWNERSHIP)
            } else if incomplete
                || self.system_unknown
                || self.service_inventory_incomplete
                || self.classes_incomplete
                || (kind.program_setting() && self.settings_incomplete)
                || self.report.truncated
                || std::time::Instant::now() >= deadline
            {
                Err(INCOMPLETE)
            } else {
                verify(&binding)
            };
            match result {
                Ok(stamp) => {
                    if kind.program_setting() {
                        checked_settings.insert((kind, id));
                    }
                    approved.push((i, owner, binding, stamp));
                }
                Err(reason) => {
                    let f = &mut self.report.findings[i];
                    f.protected = true;
                    if kind.program_setting() {
                        f.reason = reason.into();
                    } else {
                        f.reason.push('\n');
                        f.reason.push_str(reason);
                    }
                }
            }
        }
        let mut moved = HashSet::new();
        for (i, owner, binding, stamp) in approved {
            // Two passive settings can coexist for a single executable, but
            // only if each one independently passed all of its own checks.
            if binding.setting() {
                let id = rules::reference_path(&binding.file);
                if [Kind::Compatibility, Kind::MuiCache].into_iter().any(|k| {
                    let key = (k, id.clone());
                    self.groups.contains_key(&key) && !checked_settings.contains(&key)
                }) {
                    let row = &mut self.report.findings[i];
                    row.protected = true;
                    row.reason = "同一程序的其他兼容性设置或显示缓存未通过核对，已保护。".into();
                    continue;
                }
            }
            moved.insert(self.report.findings[i].address.clone());
            items.push(Candidate {
                entry: self.apps[owner].clone(),
                target: Target::Binding(binding),
                stamp,
            });
        }
        self.report.findings.retain(|f| !moved.contains(&f.address));
    }
}
