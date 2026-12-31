//! Evidence for restoring installation settings survives removal of the
//! uninstall entry. A new occupant of the original path is never a match.
use super::*;
use crate::cleanup::files::product::image_id;
use crate::{
    cleanup::{Stamp, digest, lookup},
    local, registry,
};
use std::path::PathBuf;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::cleanup) struct Install {
    pub key: KeyPath,
    file: PathBuf,
    registration: String,
    image: String,
}

fn fingerprint(app: &Entry) -> Option<String> {
    let location = app.location.as_deref().map_or(Some(""), Path::to_str)?;
    let mut data = Vec::new();
    for part in [
        &app.name,
        &app.publisher,
        &app.version,
        &app.source.key,
        &app.icon,
        &app.command,
        location,
    ] {
        data.extend_from_slice(&(part.len() as u64).to_le_bytes());
        data.extend_from_slice(part.as_bytes());
    }
    local::sha256(&data).ok()
}

impl Install {
    pub(super) fn new(
        key: KeyPath,
        file: &Path,
        app: &Entry,
        identifier: Option<&Stamp>,
    ) -> Option<Self> {
        let target = Self {
            key,
            file: file.to_owned(),
            registration: fingerprint(app)?,
            image: match identifier {
                Some(stamp) => image_id(stamp)?,
                None => "missing".into(),
            },
        };
        target.valid().then_some(target)
    }

    pub(in crate::cleanup) fn encode(&self) -> String {
        format!(
            "{}\t{}\t{}\t{}",
            self.key.path,
            self.file.display(),
            self.registration,
            self.image
        )
    }

    pub(in crate::cleanup) fn decode(user: bool, view: u32, raw: &str) -> Option<Self> {
        let mut parts = raw.split('\t');
        let target = Self {
            key: KeyPath {
                user,
                view,
                registration: false,
                path: parts.next()?.into(),
            },
            file: parts.next()?.into(),
            registration: parts.next()?.into(),
            image: parts.next()?.into(),
        };
        (parts.next().is_none() && target.valid()).then_some(target)
    }

    fn valid(&self) -> bool {
        let k = &self.key;
        let Some(dir) = self.file.parent() else {
            return false;
        };
        if !digest(&self.registration)
            || !rules::valid_key(k)
            || k.registration
            || !self
                .file
                .extension()
                .is_some_and(|n| n.eq_ignore_ascii_case("exe"))
            || !self.file.to_str().is_some_and(|s| {
                rules::clean_text(s) && lookup::path_from(s).is_some_and(|p| p.as_os_str() == s)
            })
            || !shared::specific_folder(&rules::reference_path(dir), locations::usable)
        {
            return false;
        }
        let Some((parent, name)) = k.path.rsplit_once('\\') else {
            return false;
        };
        if k.view == X64 {
            parent == "Software"
                && digest(&self.image)
                && (!k.user || keys::pair::valid(k))
                && dir
                    .file_name()
                    .is_some_and(|n| n.eq_ignore_ascii_case(name))
        } else {
            !k.user
                && k.view == X86
                && parent.split('\\').count() == 2
                && self.image == "missing"
                && dir.parent().is_some_and(|p| p.parent().is_none())
                && dir
                    .file_name()
                    .and_then(|s| s.to_str())
                    .is_some_and(|s| s.starts_with(&format!("{name} ")))
        }
    }

    fn available(&self, dir: &Path) -> bool {
        if self.key.view == X86 {
            return missing_root(dir);
        }
        if dir
            .symlink_metadata()
            .is_err_and(|e| e.kind() == io::ErrorKind::NotFound)
        {
            return files::pin_missing(dir).is_ok() || missing_root(dir);
        }
        files::product::identified(&self.file)
            .is_some_and(|(_, s)| image_id(&s).as_ref() == Some(&self.image))
    }

    fn original_or_absent(&self, guard: &Guard, dir: &Path, name: &str) -> bool {
        let source = crate::catalog::Source {
            user: false,
            view: self.key.view,
            key: name.into(),
        };
        let mut seen = false;
        for &app in &guard.entries {
            if app.source == source {
                if !unique(app, guard, name, dir)
                    || fingerprint(app).as_ref() != Some(&self.registration)
                {
                    return false;
                }
                seen = true;
            } else if app.source.key.eq_ignore_ascii_case(name)
                || rules::aliases(app)
                    .iter()
                    .any(|a| rules::compact(a) == rules::compact(name))
            {
                return false;
            }
        }
        seen || registry::absent(&source) && !guard.claimed(&rules::reference_path(dir))
    }

    fn can_restore(&self) -> bool {
        let k = &self.key;
        let Some((_, name)) = k.path.rsplit_once('\\') else {
            return false;
        };
        let Some(dir) = self.file.parent() else {
            return false;
        };
        if !self.valid()
            || !verified::source_clear(false, k.view, name)
            || !absent(&KeyPath {
                user: false,
                view: if k.view == X64 { X86 } else { X64 },
                ..k.clone()
            })
            || !self.available(dir)
        {
            return false;
        }
        let current = registry::enumerate();
        let guard = Guard::new(current.items.iter().map(|i| &i.data));
        if current.skipped != 0 || !self.original_or_absent(&guard, dir, name) {
            return false;
        }
        if k.user {
            let machine = KeyPath {
                user: false,
                ..k.clone()
            };
            absent(&machine)
                || keys::inspect_leaf(&machine).is_ok_and(|(_, values)| paired(&values, dir))
        } else {
            let user = KeyPath {
                user: true,
                view: X64,
                ..k.clone()
            };
            absent(&user) || k.view == X64 && compatible_user_key(&user, dir)
        }
    }

    pub(in crate::cleanup) fn finish(
        &self,
        id: &str,
        stamp: &Stamp,
        purge: bool,
    ) -> io::Result<()> {
        if !purge && !self.can_restore() {
            return Err(io::Error::other(
                "原安装目录、程序身份或其他范围的登记已变化，已保留备份。",
            ));
        }
        let k = &self.key;
        if k.user {
            keys::pair::finish(k, id, stamp, self.file.parent(), purge)
        } else if purge {
            keys::purge(k, id, stamp)
        } else {
            keys::restore(k, id, stamp, None)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        catalog::fixture,
        cleanup::{KeepList, KeepPath, Target},
    };

    fn sample() -> (Entry, Install) {
        let mut app = fixture("Harbor Suite", "Harbor LLC", "2.7.1", None, false);
        app.source.view = X64;
        app.location = Some(r"E:\Apps\Harbor Suite".into());
        app.icon = r"E:\Apps\Harbor Suite\ClientApp.exe".into();
        app.command = r"E:\Apps\Harbor Suite\uninstall.exe".into();
        let key = KeyPath {
            user: true,
            view: X64,
            path: r"Software\Harbor Suite".into(),
            registration: false,
        };
        let image = Stamp {
            identity: "a".repeat(40),
            revision: 127,
        };
        let item = Install::new(key, Path::new(&app.icon), &app, Some(&image)).unwrap();
        (app, item)
    }

    #[test]
    fn receipt_binds_the_installation_and_excludes_parent_renames() {
        let (_, s) = sample();
        let raw = s.encode();
        assert_eq!(Install::decode(true, X64, &raw), Some(s.clone()));
        assert!(Install::decode(true, X86, &raw).is_none());
        assert!(Install::decode(true, X64, &format!("{raw}\textra")).is_none());
        assert!(
            Install::decode(
                true,
                X64,
                &raw.replace("Software\\Harbor Suite", "Software\\Microsoft")
            )
            .is_none()
        );
        assert!(Install::decode(true, X64, &raw.replace("E:\\Apps", "E:\\Windows")).is_none());
        assert!(Install::decode(true, X64, &raw.replace("E:\\Apps", "E:\\Apps\\..")).is_none());
        assert!(
            Install::decode(true, X64, &raw.replace("ClientApp.exe", "ClientApp.dll")).is_none()
        );
        assert!(Install::decode(true, X64, &raw.replace("sha256:", "other:")).is_none());
        let mut keep = KeepList::default();
        keep.add(KeepPath::from_target(&Target::Install(Box::new(s.clone()))).unwrap());
        assert!(keep.blocks(&Target::Key(s.key.clone())));
        assert!(!keep.blocks(&Target::Key(KeyPath {
            user: false,
            ..s.key
        })));
    }

    #[test]
    fn same_name_is_not_the_same_installation_after_reinstall() {
        let (app, s) = sample();
        let dir = app.location.as_deref().unwrap();
        let check =
            |e: &Entry| s.original_or_absent(&Guard::new([e].into_iter()), dir, &app.source.key);
        assert!(check(&app));
        let mut other = app.clone();
        other.publisher = "Another publisher".into();
        assert!(!check(&other));
        other = app.clone();
        other.version = "3.0".into();
        assert!(!check(&other));
        other = app.clone();
        other.icon = r"E:\Apps\Harbor Suite\New.exe".into();
        assert!(!check(&other));
        other = app.clone();
        other.component = true;
        assert!(!check(&other));
        other = app.clone();
        other.source.view = X86;
        assert!(!check(&other));
        let mut new = fixture("Another product", "Vendor", "1", None, false);
        new.location = Some(dir.join("Other"));
        assert!(!s.original_or_absent(&Guard::new([&app, &new].into_iter()), dir, &app.source.key));
        let replaced = Stamp {
            identity: "b".repeat(40),
            revision: 127,
        };
        assert_ne!(image_id(&replaced).unwrap(), s.image);
    }
}
