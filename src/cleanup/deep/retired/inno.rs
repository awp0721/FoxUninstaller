//! Menu entries with an independent, structured installation record. The
//! record is evidence only. It never supplies a path, argument or operation.
mod log;
use super::*;
use crate::cleanup::deep::Reader;
use std::{io::Read, os::windows::fs::MetadataExt};
use windows_sys::Win32::System::Registry::{KEY_WOW64_32KEY as X86, KEY_WOW64_64KEY as X64};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(in crate::cleanup) enum Package {
    Rad,
    Ofx,
}
use Package::*;

const RAD_GROUP: &str = "Embarcadero RAD Studio 10.4";
const OFX_GROUP: &str = "Boris FX Continuum OFX";
const MODIFY: &str = "/u0={A451F50E-6BFC-4D04-BCF4-B434BA4FC19D}";
const REMOVE: &str = "unins000.exe";
const UNINS_RAD: &str = "c2c23f901f875e128df591b1b46b99a8a0d6acb16f69669af77de3ab4dc9f477";
const UNINS_OFX: &str = "e82e239bd3619f9df63696ad4c2af79f6a7a7ba8f1d3f608ca956f1c44fea21b";
const BDS: &str = "a7d46fb588c07788efd78b397791e3ec643e632287ab5a75670bf18ff25a94cc";
const HELPER: &str = "532f6eae84bdb41cb8e4272c4ed46b554ca4ce8c7d8ec7beca2f35a3158abc9a";

pub(in crate::cleanup) struct Tool {
    pub package: Package,
    relative: &'static str,
    pub description: &'static str,
    pub argument: Option<&'static str>,
    digest: &'static str,
}

// Version-specific binary fingerprints are vetoes for replacements/updates,
// never evidence on their own. A desktop copy has no matching menu group.
pub(in crate::cleanup) fn tool(link: &Path) -> Option<Tool> {
    let group = link.parent()?.file_name()?.to_str()?;
    let name = link.file_name()?.to_str()?;
    let (package, relative, description, argument, digest) = match (group, name) {
        (RAD_GROUP, "Delphi 10.4.lnk") => (
            Rad,
            r"bin\bds.exe",
            "This will run the Delphi 10.4 Program",
            Some("-pDelphi"),
            BDS,
        ),
        (RAD_GROUP, "License Manager.lnk") => (
            Rad,
            r"bin\LicenseManager.exe",
            "This will run the License Manager Program",
            None,
            "f1d41f3066932bdf2ba77f7759cf742166d63f50fc5662c08569892da7f1419d",
        ),
        (RAD_GROUP, "Migration Tool.lnk") => (
            Rad,
            r"bin\migrationtool.exe",
            "Run the setting migration tool",
            None,
            "2438ad9d858982a8a825c28e1825b851b7f8eba3b37eab7252b2a3ed5f90f45d",
        ),
        (RAD_GROUP, "XML Mapper.lnk") => (
            Rad,
            r"bin\xmlmapper.exe",
            "Run the XML Mapper tool",
            None,
            "ee3c6883c66b18d1fbca014304d5741e883146f78f8e0e87495798d70f6e04f8",
        ),
        (RAD_GROUP, "Uninstall.lnk") => (
            Rad,
            REMOVE,
            "Uninstall this Embarcadero product",
            None,
            UNINS_RAD,
        ),
        (RAD_GROUP, "Modify, Repair, Uninstall.lnk") => (
            Rad,
            "UninsHs.exe",
            "Modify, Repair, Uninstall this Embarcadero product",
            Some(MODIFY),
            HELPER,
        ),
        (OFX_GROUP, "Continuum Particle Illusion.lnk") => (
            Ofx,
            r"17\lib\ParticleIllusion\Particle Illusion.exe",
            "",
            None,
            "b298c4148cdefc1acce0424072656d62517a16a7cc4013bfa42f542a4345597b",
        ),
        (OFX_GROUP, "Continuum Title Studio.lnk") => (
            Ofx,
            r"17\lib\BFX_App\Title Studio.exe",
            "",
            None,
            "91570e79400e06a8c4794c732797d1c5cc0b660626223b5fa9ea90e12dec1356",
        ),
        _ => return None,
    };
    Some(Tool {
        package,
        relative,
        description,
        argument,
        digest,
    })
}

pub(in crate::cleanup) fn pair(link: &Path, target: &Path) -> Option<Package> {
    let t = tool(link)?;
    let home = t.package.home(target)?;
    (command::local_drive(target)
        && home.join(t.relative).as_os_str() == target.as_os_str()
        && lookup::path_from(target.to_str()?)?.as_os_str() == target.as_os_str())
    .then_some(t.package)
}

impl Package {
    pub(super) fn key(self) -> &'static str {
        match self {
            Rad => "{A451F50E-6BFC-4D04-BCF4-B434BA4FC19D}_is1",
            Ofx => "{CD3E4D20-4EAA-461F-9025-FAD60661D06D}_is1",
        }
    }
    fn group(self) -> &'static str {
        match self {
            Rad => RAD_GROUP,
            Ofx => OFX_GROUP,
        }
    }
    pub(super) fn home(self, target: &Path) -> Option<&Path> {
        let drive = target.ancestors().last()?;
        let home = match self {
            Rad => "21.0",
            Ofx => r"Program Files\BorisFX\ContinuumOFX",
        };
        let expected = drive.join(home);
        target
            .ancestors()
            .find(|p| p.as_os_str() == expected.as_os_str())
    }
    pub(super) fn same_product(self, app: &Entry) -> bool {
        let name = app.name.to_ascii_lowercase();
        app.source.key.eq_ignore_ascii_case(self.key())
            || match self {
                Rad => {
                    name.starts_with("embarcadero rad studio")
                        || name.starts_with("embarcadero delphi")
                }
                Ofx => {
                    name.replace(' ', "").starts_with("borisfxcontinuum")
                        && (name.contains("ofx") || name.contains("openfx"))
                }
            }
    }
    pub(super) fn scope(self, roots: &Roots, link: &Path, target: &Path) -> bool {
        let mut common = roots.shortcuts.iter().filter(|r| r.menu && !r.user);
        let id = rules::reference_path(link);
        pair(link, target) == Some(self)
            && roots.shortcut_location(link, false)
            && common
                .next()
                .is_some_and(|r| link.parent() == Some(&r.dir.join(self.group())))
            && common.next().is_none()
            && !roots
                .shortcuts
                .iter()
                .any(|r| (r.user || !r.menu) && rules::below(&rules::reference_path(&r.dir), &id))
            && [link, target]
                .iter()
                .all(|p| p.ancestors().last().is_some_and(files::fixed))
            && (self != Ofx
                || roots.program_files.first().is_some_and(|dir| {
                    Some(dir.join(r"BorisFX\ContinuumOFX").as_path()) == self.home(target)
                }))
    }
    fn registration(self, app: &Entry, home: &Path) -> Option<String> {
        let remover = home.join(REMOVE);
        let (view, name, publisher, version, setup, icon, command) = match self {
            Rad => (
                X86,
                RAD_GROUP,
                "Lsuper",
                "27.0.37889.9797",
                "5.6.1 (u)",
                r"Bin\bds.exe",
                format!("\"{}\" {MODIFY}", home.join("UninsHs.exe").display()),
            ),
            Ofx => (
                X64,
                "Boris FX Continuum 2024 Plug-ins for OpenFX and Compatible Products",
                "Boris FX, Inc.",
                "17.0.1",
                "6.2.2",
                r"17\uninstall.ico",
                format!("\"{}\"", remover.display()),
            ),
        };
        if app.source.user
            || app.source.key != self.key()
            || app.source.view != view
            || app.name != name
            || app.version != version
            || app.publisher != publisher
            || app.icon != home.join(icon).to_str()?
            || app.command != command
            || app.location.as_deref() != Some(home)
            || !rules::supports_force(app)
        {
            return None;
        }
        let r = Reader::open(false, view, &format!(r"{}\{}", registry::ROOT, self.key())).ok()?;
        for (key, value) in [
            ("DisplayName", name),
            ("DisplayVersion", version),
            ("Publisher", publisher),
            ("DisplayIcon", &app.icon),
            ("InstallLocation", &format!("{}\\", home.display())),
            ("Inno Setup: App Path", home.to_str()?),
            ("Inno Setup: Icon Group", self.group()),
            ("Inno Setup: Setup Version", setup),
            ("UninstallString", &command),
            (
                "QuietUninstallString",
                &format!("\"{}\" /SILENT", remover.display()),
            ),
        ] {
            if r.strict_string(key).ok()? != value {
                return None;
            }
        }
        let date = r.strict_string("InstallDate").ok()?;
        (date.len() == 8 && !app.date.is_empty() && crate::catalog::display_date(&date) == app.date)
            .then_some(date)
    }

    pub(super) fn prove(
        self,
        probe: &Probe,
        app: &Entry,
        roots: &Roots,
        obs: &Observation,
    ) -> Option<Proof> {
        let t = tool(&obs.path)?;
        let home = self.home(&obs.direct)?;
        if obs.owner != app.source
            || !self.scope(roots, &obs.path, &obs.direct)
            || !verified::single_source(app)
        {
            return None;
        }
        let date = self.registration(app, home)?;
        let dir = files::inspect(home).ok()?;
        let remover = home.join(REMOVE);
        let main = if self == Rad {
            home.join(r"bin\bds.exe")
        } else {
            obs.direct.clone()
        };
        let alternate = (self == Rad).then(|| home.join("UninsHs.exe"));
        let log_path = home.join("unins000.dat");
        let (_dirs, log, meta) = files::product::open_image(&log_path)?;
        let start = log.metadata().ok()?.creation_time();
        let end = meta.revision;
        let mut images = vec![
            (&remover, if self == Rad { UNINS_RAD } else { UNINS_OFX }),
            (&main, if self == Rad { BDS } else { t.digest }),
        ];
        if let Some(helper) = &alternate {
            images.push((helper, HELPER));
        }
        if !images.iter().any(|(p, _)| **p == obs.direct) {
            images.push((&obs.direct, t.digest));
        }
        let (_parents, link, _) = files::product::open_image(&obs.path)?;
        let times = link.metadata().ok()?;
        let created = times.creation_time();
        if !one_install(start, created, times.last_write_time(), end)
            || local_date(created)? != date
            || !files::inno_installed(&obs.path, &obs.direct, &obs.stamp)
        {
            return None;
        }
        let mut held = Vec::new();
        for (path, digest) in images {
            if !probe.launch_allowed(path) {
                return None;
            }
            let handles = files::product::open_image(path)?;
            let time = handles.1.metadata().ok()?.creation_time();
            if !(start..=created).contains(&time)
                || crate::local::sha256(&bytes(&handles.1, 32 << 20)?).ok()?
                    != format!("sha256:{digest}")
            {
                return None;
            }
            held.push(handles);
        }
        let payload = alternate.as_ref().unwrap_or(&obs.direct);
        log::confirm(self, &bytes(&log, 4 << 20)?, &obs.path, payload)?;
        if self.registration(app, home)? != date || files::inspect(home).ok()? != dir {
            return None;
        }
        Some(Proof {
            seen: obs.clone(),
            entry: app.clone(),
            main,
            remover: Some(remover),
            alternate,
            home: dir,
            root_volume: if self == Rad {
                Some(files::product_volume(home).ok()?.1)
            } else {
                None
            },
            basis: "公共菜单入口与 Inno 安装器日志中的唯一记录、安装登记及创建时间一致，已核对程序指纹、链接参数、目录和目标文件标识。须原登记和整个安装目录均消失，且入口未变。",
        })
    }
}

fn one_install(start: u64, created: u64, modified: u64, end: u64) -> bool {
    const SECOND: u64 = 10_000_000;
    start > 0
        && [start, created, modified, end].is_sorted()
        && end - start <= 300 * SECOND
        && end - created <= 2 * SECOND
}

fn bytes(file: &std::fs::File, max: u64) -> Option<Vec<u8>> {
    let n = file.metadata().ok()?.len();
    if n == 0 || n > max {
        return None;
    }
    let mut out = Vec::with_capacity(n as usize);
    file.take(max + 1).read_to_end(&mut out).ok()?;
    (n == out.len() as u64).then_some(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn stale_recreated_or_backdated_entries_are_vetoed() {
        assert!(one_install(1, 100, 110, 200));
        assert!(!one_install(0, 100, 110, 200));
        assert!(!one_install(1, 100, 210, 200));
        assert!(!one_install(1, 100, 110, 20_000_101));
        assert!(!one_install(1, 3_000_000_010, 3_000_000_011, 3_000_000_012));
    }
    #[test]
    fn ofx_cannot_borrow_a_title_from_ae_or_another_version() {
        let link = Path::new(r"C:\Programs\Boris FX Continuum OFX\Continuum Title Studio.lnk");
        let target =
            Path::new(r"C:\Program Files\BorisFX\ContinuumOFX\17\lib\BFX_App\Title Studio.exe");
        assert_eq!(pair(link, target), Some(Ofx));
        for value in ["ContinuumAE", "Other"] {
            assert!(
                pair(
                    link,
                    Path::new(&target.to_str().unwrap().replace("ContinuumOFX", value))
                )
                .is_none()
            );
        }
        assert!(
            pair(
                link,
                Path::new(&target.to_str().unwrap().replace("17", "18"))
            )
            .is_none()
        );
        assert!(
            pair(
                &link.with_file_name("Continuum Particle Illusion.lnk"),
                target
            )
            .is_none()
        );
    }
}
