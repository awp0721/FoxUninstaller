//! A small per-user recovery journal. It is created only when the user isolates an item.
//! Publish and flush the receipt before the move. Deleted or unreadable receipts never
//! authorize a restore or purge. Backups themselves remain on their original volume.
use super::{
    Contents, KeyPath, Record, Stamp, Target, files, is_isolated,
    rules::{self, Roots},
};
use std::{
    fs::{self, File},
    io::{self, Read, Write},
    os::windows::fs::OpenOptionsExt,
    path::{Path, PathBuf},
};
use windows_sys::Win32::Storage::FileSystem::FILE_FLAG_OPEN_REPARSE_POINT;

const MAX: u64 = 131072;
fn invalid() -> io::Error {
    io::Error::other("恢复清单无效、已变更或不属于当前用户。")
}

fn protect(bytes: Vec<u8>, seal: bool) -> io::Result<Vec<u8>> {
    crate::local::protect(bytes, seal, MAX)
}
fn encode(r: &Record) -> io::Result<Vec<u8>> {
    let encoded;
    let (kind, user, view, path) = match &r.target {
        Target::Folder(p) => ("folder", false, 0, p.to_str().ok_or_else(invalid)?),
        Target::VerifiedFolder(p, contents) => {
            let (kind, user) = match contents {
                Contents::Cache => ("privateFolder", true),
                Contents::Child => ("storageChild", true),
                Contents::Menu => ("menuFolder", false),
                Contents::Vacated => ("vacatedMenu", true),
                Contents::VacatedPublic => ("vacatedPublicMenu", false),
                Contents::Empty => ("emptyProduct", false),
            };
            (kind, user, 0, p.to_str().ok_or_else(invalid)?)
        }
        Target::Shortcut(p) => ("shortcut", false, 0, p.to_str().ok_or_else(invalid)?),
        Target::UninstallLink(p) => ("uninstallLink", false, 0, p.to_str().ok_or_else(invalid)?),
        Target::Retired(link) => {
            encoded = format!(
                "{}\t{}\t{:08x}",
                link.path.to_str().ok_or_else(invalid)?,
                link.program.to_str().ok_or_else(invalid)?,
                link.volume
            );
            ("retiredLink", false, 0, encoded.as_str())
        }
        Target::StartupLink(p) => ("startupLink", false, 0, p.to_str().ok_or_else(invalid)?),
        Target::Run(v) => ("runValue", v.user, v.view, v.name.as_str()),
        Target::Task(path) => ("task", false, 0, path.as_str()),
        Target::Service(unit) => {
            encoded = format!(
                "{}\t{}",
                unit.name,
                unit.image.to_str().ok_or_else(invalid)?
            );
            ("manualService", false, 0, encoded.as_str())
        }
        Target::Binding(b) => {
            encoded = b.encode();
            ("binding", b.user, b.view, encoded.as_str())
        }
        Target::VerifiedKey(k) if rules::app_path(k) && !r.stamp.is_digest() => {
            ("appPath", k.user, k.view, k.path.as_str())
        }
        Target::VerifiedKey(k) => ("leaf", k.user, k.view, k.path.as_str()),
        Target::Install(s) => {
            encoded = s.encode();
            ("installPaths", s.key.user, s.key.view, encoded.as_str())
        }
        Target::Key(k) => (
            if k.registration { "uninstall" } else { "key" },
            k.user,
            k.view,
            k.path.as_str(),
        ),
    };
    let raw = format!(
        "FOX/1\n{}\n{}\n{}\n{}\n{}\n{kind}\n{user}\n{view}\n{path}",
        r.id, r.date, r.name, r.stamp.identity, r.stamp.revision
    );
    protect(raw.into_bytes(), true)
}
fn decode(buf: Vec<u8>, id: &str, roots: &Roots) -> io::Result<Record> {
    let raw = String::from_utf8(protect(buf, false)?).map_err(|_| invalid())?;
    let lines: Vec<_> = raw.split('\n').collect();
    let [
        "FOX/1",
        token,
        date,
        name,
        identity,
        rev,
        kind,
        user,
        view,
        path,
    ] = lines.as_slice()
    else {
        return Err(invalid());
    };
    if *token != id
        || !is_isolated(id)
        || !rules::clean_text(name)
        || !rules::clean_text(date)
        || !rules::clean_text(identity)
        || path.contains(['\0', '\r'])
    {
        return Err(invalid());
    }
    let user = user.parse::<bool>().map_err(|_| invalid())?;
    let view = view.parse::<u32>().map_err(|_| invalid())?;
    let target = match *kind {
        "binding" if *rev == "0" && super::digest(identity) => Target::Binding(
            super::deep::components::Binding::decode(user, view, path).ok_or_else(invalid)?,
        ),
        "manualService" if !user && view == 0 && *rev == "0" && super::digest(identity) => {
            let (name, image) = path.split_once('\t').ok_or_else(invalid)?;
            let unit = super::deep::services::Unit {
                name: name.into(),
                image: image.into(),
            };
            if !unit.valid() {
                return Err(invalid());
            }
            Target::Service(unit)
        }
        "task"
            if !user
                && view == 0
                && *rev == "0"
                && super::digest(identity)
                && super::deep::tasks::valid_path(path) =>
        {
            Target::Task((*path).to_owned())
        }
        "runValue" if *rev == "0" && super::digest(identity) => {
            let value = super::keys::RunValue {
                user,
                view,
                name: (*path).to_owned(),
            };
            if !value.valid() {
                return Err(invalid());
            }
            Target::Run(value)
        }
        "shortcut" | "uninstallLink" | "startupLink" | "retiredLink"
            if !user
                && view == 0
                && identity.split_at_checked(40).is_some_and(|(file, hash)| {
                    file.bytes().all(|b| b.is_ascii_hexdigit()) && super::digest(hash)
                }) =>
        {
            match *kind {
                "shortcut" if roots.valid_shortcut(Path::new(path), false) => {
                    Target::Shortcut(PathBuf::from(path))
                }
                "uninstallLink" if roots.valid_shortcut(Path::new(path), false) => {
                    Target::UninstallLink(PathBuf::from(path))
                }
                "retiredLink" => {
                    let (original, rest) = path.split_once('\t').ok_or_else(invalid)?;
                    let (program, serial) = rest.split_once('\t').ok_or_else(invalid)?;
                    if serial.len() != 8 || !serial.bytes().all(|b| b.is_ascii_hexdigit()) {
                        return Err(invalid());
                    }
                    let link = super::deep::retired::Link {
                        path: original.into(),
                        program: program.into(),
                        volume: u32::from_str_radix(serial, 16).map_err(|_| invalid())?,
                    };
                    if !link.valid(roots) {
                        return Err(invalid());
                    }
                    Target::Retired(Box::new(link))
                }
                "startupLink" if roots.valid_startup_link(Path::new(path)) => {
                    Target::StartupLink(PathBuf::from(path))
                }
                _ => return Err(invalid()),
            }
        }
        "installPaths" if super::digest(identity) => Target::Install(Box::new(
            super::deep::settings::Install::decode(user, view, path).ok_or_else(invalid)?,
        )),
        "leaf" | "appPath" => {
            let k = KeyPath {
                user,
                view,
                path: (*path).to_owned(),
                registration: false,
            };
            let valid = if *kind == "appPath" {
                rules::app_path(&k)
                    && view == k.physical_view()
                    && super::keys::alias_parts(identity).is_some()
            } else {
                rules::valid_leaf(&k) && super::digest(identity)
            };
            if !valid {
                return Err(invalid());
            }
            Target::VerifiedKey(k)
        }
        "privateFolder" | "storageChild" | "menuFolder" | "vacatedMenu" | "vacatedPublicMenu"
        | "emptyProduct"
            if view == 0
                && identity.split_at_checked(40).is_some_and(|(dir, hash)| {
                    dir.bytes().all(|b| b.is_ascii_hexdigit()) && super::digest(hash)
                }) =>
        {
            let dir = Path::new(path);
            let contents = match *kind {
                "privateFolder" if user && roots.valid_private_folder(dir) => Contents::Cache,
                "storageChild" if user && roots.valid_data_child(dir) => Contents::Child,
                "menuFolder" if !user && roots.valid_menu_folder(dir) => Contents::Menu,
                "vacatedMenu"
                    if user
                        && roots.valid_menu_folder(dir)
                        && roots
                            .shortcuts
                            .iter()
                            .any(|r| r.menu && r.user && dir.parent() == Some(r.dir.as_path())) =>
                {
                    Contents::Vacated
                }
                "vacatedPublicMenu" if !user && roots.valid_public_menu(dir) => {
                    Contents::VacatedPublic
                }
                "emptyProduct" if !user && roots.valid_empty_folder(dir) => Contents::Empty,
                _ => return Err(invalid()),
            };
            Target::VerifiedFolder(dir.to_owned(), contents)
        }
        "folder"
            if roots.valid_folder(Path::new(path))
                && !user
                && view == 0
                && identity.len() == 40
                && identity.bytes().all(|b| b.is_ascii_hexdigit()) =>
        {
            Target::Folder(PathBuf::from(path))
        }
        "uninstall" | "key" => {
            let k = KeyPath {
                user,
                view,
                path: (*path).to_owned(),
                registration: *kind == "uninstall",
            };
            if !rules::valid_key(&k)
                || !matches!(
                    (k.registration, *identity),
                    (true, "zero" | "absent") | (false, "prefs")
                )
            {
                return Err(invalid());
            }
            Target::Key(k)
        }
        _ => return Err(invalid()),
    };
    Ok(Record {
        id: id.to_owned(),
        name: (*name).to_owned(),
        date: (*date).to_owned(),
        target,
        stamp: Stamp {
            identity: (*identity).to_owned(),
            revision: rev.parse().map_err(|_| invalid())?,
        },
    })
}

pub struct Vault {
    dir: PathBuf,
    _pins: Vec<File>,
}
impl Vault {
    // Never leave a renamed link in a startup folder. The vault already holds
    // non-delete-sharing handles to its full directory chain.
    pub(super) fn change_startup(
        &self,
        original: &Path,
        id: &str,
        stamp: &Stamp,
        roots: &Roots,
        undo: bool,
        purge: bool,
    ) -> io::Result<()> {
        if !is_isolated(id)
            || !roots.valid_startup_link(original)
            || roots
                .startup
                .iter()
                .any(|p| rules::below(p, &rules::reference_path(&self.dir)))
        {
            return Err(invalid());
        }
        let _pins = if purge {
            Vec::new()
        } else {
            files::parents(original)?
        };
        files::move_link(original, &self.dir.join(id), stamp, undo, purge)
    }
    pub(super) fn startup_exists(&self, id: &str) -> io::Result<()> {
        if !is_isolated(id) {
            return Err(invalid());
        }
        fs::symlink_metadata(self.dir.join(id)).map(|_| ())
    }

    pub fn system(create: bool) -> io::Result<Self> {
        let root = rules::local().ok_or_else(invalid)?;
        Self::open(&root.join("FoxUninstaller").join("Recovery"), create)
    }
    pub fn open(dir: &Path, create: bool) -> io::Result<Self> {
        if create {
            let parent = dir.parent().ok_or_else(invalid)?;
            let _pins = files::parents(parent)?;
            for folder in [parent, dir] {
                let _guard = files::parents(folder)?;
                if let Err(e) = fs::create_dir(folder)
                    && e.kind() != io::ErrorKind::AlreadyExists
                {
                    return Err(e);
                }
            }
        }
        let pins = files::parents(&dir.join("receipt"))?;
        Ok(Self {
            dir: dir.into(),
            _pins: pins,
        })
    }
    fn path(&self, id: &str) -> io::Result<PathBuf> {
        if !is_isolated(id) {
            return Err(invalid());
        }
        Ok(self.dir.join(format!("{id}.undo")))
    }
    pub fn save(&self, r: &Record, roots: &Roots) -> io::Result<()> {
        let path = self.path(&r.id)?;
        let data = encode(r)?;
        // Validate the on-disk representation, including path policy, before any change.
        if decode(data.clone(), &r.id, roots)? != *r {
            return Err(invalid());
        }
        let mut f = File::options()
            .create_new(true)
            .write(true)
            .share_mode(0)
            .open(&path)?;
        if let Err(e) = f.write_all(&data).and_then(|_| f.sync_all()) {
            drop(f);
            let _ = fs::remove_file(path);
            return Err(e);
        }
        Ok(())
    }
    pub(super) fn read(&self, id: &str, roots: &Roots) -> io::Result<Record> {
        let f = File::options()
            .read(true)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
            .open(self.path(id)?)?;
        let meta = f.metadata()?;
        if !meta.is_file() || meta.len() > MAX {
            return Err(invalid());
        }
        let mut buf = Vec::new();
        f.take(MAX + 1).read_to_end(&mut buf)?;
        decode(buf, id, roots)
    }
    pub fn verify(&self, r: &Record, roots: &Roots) -> io::Result<()> {
        if self.read(&r.id, roots)? != *r {
            return Err(invalid());
        }
        Ok(())
    }
    pub fn forget(&self, r: &Record, roots: &Roots) -> io::Result<()> {
        self.verify(r, roots)?;
        fs::remove_file(self.path(&r.id)?)
    }
    pub fn list(&self, roots: &Roots) -> io::Result<(Vec<Record>, usize)> {
        let mut records = Vec::new();
        let mut skipped = 0;
        for item in fs::read_dir(&self.dir)? {
            let name = item?.file_name();
            let Some(id) = name.to_str().and_then(|s| s.strip_suffix(".undo")) else {
                continue;
            };
            if !is_isolated(id) {
                continue;
            }
            match self.read(id, roots) {
                Ok(r) => records.push(r),
                Err(_) => skipped += 1,
            }
        }
        records.sort_by(|a, b| b.date.cmp(&a.date).then_with(|| a.name.cmp(&b.name)));
        Ok((records, skipped))
    }
}
