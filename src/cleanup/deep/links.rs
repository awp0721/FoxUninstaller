//! Extra evidence for one shortcut only. Neither the version resource nor
//! the .lnk is a source of paths to open. Both executables are independently
//! derived from the product's uninstall registration.
use super::{
    Entry, Guard, Roots, Target, locations, rules,
    verified::{self, Program},
};
use crate::{
    cleanup::{files, files::product::Product, shared},
    command,
};
use std::path::Path;

fn leaf(dir: &Path) -> Option<&str> {
    dir.file_name()?.to_str()
}
fn stem(file: &Path) -> Option<&str> {
    file.file_stem()?.to_str()
}
fn same(a: &Path, b: &Path) -> bool {
    rules::reference_path(a) == rules::reference_path(b)
}
fn numeric(s: &str) -> bool {
    s.contains('.')
        && s.len() <= 48
        && s.split('.')
            .all(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
}
fn uninstall_label(label: &str, name: &str) -> bool {
    ["卸载", "uninstall"].into_iter().any(|prefix| {
        label.eq_ignore_ascii_case(&format!("{prefix} {name}"))
            || label.eq_ignore_ascii_case(&format!("{prefix}{name}"))
    })
}

struct Layout<'a> {
    app: &'a Entry,
    main: &'a Path,
    remove: &'a Path,
    aliases: Vec<String>,
    key: &'a str,
}
impl Layout<'_> {
    fn named(&self, s: &str) -> bool {
        self.aliases.iter().any(|a| a.eq_ignore_ascii_case(s))
    }
    fn product(&self, v: &Product) -> bool {
        self.named(&v.name) && self.named(&v.description)
    }
    fn company(&self, v: &Product) -> bool {
        !self.app.publisher.is_empty() && v.company.eq_ignore_ascii_case(&self.app.publisher)
    }
    fn version(&self, v: &Product) -> bool {
        numeric(&self.app.version) && v.version == self.app.version
    }
    // Product names and publisher folders are never sufficient on their own.
    // Only a direct product menu or an exact installation leaf is considered.
    fn menu(&self, roots: &Roots, path: &Path, base: &Path) -> bool {
        let Some(parent) = path.parent() else {
            return false;
        };
        roots.shortcuts.iter().any(|r| {
            if self.app.source.user && !r.user {
                return false;
            }
            let Ok(relative) = parent.strip_prefix(&r.dir) else {
                return false;
            };
            if relative.as_os_str().is_empty() {
                return true;
            }
            if !r.menu || relative.components().count() != 1 {
                return false;
            }
            let Some(dir) = leaf(relative) else {
                return false;
            };
            self.named(dir)
                || self.app.location.as_deref().is_some_and(|p| same(p, base))
                    && leaf(base).is_some_and(|n| n.eq_ignore_ascii_case(dir))
                    && self.aliases.iter().any(|n| {
                        dir.get(..n.len())
                            .is_some_and(|s| s.eq_ignore_ascii_case(n))
                            && dir.get(n.len()..).is_some_and(|s| s.starts_with(' '))
                    })
        })
    }

    // A registered launcher next to a version directory, or a main EXE
    // and uninstaller inside the same exact registered version directory.
    fn versioned(&self, base: &Path, v: &Product, remover: &str) -> bool {
        let Some(install) = self.app.location.as_deref() else {
            return false;
        };
        if !self.main.parent().is_some_and(|d| same(d, base))
            || !self.product(v)
            || !self.version(v)
            || leaf(install) != Some(self.app.version.as_str())
            || !self.remove.parent().is_some_and(|d| same(d, install))
        {
            return false;
        }
        if same(base, install) {
            return verified::standard_remover(remover) && self.company(v);
        }
        install.parent().is_some_and(|p| same(p, base))
            && locations::usable(self.key)
            && leaf(base).is_some_and(|n| n.eq_ignore_ascii_case(self.key))
            && base.parent().and_then(leaf).is_some_and(|n| self.named(n))
            && remover.eq_ignore_ascii_case(&format!("{}uninstall", self.key))
    }

    fn bin_layout(&self, base: &Path, label: &str, v: &Product) -> bool {
        let Some(sub) = self.main.parent().and_then(|p| p.strip_prefix(base).ok()) else {
            return false;
        };
        let Some(sub) = sub.to_str() else {
            return false;
        };
        if !self.named(label) || !v.name.eq_ignore_ascii_case(label) {
            return false;
        }
        let original = self
            .main
            .file_name()
            .is_some_and(|n| n.eq_ignore_ascii_case(&v.original));
        match sub.to_ascii_lowercase().as_str() {
            "bin" => original && self.company(v),
            "bin\\32bit" | "bin\\64bit" | "bin\\x86" | "bin\\x64" | "bin\\arm64" => {
                self.product(v)
                    && self.version(v)
                    && self.key.eq_ignore_ascii_case(label)
                    && leaf(base).is_some_and(|n| n.replace('-', " ").eq_ignore_ascii_case(label))
            }
            _ => false,
        }
    }
}

pub(super) fn supplemental(
    app: &Entry,
    guard: &Guard,
    roots: &Roots,
    path: &Path,
    target: &Path,
) -> Option<Target> {
    let (icon, _) = command::icon_location(&app.icon)?;
    let main = verified::launch_path(icon.to_str()?)?;
    let plan = command::plan(app).ok()?;
    let remove = verified::launch_path(plan.file.to_str()?)?;
    let removal = same(target, &remove);
    if app.component
        || app.installer
        || same(&main, &remove)
        || !removal && !same(target, &main)
        || (!plan.args.is_empty()
            && (removal || app.source.user || !plan.args.eq_ignore_ascii_case("/allusers")))
    {
        return None;
    }
    let label = stem(path)?;
    let exe = stem(&main)?;
    let dir = main.parent()?;
    let other = remove.parent()?;
    let remover = stem(&remove)?.to_ascii_lowercase();
    let aliases = rules::aliases(app);
    let source = app.source.key.to_lowercase();
    let key = source.strip_suffix("_is1").unwrap_or(&source);
    let both = same(dir, other);
    let base = if both || other.starts_with(dir) {
        dir
    } else if dir.starts_with(other) {
        other
    } else {
        return None;
    };
    if aliases.is_empty()
        || !locations::usable(exe)
        || exe.to_ascii_lowercase().starts_with("unins")
        || matches!(
            rules::compact(exe).as_str(),
            "app" | "start" | "run" | "host" | "bootstrap" | "manager" | "update"
        )
        || !shared::specific_folder(&rules::reference_path(base), locations::usable)
        || guard.conflict(app, &rules::reference_path(base))
        || aliases
            .iter()
            .map(String::as_str)
            .chain([exe, label, leaf(base)?])
            .any(|n| guard.shared_name(app, n))
        || guard
            .entries
            .iter()
            .any(|e| e.source != app.source && e.source.key.eq_ignore_ascii_case(&app.source.key))
        || !files::plain_or_missing(&main)
        || !files::plain_or_missing(&remove)
    {
        return None;
    }
    let layout = Layout {
        app,
        main: &main,
        remove: &remove,
        aliases,
        key,
    };
    let standard = verified::standard_remover(&remover);
    if !layout.menu(roots, path, base) {
        return None;
    }
    let located = app.location.as_deref().is_none_or(|p| same(p, base));
    let named = layout.named(label);
    let exact = label.eq_ignore_ascii_case(exe);
    let main_link = || Target::Shortcut(path.to_owned());
    let uninstall_link = || Target::UninstallLink(path.to_owned());

    // A common uninstaller filename alone never identifies a product.
    // Require the precise product label, registered menu and main program.
    if removal {
        if !path
            .parent()
            .and_then(leaf)
            .is_some_and(|n| layout.named(n))
            || !roots
                .shortcuts
                .iter()
                .any(|r| r.menu && path.parent().and_then(Path::parent) == Some(&r.dir))
        {
            return None;
        }
        let spelled = layout.aliases.iter().any(|n| uninstall_label(label, n));
        let short = uninstall_label(label, exe)
            && app
                .name
                .to_lowercase()
                .starts_with(&format!("{} ", exe.to_lowercase()));
        if !spelled && !short {
            return None;
        }
        let info = files::product::read(&main)?;
        if spelled && layout.versioned(base, &info, &remover)
            || short
                && standard
                && both
                && located
                && layout.named(leaf(base)?)
                && layout.company(&info)
                && layout.product(&info)
                && Program::identify(app, guard).is_some()
        {
            return Some(uninstall_link());
        }
        return None;
    }

    // The menu spelling can be the registered product directory including
    // its architecture. Do not authorize similarly named custom categories.
    if named
        && exact
        && both
        && standard
        && located
        && plan.args.is_empty()
        && app.location.is_some()
        && Program::identify(app, guard).is_some()
        && Program::corroborated(app, guard).is_some()
    {
        return Some(main_link());
    }
    // A machine uninstaller may have a single /allusers switch. It can
    // corroborate only a plain main link with matching product resources.
    if named && exact && both && located && uninstall_label(&remover, exe) {
        if plan.args.is_empty() && key.eq_ignore_ascii_case(exe) {
            return Some(main_link());
        }
        let info = files::product::read(&main)?;
        if layout.company(&info) && layout.product(&info) {
            return Some(main_link());
        }
    }
    if !plan.args.is_empty() {
        return None;
    }
    if named && (standard || !both) {
        let info = files::product::read(&main)?;
        if layout.versioned(base, &info, &remover)
            || located && standard && same(base, other) && layout.bin_layout(base, label, &info)
        {
            return Some(main_link());
        }
    }
    // Some installations use spaces in the registration key, product
    // directory and label, and dots in the EXE. No free-form punctuation
    // folding, version suffix stripping or substring matches.
    if standard
        && same(base, dir)
        && app.location.is_some()
        && located
        && other.parent().is_some_and(|p| same(p, base))
        && leaf(other)?.eq_ignore_ascii_case("uninstall")
        && label.contains(' ')
        && key.eq_ignore_ascii_case(label)
        && leaf(base)?.eq_ignore_ascii_case(label)
        && label.replace(' ', ".").eq_ignore_ascii_case(exe)
        && app
            .name
            .to_lowercase()
            .starts_with(&format!("{} ", label.to_lowercase()))
    {
        let info = files::product::read(&main)?;
        if layout.company(&info)
            && info
                .description
                .replace('.', " ")
                .eq_ignore_ascii_case(label)
            && main.file_name()?.eq_ignore_ascii_case(&info.original)
        {
            return Some(main_link());
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::catalog::fixture;

    #[test]
    fn two_version_layouts_require_the_exact_registered_product_and_version() {
        let base = Path::new(r"E:\Apps\Sample Desk\SampleDesk");
        let dir = base.join("3.4.5");
        let main = base.join("DesktopLauncher.exe");
        let remove = dir.join("SampleDeskUninstall.exe");
        let mut app = fixture("Sample Desk", "Example Company", "3.4.5", None, false);
        app.location = Some(dir.clone());
        let mut v = Product {
            company: app.publisher.clone(),
            name: app.name.clone(),
            description: app.name.clone(),
            version: app.version.clone(),
            ..Default::default()
        };
        let layout = Layout {
            app: &app,
            main: &main,
            remove: &remove,
            aliases: rules::aliases(&app),
            key: "SampleDesk",
        };
        assert!(layout.versioned(base, &v, "sampledeskuninstall"));
        assert!(!layout.versioned(base, &v, "uninstaller"));
        assert!(!layout.versioned(base, &v, "otheruninstall"));
        v.version.push('1');
        assert!(!layout.versioned(base, &v, "sampledeskuninstall"));
        v.version = app.version.clone();
        v.description = "Sample Desk Agent".into();
        assert!(!layout.versioned(base, &v, "sampledeskuninstall"));
        v.description = app.name.clone();

        let main = dir.join("Desktop.exe");
        let remove = dir.join("unins000.exe");
        let layout = Layout {
            main: &main,
            remove: &remove,
            ..layout
        };
        assert!(layout.versioned(&dir, &v, "unins000"));
        v.company = "Unrelated".into();
        assert!(!layout.versioned(&dir, &v, "unins000"));
        assert!(!layout.versioned(base, &v, "unins000"));
    }

    #[test]
    fn version_strings_do_not_authorize_custom_bin_layouts_or_renamed_files() {
        let base = Path::new(r"E:\Apps\Sample-Desk");
        let main = base.join(r"bin\64bit\Sample.exe");
        let remove = base.join("uninstall.exe");
        let app = fixture("Sample Desk", "Example Company", "3.4.5", None, false);
        let mut v = Product {
            company: app.publisher.clone(),
            name: app.name.clone(),
            description: app.name.clone(),
            original: "Sample.exe".into(),
            version: app.version.clone(),
        };
        let layout = Layout {
            app: &app,
            main: &main,
            remove: &remove,
            aliases: rules::aliases(&app),
            key: &app.name,
        };
        assert!(layout.bin_layout(base, &app.name, &v));
        assert!(!layout.bin_layout(base, "Custom Profile", &v));
        v.version = "3.4.0".into();
        assert!(!layout.bin_layout(base, &app.name, &v));
        v.version = app.version.clone();
        let plugin = base.join(r"plugins\64bit\Sample.exe");
        let layout = Layout {
            main: &plugin,
            ..layout
        };
        assert!(!layout.bin_layout(base, &app.name, &v));
        let simple = base.join(r"bin\Sample.exe");
        let layout = Layout {
            main: &simple,
            ..layout
        };
        assert!(layout.bin_layout(base, &app.name, &v));
        v.original = "Other.exe".into();
        assert!(!layout.bin_layout(base, &app.name, &v));
    }
}
