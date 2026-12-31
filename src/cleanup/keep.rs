//! Session-only exclusions. A displayed path is never parsed back into an action.
use super::{Target, is_isolated, rules};
use crate::command;
use std::path::PathBuf;

#[derive(Clone, Debug, Eq, PartialEq)]
enum Scope {
    Folder,
    Task,
    Service,
    Binding(bool, u32),
    Run(bool, u32),
    UserKey,
    MachineKey(u32),
}

#[derive(Clone, Debug)]
pub struct KeepPath {
    scope: Scope,
    normalized: PathBuf,
    address: String,
}

impl KeepPath {
    pub(super) fn from_target(target: &Target) -> Option<Self> {
        let (scope, normalized) = match target {
            Target::Retired(link) => (Scope::Folder, rules::lower(&link.path)),
            Target::Run(v) => (Scope::Run(v.user, v.view), v.name.to_lowercase()),
            Target::Task(name) => (Scope::Task, name.to_lowercase()),
            Target::Service(unit) => (Scope::Service, unit.name.to_lowercase()),
            Target::Binding(b) => (Scope::Binding(b.user, b.view), b.address().to_lowercase()),
            Target::Folder(path)
            | Target::VerifiedFolder(path, _)
            | Target::Shortcut(path)
            | Target::UninstallLink(path)
            | Target::StartupLink(path) => {
                let raw = path.to_str()?;
                command::local_path(raw)?;
                // Known folders and usernames need not be valid product names.
                let child = matches!(target, Target::VerifiedFolder(_, super::Contents::Child));
                if !child && !rules::segment(path.file_name()?.to_str()?)
                    || raw
                        .trim_end_matches(['\\', '/'])
                        .split(['\\', '/'])
                        .skip(1)
                        .any(|s| s.is_empty() || s.ends_with(['.', ' ']) || is_isolated(s))
                {
                    return None;
                }
                (Scope::Folder, rules::lower(path))
            }
            Target::Install(s) => {
                // Keep the same scope as an ordinary key so a parent cannot
                // move across an exclusion of these two values.
                let k = &s.key;
                let scope = if k.user {
                    Scope::UserKey
                } else {
                    Scope::MachineKey(k.view)
                };
                (scope, k.path.to_lowercase())
            }
            Target::Key(key) | Target::VerifiedKey(key) if rules::valid_leaf(key) => {
                // HKCU\Software is shared across views for these preference keys.
                let scope = if key.user {
                    Scope::UserKey
                } else {
                    Scope::MachineKey(key.physical_view())
                };
                (scope, key.path.to_lowercase())
            }
            Target::Key(_) | Target::VerifiedKey(_) => return None,
        };
        Some(Self {
            scope,
            normalized: normalized.into(),
            address: target.address(),
        })
    }

    pub fn address(&self) -> String {
        self.address.clone()
    }
}

#[derive(Clone, Default)]
pub struct KeepList(Vec<KeepPath>);

impl KeepList {
    pub fn paths(&self) -> &[KeepPath] {
        &self.0
    }

    pub fn add(&mut self, path: KeepPath) {
        if self.exact(&path).is_none() {
            self.0.push(path);
        }
    }

    pub fn remove(&mut self, index: usize) {
        if index < self.0.len() {
            self.0.remove(index);
        }
    }

    pub fn exact(&self, path: &KeepPath) -> Option<usize> {
        self.0
            .iter()
            .position(|p| p.scope == path.scope && p.normalized == path.normalized)
    }

    pub fn protecting(&self, path: &KeepPath) -> Option<&KeepPath> {
        // Renaming a parent would also move everything the user wanted to keep.
        self.0.iter().find(|p| {
            p.scope == path.scope
                && (p.normalized.starts_with(&path.normalized)
                    || path.normalized.starts_with(&p.normalized))
        })
    }

    pub fn protects(&self, path: &KeepPath) -> bool {
        self.protecting(path).is_some()
    }

    pub(super) fn blocks(&self, target: &Target) -> bool {
        !self.0.is_empty() && KeepPath::from_target(target).is_some_and(|p| self.protects(&p))
    }
}

#[cfg(test)]
pub(crate) fn test_folder(path: &str) -> KeepPath {
    KeepPath::from_target(&Target::Folder(path.into())).unwrap()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cleanup::KeyPath;
    use windows_sys::Win32::System::Registry::{KEY_WOW64_32KEY as X86, KEY_WOW64_64KEY as X64};

    fn key(user: bool, view: u32, path: &str) -> Target {
        Target::Key(KeyPath {
            user,
            view,
            path: path.into(),
            registration: false,
        })
    }

    #[test]
    fn folder_scope_is_case_insensitive_and_component_based() {
        let mut keep = KeepList::default();
        keep.add(test_folder(r"C:\Program Files\Orbit Studio\Profiles"));
        keep.add(test_folder("c:/program files/ORBIT STUDIO/profiles/"));
        assert_eq!(keep.paths().len(), 1);
        assert_eq!(
            keep.paths()[0].address(),
            r"C:\Program Files\Orbit Studio\Profiles"
        );
        let parent = test_folder(r"C:\Program Files\Orbit Studio");
        assert_eq!(keep.exact(&parent), None);
        assert!(keep.protects(&parent));
        assert!(keep.protects(&test_folder(
            r"C:\Program Files\Orbit Studio\Profiles\项目组"
        )));
        assert!(!keep.protects(&test_folder(r"C:\Program Files\Orbit Studio\Profiles2")));
        assert!(!keep.protects(&test_folder(r"D:\Program Files\Orbit Studio")));
        keep.remove(10);
        assert!(keep.protects(&parent));
        keep.remove(0);
        assert!(!keep.protects(&parent));
    }

    #[test]
    fn preference_keys_respect_hive_and_machine_view() {
        let mut keep = KeepList::default();
        for view in [X64, X86] {
            keep.add(KeepPath::from_target(&key(true, view, r"Software\Orbit")).unwrap());
        }
        assert_eq!(keep.paths().len(), 1);
        assert!(keep.blocks(&key(true, X86, r"Software\ORBIT\Profiles")));
        assert!(!keep.blocks(&key(true, X64, r"Software\OrbitPlus")));
        assert!(!keep.blocks(&key(false, X64, r"Software\Orbit")));
        keep.add(KeepPath::from_target(&key(false, X86, r"Software\Orbit\Profiles")).unwrap());
        assert!(keep.blocks(&key(false, X86, r"Software\Orbit")));
        assert!(!keep.blocks(&key(false, X64, r"Software\Orbit")));
    }

    #[test]
    fn only_product_folders_and_valid_preferences_can_be_kept() {
        for path in [
            r"C:\",
            r"relative\Orbit",
            r"\\host\share\Orbit",
            r"D:\..\Orbit",
            r"C:\Windows",
            r"C:\Users\A\AppData\Local\Orbit:stream",
            r"D:\Apps\Orbit.\Profiles",
        ] {
            assert!(
                KeepPath::from_target(&Target::Folder(path.into())).is_none(),
                "{path}"
            );
        }
        let _ = test_folder(r"C:\Users\A\AppData\Local\Orbit");
        assert!(KeepPath::from_target(&key(true, 0, r"Software\Orbit")).is_none());
        assert!(KeepPath::from_target(&key(true, X64, r"Software\Classes")).is_none());
        let registration = Target::Key(KeyPath {
            user: true,
            view: X64,
            path: format!(r"{}\Orbit", crate::registry::ROOT),
            registration: true,
        });
        assert!(KeepPath::from_target(&registration).is_none());
    }
}
