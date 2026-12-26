//! Explain overlapping registrations without opening their files or creating cleanup targets.
use super::rules::{self, Guard, Reference};
use crate::{catalog::Entry, command};
use std::{collections::HashSet, path::Path};

#[derive(Clone, Debug)]
pub struct SharedPath {
    pub path: String,
    pub reason: String,
}

// A broad or system-wide registration can block cleanup without being useful
// evidence that a particular application shares an installation directory.
fn specific(path: &str) -> bool {
    specific_folder(path, rules::segment)
}

pub(super) fn specific_folder(path: &str, valid_leaf: impl FnOnce(&str) -> bool) -> bool {
    let Some(dir) = command::local_path(path) else {
        return false;
    };
    let mut parts = path.split('\\').skip(1);
    if parts.next() == Some("users") && dir.components().count() <= 4 {
        return false;
    }
    !path.split('\\').any(|s| {
        matches!(
            s,
            "" | "."
                | ".."
                | "windows"
                | "winnt"
                | "system32"
                | "syswow64"
                | "winsxs"
                | "windowsapps"
                | "common files"
                | "microsoft shared"
                | "package cache"
                | "public"
                | "system volume information"
        )
    }) && dir
        .file_name()
        .and_then(|s| s.to_str())
        .is_some_and(valid_leaf)
}

impl Guard<'_> {
    pub(super) fn shared_paths(&self, entry: &Entry) -> Vec<SharedPath> {
        if entry.component {
            return Vec::new();
        }
        let mut found = Vec::new();
        let mut check = |dir: &Path| {
            let id = rules::reference_path(dir);
            if !specific(&id)
                || found
                    .iter()
                    .any(|p: &SharedPath| rules::reference_path(Path::new(&p.path)) == id)
            {
                return;
            }
            let mut owners = HashSet::new();
            let mut example = None;
            for (other_path, owner, kind) in self.overlaps(entry, &id) {
                let Some(other) = owner else { continue };
                if (*kind == Reference::Install && !specific(other_path))
                    || !owners.insert(&other.source)
                {
                    continue;
                }
                example.get_or_insert_with(|| {
                    let name = if rules::clean_text(&other.name) {
                        &other.name
                    } else {
                        "其他软件"
                    };
                    match kind {
                        Reference::Install if *other_path == id => {
                            format!("「{name}」也登记了此目录")
                        }
                        Reference::Install if other_path.len() > id.len() => {
                            format!("「{name}」登记在子目录中")
                        }
                        Reference::Install => format!("位于「{name}」的安装目录内"),
                        Reference::Uninstaller => format!("「{name}」的卸载器指向此处"),
                        Reference::Icon => format!("「{name}」的图标指向此处"),
                        Reference::Fox => unreachable!(),
                    }
                });
            }
            if let Some(mut reason) = example {
                if owners.len() > 1 {
                    reason = format!("{} 项登记重叠 · {reason}", owners.len());
                }
                found.push(SharedPath {
                    path: dir
                        .to_string_lossy()
                        .replace('/', "\\")
                        .trim_end_matches('\\')
                        .to_owned(),
                    reason,
                });
            }
        };
        if let Some(dir) = &entry.location {
            check(dir);
        }
        // Roots::targets also considers matching binary directories even
        // when the registered install location points somewhere else.
        let names = rules::aliases(entry);
        for bin in rules::binaries(entry) {
            if let Some(dir) = bin.parent()
                && let Some(leaf) = dir.file_name().and_then(|s| s.to_str())
                && names
                    .iter()
                    .any(|s| rules::compact(s) == rules::compact(leaf))
            {
                check(dir);
            }
        }
        found
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::catalog::fixture;

    fn app(name: &str, dir: &str) -> Entry {
        let mut e = fixture(name, "", "", None, false);
        e.location = Some(dir.into());
        e
    }

    #[test]
    fn only_distinct_registrations_with_overlapping_paths_are_named() {
        let first = app("Canvas Studio", r"D:\Apps\Canvas Studio\");
        let similar = app("Canvas Studio Lite", r"D:\Apps\Canvas Studio Lite");
        let mut same_name = app("Canvas Studio", r"D:\Apps\Elsewhere");
        same_name.source.user = true;
        let guard = Guard::new([&first, &similar, &same_name].into_iter());
        assert!(guard.shared_paths(&first).is_empty());

        let mut second = app("Brush Tools", "d:/APPS/Canvas Studio");
        second.icon = r"D:\Apps\Canvas Studio\icon.dll,0".into();
        let third = app("Palette Editor", r"D:\Apps\Canvas Studio\Palette");
        let guard = Guard::new([&first, &second, &third].into_iter());
        let matches = guard.shared_paths(&first);
        assert_eq!(matches.len(), 1);
        assert_eq!(matches[0].path, r"D:\Apps\Canvas Studio");
        assert!(matches[0].reason.contains("Brush Tools") && matches[0].reason.contains("2 项"));
        let guard = Guard::new([&first, &third].into_iter());
        assert!(guard.shared_paths(&first)[0].reason.contains("子目录"));
        assert!(
            guard.shared_paths(&third)[0]
                .reason
                .contains("Canvas Studio")
        );
    }

    #[test]
    fn equivalent_spelling_and_a_separate_binary_location_are_explained() {
        let mut first = app("Canvas Studio", r"D:\Apps\Canvas Studio");
        first.command = r#""D:\Tools\Canvas Studio\remove.exe" /uninstall"#.into();
        let other = app("Tool helper", r"D:\Tools\Canvas Studio");
        for path in [r"D:\Apps\\Canvas Studio", r"D:\Apps\.\Canvas Studio"] {
            let second = app("Brush Tools", path);
            let guard = Guard::new([&first, &second, &other].into_iter());
            let paths = guard.shared_paths(&first);
            assert_eq!(paths.len(), 2);
            assert!(paths[0].reason.contains("Brush Tools"));
            assert!(paths[1].reason.contains("Tool helper"));
        }
    }

    #[test]
    fn distinguish_file_references_and_exclude_public_folders() {
        let mut first = fixture("Canvas Studio", "", "", None, true);
        first.command = r#""D:\Apps\Canvas Studio\remove.exe" /uninstall"#.into();
        let mut second = app("Brush Tools", r"D:\Apps\Brush Tools");
        second.icon = r"D:\Apps\Canvas Studio\art.dll,0".into();
        assert!(
            Guard::new([&first, &second].into_iter()).shared_paths(&first)[0]
                .reason
                .contains("图标")
        );
        second.command = first.command.clone();
        assert!(
            Guard::new([&first, &second].into_iter()).shared_paths(&first)[0]
                .reason
                .contains("卸载器")
        );
        for dir in [
            r"C:\",
            r"C:\Windows\System32\Drivers\Vendor",
            r"C:\Program Files",
            r"C:\Program Files\Common Files\Vendor",
            r"C:\Users\Alice",
            r"C:\Users\Public\Vendor",
        ] {
            let a = app("Alpha", dir);
            let b = app("Beta", dir);
            assert!(Guard::new([&a, &b].into_iter()).shared_paths(&a).is_empty());
        }
    }
}
