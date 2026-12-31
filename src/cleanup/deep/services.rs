//! A stopped service whose program is verifiably missing can be quarantined
//! by changing manual start to disabled. Never stop, load or delete anything.
mod registration;
mod scm;
#[cfg(test)]
mod tests;

use super::{Candidate, Entry, Kind, Probe, Target, locations, rules, verified::Program};
use crate::cleanup::{Stamp, files};
use std::{
    collections::HashSet,
    fs::File,
    io,
    path::{Path, PathBuf},
};
use windows_sys::Win32::{
    System::Services::{
        SERVICE_DEMAND_START, SERVICE_DISABLED, SERVICE_KERNEL_DRIVER, SERVICE_WIN32_OWN_PROCESS,
    },
    UI::Shell::{FOLDERID_ProgramFiles, FOLDERID_ProgramFilesX86},
};

type Review<T> = Result<T, &'static str>;
const UNKNOWN: &str = "服务配置或依赖关系无法完整核实，已保护。";
const CHANGED: &str = "服务或驱动的登记、启动类型或状态已变化，已跳过。";
const PRESENT: &str = "程序文件仍存在，或无法确认文件确实缺失，已保护。";
const OWNER: &str = "无法确认这是软件独占的非系统登记，已保护。";

#[derive(Clone, Debug, Eq, PartialEq)]
pub(in crate::cleanup) struct Unit {
    pub name: String,
    pub image: PathBuf,
}

pub(super) struct Image {
    owner: usize,
    unit: Unit,
    kind: Kind,
    row: usize,
}

// Additional veto only. Eligibility always requires the positive product,
// path, registry, device and SCM checks below.
fn reserved(s: &str) -> bool {
    let s = rules::compact(s);
    [
        "microsoft",
        "windows",
        "system",
        "defender",
        "antivirus",
        "antimalware",
        "security",
        "endpoint",
        "firewall",
        "filter",
        "protect",
        "anticheat",
        "backup",
        "storage",
        "network",
        "vpn",
        "wintun",
        "安全",
        "防护",
        "杀毒",
        "防火墙",
        "过滤",
        "加密",
    ]
    .iter()
    .any(|word| s.contains(word))
}

impl Unit {
    pub fn driver(&self) -> bool {
        self.image
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("sys"))
    }

    fn kind(&self) -> u32 {
        if self.driver() {
            SERVICE_KERNEL_DRIVER
        } else {
            SERVICE_WIN32_OWN_PROCESS
        }
    }

    pub fn address(&self) -> String {
        format!(
            r"HKLM\SYSTEM\CurrentControlSet\Services\{}　·　ImagePath",
            self.name
        )
    }

    fn product(&self) -> Option<&str> {
        self.image.parent()?.file_name()?.to_str()
    }

    fn suffixes(&self) -> [&'static str; 3] {
        if self.driver() {
            ["", "driver", "drv"]
        } else {
            ["", "service", "svc"]
        }
    }

    fn named(&self, text: &str) -> bool {
        let Some(product) = self.product() else {
            return false;
        };
        let text = rules::compact(text);
        text.strip_prefix(&rules::compact(product))
            .is_some_and(|suffix| self.suffixes().contains(&suffix))
    }

    fn valid_at(&self, root: &Path) -> bool {
        let (Some(path), Some(product), Some(stem)) = (
            self.image.to_str(),
            self.product(),
            self.image.file_stem().and_then(|s| s.to_str()),
        ) else {
            return false;
        };
        let base = rules::reference_path(root);
        let Some(rel) = rules::lower(&self.image)
            .strip_prefix(&base)
            .and_then(|p| p.strip_prefix('\\'))
            .map(str::to_owned)
        else {
            return false;
        };
        let mut parts = rel.split('\\');
        let count = parts.clone().count();
        (2..=3).contains(&count)
            && parts.all(|p| rules::segment(p) && !reserved(p))
            && rules::clean_text(path)
            && !path.contains(['%', '$', '/'])
            && crate::command::local_path(path).is_some()
            && rules::segment(&self.name)
            && !reserved(&self.name)
            && locations::usable(product)
            && rules::compact(product).chars().count() >= 5
            && self.named(&self.name)
            && self.named(stem)
            && (self.driver()
                || self
                    .image
                    .extension()
                    .is_some_and(|s| s.eq_ignore_ascii_case("exe")))
    }

    pub fn valid(&self) -> bool {
        [FOLDERID_ProgramFiles, FOLDERID_ProgramFilesX86]
            .iter()
            .filter_map(rules::known)
            .any(|root| self.valid_at(&root))
    }

    fn owned_by(&self, app: &Entry, guard: &rules::Guard) -> bool {
        let Some(install) = app.location.as_deref() else {
            return false;
        };
        let Some((icon, _)) = crate::command::icon_location(&app.icon) else {
            return false;
        };
        let Some(product) = self.product() else {
            return false;
        };
        let base = rules::reference_path(install);
        !app.source.user
            && !app.component
            && rules::clean_text(&app.publisher)
            && !reserved(&app.publisher)
            && !reserved(&app.name)
            && rules::compact(product) != rules::compact(&app.publisher)
            && self
                .image
                .parent()
                .is_some_and(|p| rules::reference_path(p) == base)
            && icon
                .parent()
                .is_some_and(|p| rules::reference_path(p) == base)
            && icon
                .file_stem()
                .and_then(|s| s.to_str())
                .is_some_and(|s| rules::compact(s) == rules::compact(product))
            // The display name can use a different suffix than the file or
            // service name. Any other registered owner of a variant vetoes it.
            && self.suffixes().iter().all(|s| !guard.shared_name(app, &format!("{product}{s}")))
            && Program::identify(app, guard).is_some_and(|p| p.named(product))
    }

    pub(in crate::cleanup) fn missing(&self) -> Review<Vec<File>> {
        files::pin_missing(&self.image).map_err(|_| PRESENT)
    }

    fn review(&self) -> Review<Stamp> {
        if !self.valid() {
            return Err(OWNER);
        }
        let _pins = self.missing()?;
        let service = scm::Service::open(&self.name, false).map_err(|_| UNKNOWN)?;
        service.inspect(self, SERVICE_DEMAND_START)
    }

    pub fn change(&self, stamp: &Stamp, restore: bool, uncertain: &mut bool) -> io::Result<()> {
        if !self.valid() || !stamp.is_digest() || stamp.revision != 0 {
            return Err(io::Error::other(OWNER));
        }
        let _pins = self.missing().map_err(io::Error::other)?;
        let service = scm::Service::open(&self.name, true)?;
        switch(
            stamp,
            restore,
            uncertain,
            |start| {
                let result = service.inspect(self, start)?;
                self.missing()?;
                Ok(result)
            },
            |start| service.set_start(start),
        )
    }
}

fn switch(
    stamp: &Stamp,
    restore: bool,
    uncertain: &mut bool,
    mut inspect: impl FnMut(u32) -> Review<Stamp>,
    change: impl FnOnce(u32) -> io::Result<()>,
) -> io::Result<()> {
    let (from, to) = if restore {
        (SERVICE_DISABLED, SERVICE_DEMAND_START)
    } else {
        (SERVICE_DEMAND_START, SERVICE_DISABLED)
    };
    if inspect(from).map_err(io::Error::other)? != *stamp {
        return Err(io::Error::other(CHANGED));
    }
    // An interrupted or unverifiable write keeps its recovery journal.
    *uncertain = true;
    let result = change(to);
    if inspect(to).as_ref() == Ok(stamp) {
        return result;
    }
    if inspect(from).as_ref() == Ok(stamp) {
        *uncertain = false;
    }
    result.and(Err(io::Error::other(CHANGED)))
}

impl Probe<'_, '_> {
    pub(super) fn note_service(&mut self, kind: Kind, name: &str, path: PathBuf) {
        let id = rules::reference_path(&path);
        if let Some((owner, _)) = self.index.find(&id, kind)
            && let Some(&row) = self.groups.get(&(kind, id))
            && self.report.findings[row].additional.is_empty()
            && self.service_images.len() < super::MAX_FINDINGS
        {
            let unit = Unit {
                name: name.to_owned(),
                image: path,
            };
            if self.report.findings[row].address == unit.address() {
                self.service_images.push(Image {
                    owner,
                    unit,
                    kind,
                    row,
                });
            }
        }
    }

    pub(super) fn review_services(&mut self, items: &mut Vec<Candidate>, incomplete: bool) {
        self.promote(items, incomplete, Unit::review);
    }

    // Finish grouping all references first. Moving a row into the selectable
    // list never removes the pre-existing veto on its containing directory.
    fn promote(
        &mut self,
        items: &mut Vec<Candidate>,
        incomplete: bool,
        verify: impl Fn(&Unit) -> Review<Stamp>,
    ) {
        let mut promoted = HashSet::new();
        for Image {
            owner,
            unit,
            kind,
            row,
        } in std::mem::take(&mut self.service_images)
        {
            let app = self.apps[owner];
            let id = rules::reference_path(&unit.image);
            let result = if incomplete
                || self.system_unknown
                || self.service_inventory_incomplete
                || self.report.truncated
                || !self.budget()
            {
                Err(UNKNOWN)
            } else if !self.report.findings[row].additional.is_empty()
                || self.groups.keys().any(|(k, p)| *k != kind && *p == id)
            {
                Err("同一文件还有其他引用，已保护。")
            } else if (kind == Kind::Driver) != unit.driver() || !unit.owned_by(app, self.guard) {
                Err(OWNER)
            } else {
                verify(&unit)
            };
            match result {
                Ok(stamp) => {
                    promoted.insert(unit.address());
                    items.push(Candidate {
                        entry: app.clone(),
                        target: Target::Service(unit),
                        stamp,
                    });
                }
                Err(why) => {
                    let reason = &mut self.report.findings[row].reason;
                    reason.push('\n');
                    reason.push_str(why);
                }
            }
        }
        // No more calls to reference() after this point.
        self.report
            .findings
            .retain(|f| !promoted.contains(&f.address));
    }
}
