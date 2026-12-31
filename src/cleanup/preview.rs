//! Read-only selection preview. Reuse the current catalog for conflict checks,
//! never the result of a preview as input to a cleanup operation.
use super::{
    Estimate, Guard, KeepPath, PathPolicy, Preview, PreviewPath, Roots, Target, estimate, files,
    rules,
};
use crate::{catalog::Entry, registry};
use std::{fs, io, os::windows::fs::MetadataExt, path::Path};
use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;

pub fn preview(entry: &Entry, all: &[Entry], cancelled: &impl Fn() -> bool) -> Option<Preview> {
    if cancelled() {
        return None;
    }
    if entry.component {
        return Some(Preview::default());
    }
    let guard = Guard::new(all.iter().take_while(|_| !cancelled()));
    if cancelled() {
        return None;
    }
    indexed(entry, &Roots::system(), &guard, false, cancelled)
}

// A space report can share the catalog index and known folders across entries.
// It never needs to open application settings keys.
pub(super) fn indexed(
    entry: &Entry,
    roots: &Roots,
    guard: &Guard,
    folders_only: bool,
    cancelled: &impl Fn() -> bool,
) -> Option<Preview> {
    if cancelled() {
        return None;
    }
    if entry.component {
        return Some(Preview::default());
    }
    if !registry::unchanged(entry) {
        return Some(Preview {
            stale: true,
            ..Default::default()
        });
    }
    let mut preview = collect(entry, roots, guard, folders_only, cancelled)?;
    if !cancelled()
        && let Some(game) = crate::native::steam_install(entry)
    {
        // Steam can move a game without updating Windows' InstallLocation.
        // This evidence is only for browsing and size estimates. Never change
        // the registration, the catalog or targets of a cleanup operation.
        let key = rules::reference_path(&game);
        if preview
            .install
            .as_ref()
            .is_some_and(|(path, _)| rules::reference_path(path) == key)
        {
            return Some(preview);
        }
        preview.install = None;
        preview.install_index = None;
        preview
            .paths
            .retain(|p| rules::reference_path(Path::new(&p.path)) != key);
        let shared = guard.overlaps(entry, &key).next().is_some();
        preview.paths.insert(
            0,
            PreviewPath {
                label: "游戏目录",
                path: game.display().to_string(),
                reason: if shared {
                    "Steam 安装清单，目录与其他软件重叠"
                } else {
                    "来自 Steam 当前游戏库的安装清单"
                }
                .into(),
                policy: if shared {
                    PathPolicy::Shared
                } else {
                    PathPolicy::ReadOnly
                },
            },
        );
        if !shared && let Ok(stamp) = files::Probe::default().inspect(&game) {
            preview.install_index = Some(0);
            preview.install = Some((game, stamp));
        }
    }
    (!cancelled()).then_some(preview)
}

// A registered command or icon may point at a missing file. Infer a directory
// only from an existing EXE in a folder already accepted by the matching rules.
pub(super) fn contains_binary(dir: &Path, bin: &Path) -> bool {
    let (Some(parent), Some(name)) = (bin.parent(), bin.file_name()) else {
        return false;
    };
    if rules::lower(parent) != rules::lower(dir) {
        return false;
    }
    let path = dir.join(name);
    let Ok(_pins) = files::parents(&path) else {
        return false;
    };
    fs::symlink_metadata(path)
        .is_ok_and(|m| m.is_file() && m.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT == 0)
}

fn collect(
    entry: &Entry,
    roots: &Roots,
    guard: &Guard,
    folders_only: bool,
    cancelled: &impl Fn() -> bool,
) -> Option<Preview> {
    let mut preview = Preview::default();
    preview.paths.extend(
        guard
            .shared_paths(entry)
            .into_iter()
            .map(|shared| PreviewPath {
                label: "路径重叠",
                path: shared.path,
                reason: shared.reason,
                policy: PathPolicy::Shared,
            }),
    );
    let mut cache = files::Probe::default();
    let location = entry.location.as_deref().map(rules::lower);
    let binaries: Vec<_> = rules::binaries(entry).collect();
    let mut installs = Vec::new();
    for target in roots.targets(entry, false, guard) {
        if cancelled() {
            return None;
        }
        if folders_only && matches!(target, Target::Key(_)) {
            continue;
        }
        let stamp = match target.probe(&mut cache) {
            Ok(stamp) => stamp,
            Err(e) => {
                if e.kind() != io::ErrorKind::NotFound {
                    preview.skipped += 1;
                }
                continue;
            }
        };
        let (label, reason) = match &target {
            Target::Shortcut(_)
            | Target::Retired(_)
            | Target::UninstallLink(_)
            | Target::VerifiedFolder(..)
            | Target::Install(_)
            | Target::VerifiedKey(_)
            | Target::Run(_)
            | Target::Task(_)
            | Target::Service(_)
            | Target::Binding(_)
            | Target::StartupLink(_) => continue,
            Target::Key(_) => ("软件设置", "注册表键名匹配，可能含个人设置"),
            Target::Folder(dir) => {
                let registered = location.as_ref().is_some_and(|p| *p == rules::lower(dir));
                let binary = !registered && binaries.iter().any(|bin| contains_binary(dir, bin));
                if registered || (location.is_none() && binary) {
                    installs.push((preview.paths.len(), dir.clone(), stamp));
                } else if folders_only && !binary {
                    preview.related.push((dir.clone(), stamp));
                }
                if registered {
                    ("安装目录", "与登记的安装位置一致")
                } else if binary {
                    ("程序目录", "软件名与登记的程序路径匹配")
                } else {
                    ("关联目录", "软件名匹配，需核对内容")
                }
            }
        };
        preview.paths.push(PreviewPath {
            label,
            path: target.address(),
            reason: reason.into(),
            policy: KeepPath::from_target(&target)
                .map_or(PathPolicy::ReadOnly, PathPolicy::CanKeep),
        });
    }
    // Never sum related settings, guessed names or multiple binary locations.
    if installs.len() == 1 {
        let (index, path, stamp) = installs.pop()?;
        preview.install_index = Some(index);
        preview.install = Some((path, stamp));
    }
    (!cancelled()).then_some(preview)
}

pub fn estimate_size(preview: &Preview, cancelled: &impl Fn() -> bool) -> Option<Estimate> {
    let (path, stamp) = preview.install.as_ref()?;
    estimate::measure(path, stamp, cancelled)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        catalog::fixture,
        cleanup::{fake_uninstaller, new_id},
    };
    use std::path::PathBuf;

    #[test]
    fn cancellation_and_registration_changes_never_reuse_paths() {
        let (entry, registration) = fake_uninstaller(false);
        let all = std::slice::from_ref(&entry);
        assert!(preview(&entry, all, &|| true).is_none());
        let current = preview(&entry, all, &|| false).unwrap();
        assert!(!current.stale && current.install_index.is_none());
        drop(registration);
        let stale = preview(&entry, all, &|| false).unwrap();
        assert!(stale.stale && stale.paths.is_empty());
        assert!(estimate_size(&stale, &|| false).is_none());
    }

    struct Temp(PathBuf);
    impl Drop for Temp {
        fn drop(&mut self) {
            assert_eq!(
                self.0.parent().unwrap(),
                std::env::current_dir().unwrap().join("target")
            );
            assert!(
                self.0
                    .file_name()
                    .unwrap()
                    .to_string_lossy()
                    .starts_with("FoxPreview")
            );
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn only_one_verified_installation_can_supply_a_size() {
        let name = format!("FoxPreview{}", new_id().unwrap());
        let base = std::env::current_dir().unwrap().join("target").join(&name);
        fs::create_dir(&base).unwrap();
        let temp = Temp(base);
        let apps = temp.0.join("Apps");
        let data = temp.0.join("Data");
        let install = apps.join(&name);
        let settings = data.join(&name);
        fs::create_dir_all(&install).unwrap();
        fs::create_dir_all(&settings).unwrap();
        fs::write(settings.join("user.txt"), b"settings").unwrap();
        let roots = Roots {
            folders: vec![(apps, true), (data, true)],
            ..Roots::default()
        };
        let inspect = |e: &Entry| collect(e, &roots, &Guard::default(), false, &|| false).unwrap();
        let mut entry = fixture(&name, "", "", None, true);
        let exe = install.join("remove.exe");
        entry.command = format!("\"{}\"", exe.display());
        let guessed = inspect(&entry);
        assert_eq!(guessed.paths.len(), 2);
        assert!(guessed.install_index.is_none() && estimate_size(&guessed, &|| false).is_none());

        fs::write(&exe, b"abc").unwrap();
        let inferred = inspect(&entry);
        assert_eq!(
            inferred.paths[inferred.install_index.unwrap()].path,
            install.to_string_lossy()
        );
        assert_eq!(estimate_size(&inferred, &|| false).unwrap().bytes, 3);
        let icon = settings.join("icon.exe");
        fs::write(&icon, b"icon").unwrap();
        entry.icon = icon.display().to_string();
        assert!(inspect(&entry).install_index.is_none());

        entry.location = Some(install.clone());
        let registered = inspect(&entry);
        assert_eq!(
            registered.paths[registered.install_index.unwrap()].label,
            "安装目录"
        );
        assert_eq!(estimate_size(&registered, &|| false).unwrap().bytes, 3);
        let mut other = fixture("Other", "", "", None, true);
        other.location = Some(install.join("OtherPlugin"));
        let guard = Guard::new(std::iter::once(&other));
        let shared = collect(&entry, &roots, &guard, false, &|| false).unwrap();
        assert!(shared.install_index.is_none());
        assert_eq!(shared.paths.len(), 2);
        assert!(matches!(shared.paths[0].policy, PathPolicy::Shared));
        assert!(shared.paths[0].reason.contains("Other"));
    }
}
