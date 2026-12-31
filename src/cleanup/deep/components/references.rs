//! Read raw per-user and machine hives separately. Never change a default,
//! open an associated file or ask COM to instantiate a registered class.
use super::{Binding, CLASSES, INCOMPLETE, REFERENCED, Reader, Review, SHARED, Slot, X64, X86};
use std::{
    cell::OnceCell,
    collections::HashSet,
    io,
    time::{Duration, Instant},
};

fn optional<T>(value: io::Result<T>) -> Review<Option<T>> {
    match value {
        Ok(v) => Ok(Some(v)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(_) => Err(INCOMPLETE),
    }
}

fn child(key: &Reader, name: &str) -> Review<Option<Reader>> {
    optional(key.child(name))
}

fn absent(key: &Reader, name: &str) -> Review<()> {
    if key.raw(name).map_err(|_| INCOMPLETE)?.is_some() {
        return Err(REFERENCED);
    }
    Ok(())
}

// One bounded snapshot per inventory pass, never persisted across actions.
// A failure to build an index blocks every candidate that would depend on it.
#[derive(Default)]
pub(super) struct References {
    classes: OnceCell<Review<HashSet<String>>>,
    associations: OnceCell<Review<HashSet<String>>>,
}

struct Check {
    deadline: Instant,
    left: usize,
    bytes: usize,
    names: HashSet<String>,
}

impl Check {
    fn new() -> Self {
        Self {
            deadline: Instant::now() + Duration::from_secs(15),
            left: 100_000,
            bytes: super::super::MAX_TEXT,
            names: HashSet::new(),
        }
    }

    fn each(
        &mut self,
        key: &Reader,
        values: bool,
        mut visit: impl FnMut(&mut Self, &str) -> Review<()>,
    ) -> Review<()> {
        for i in 0..50000 {
            if self.left == 0 || Instant::now() >= self.deadline {
                return Err(INCOMPLETE);
            }
            self.left -= 1;
            let Some(name) = key.name(i, values).map_err(|_| INCOMPLETE)? else {
                return Ok(());
            };
            visit(self, &name)?;
        }
        Err(INCOMPLETE)
    }

    fn note(&mut self, name: &str) -> Review<()> {
        let name = name.trim().to_lowercase();
        if !name.is_empty() && !self.names.contains(&name) {
            self.bytes = self.bytes.checked_sub(name.len()).ok_or(INCOMPLETE)?;
            self.names.insert(name);
        }
        Ok(())
    }

    fn value(&mut self, key: &Reader, field: &str) -> Review<()> {
        if let Some(text) = key.text(field).map_err(|_| INCOMPLETE)? {
            self.note(&text)?;
        }
        Ok(())
    }

    fn extension(&mut self, key: &Reader) -> Review<()> {
        self.value(key, "")?;
        for branch in ["UserChoice", "UserChoiceLatest"] {
            if let Some(choice) = child(key, branch)? {
                self.value(&choice, "ProgId")?;
                if let Some(inner) = child(&choice, "ProgId")? {
                    self.value(&inner, "ProgId")?;
                    self.value(&inner, "")?;
                }
            }
        }
        for list in ["OpenWithProgids", "OpenWithList"] {
            if let Some(k) = child(key, list)? {
                self.each(&k, true, |p, name| {
                    p.note(name)?;
                    p.value(&k, name)
                })?;
                self.each(&k, false, |p, name| p.note(name))?;
            }
        }
        Ok(())
    }

    fn associations(&mut self, user: bool) -> Review<()> {
        if let Some(classes) = optional(Reader::open(user, X64, CLASSES))? {
            self.each(&classes, false, |p, name| {
                let key = classes.child(name).map_err(|_| INCOMPLETE)?;
                if name.starts_with('.') {
                    p.extension(&key)?;
                } else if let Some(alias) = child(&key, "CurVer")? {
                    p.value(&alias, "")?;
                }
                Ok(())
            })?;
        }
        if user {
            for key in [
                r"Software\Microsoft\Windows\CurrentVersion\Explorer\FileExts",
                r"Software\Microsoft\Windows\Shell\Associations\UrlAssociations",
            ] {
                if let Some(entries) = optional(Reader::open(true, X64, key))? {
                    self.each(&entries, false, |p, name| {
                        let key = entries.child(name).map_err(|_| INCOMPLETE)?;
                        p.extension(&key)
                    })?;
                }
            }
        }
        // RegisteredApplications is shared on WOW64. Read the native key
        // instead of opening its compatibility link in the redirected view.
        let view = X64;
        if let Some(apps) = optional(Reader::open(user, view, r"Software\RegisteredApplications"))?
        {
            self.each(&apps, true, |p, name| {
                let Some(path) = apps.text(name).map_err(|_| INCOMPLETE)? else {
                    return Err(INCOMPLETE);
                };
                if path.is_empty()
                    || !path.to_lowercase().starts_with("software\\")
                    || path.contains(['/', ':', '%'])
                    || path.split('\\').any(|s| matches!(s, "" | "." | ".."))
                {
                    return Err(INCOMPLETE);
                }
                for sub in ["FileAssociations", "UrlAssociations", "MimeAssociations"] {
                    if let Some(k) = optional(Reader::open(user, view, &format!(r"{path}\{sub}")))?
                    {
                        p.each(&k, true, |p, v| p.value(&k, v))?;
                    }
                }
                Ok(())
            })?;
        }
        Ok(())
    }

    fn com(&mut self, user: bool, view: u32) -> Review<()> {
        for path in [
            r"Software\Microsoft\Windows\CurrentVersion\Shell Extensions\Approved",
            r"Software\Microsoft\Windows\CurrentVersion\Shell Extensions\Blocked",
            r"Software\Microsoft\Windows\CurrentVersion\PreviewHandlers",
            r"Software\Microsoft\Windows\CurrentVersion\Explorer\ShellExecuteHooks",
        ] {
            // PreviewHandlers and per-user shell settings share their WOW64 views.
            if view == X86 && (user || path.ends_with(r"\PreviewHandlers")) {
                continue;
            }
            if let Some(key) = optional(Reader::open(user, view, path))? {
                self.each(&key, true, |p, name| p.note(name))?;
            }
        }
        let Some(classes) = optional(Reader::open(user, view, CLASSES))? else {
            return Ok(());
        };
        self.class_references(&classes, view)
    }

    fn class_references(&mut self, classes: &Reader, view: u32) -> Review<()> {
        if view == X64 {
            // ProgID -> CLSID and common shell extension handlers.
            self.each(classes, false, |p, name| {
                let root = classes.child(name).map_err(|_| INCOMPLETE)?;
                for branch in ["CLSID", "PersistentHandler"] {
                    if let Some(k) = child(&root, branch)? {
                        p.value(&k, "")?
                    }
                }
                if let Some(shell) = child(&root, "shell")? {
                    p.each(&shell, false, |p, verb| {
                        let action = shell.child(verb).map_err(|_| INCOMPLETE)?;
                        p.value(&action, "ExplorerCommandHandler")?;
                        if let Some(command) = child(&action, "command")? {
                            p.value(&command, "DelegateExecute")?
                        }
                        Ok(())
                    })?;
                }
                if let Some(ext) = child(&root, "shellex")? {
                    p.each(&ext, false, |p, n| {
                        p.note(n)?;
                        let category = ext.child(n).map_err(|_| INCOMPLETE)?;
                        p.value(&category, "")?;
                        p.each(&category, false, |p, n| {
                            p.note(n)?;
                            p.value(&category.child(n).map_err(|_| INCOMPLETE)?, "")
                        })
                    })?;
                }
                Ok(())
            })?;
        }
        for (branch, refs) in [
            ("CLSID", &["TreatAs", "AutoTreatAs", "AutoConvertTo"][..]),
            ("Interface", &["ProxyStubClsid32", "ProxyStubClsid"][..]),
        ] {
            if let Some(list) = child(classes, branch)? {
                self.each(&list, false, |p, id| {
                    if !id.starts_with('{') {
                        return Ok(());
                    }
                    let root = list.child(id).map_err(|_| INCOMPLETE)?;
                    for field in refs {
                        if let Some(k) = child(&root, field)? {
                            p.value(&k, "")?
                        }
                    }
                    Ok(())
                })?;
            }
        }
        Ok(())
    }
}

fn com_names(view: u32) -> Review<HashSet<String>> {
    let mut check = Check::new();
    for user in [true, false] {
        check.com(user, view)?
    }
    Ok(check.names)
}

fn com_index() -> Review<HashSet<String>> {
    // Separate handles for each view. The worker never touches a UI object,
    // COM apartment, or transaction, and must finish before this scan returns.
    std::thread::scope(|scope| {
        let other = std::thread::Builder::new()
            .spawn_scoped(scope, || com_names(X86))
            .map_err(|_| INCOMPLETE)?;
        let native = com_names(X64);
        let redirected = other.join().map_err(|_| INCOMPLETE)??;
        let mut names = native?;
        names.extend(redirected);
        Ok(names)
    })
}

fn association_index() -> Review<HashSet<String>> {
    let mut check = Check::new();
    for user in [true, false] {
        check.associations(user)?
    }
    Ok(check.names)
}

fn check_names(b: &Binding, names: &HashSet<String>) -> Review<()> {
    let name = b.name.to_lowercase();
    let file = b
        .file
        .file_name()
        .and_then(|s| s.to_str())
        .ok_or(INCOMPLETE)?
        .to_lowercase();
    if names.contains(&name)
        || names.contains(&file)
        || names.contains(&format!(r"applications\{file}"))
        || names.contains(name.trim_matches(['{', '}']))
    {
        return Err(REFERENCED);
    }
    Ok(())
}

impl References {
    // A second registration can become visible through the merged Classes
    // view. Always check the raw hives, including normally shadowed classes.
    pub(super) fn verify(&self, b: &Binding) -> Review<()> {
        let names = match b.slot {
            Slot::Layers => {
                for (user, view) in super::super::inventory::COMMON {
                    if (user, view) != (b.user, b.view)
                        && let Some(k) =
                            optional(Reader::open(user, view, super::settings::LAYERS))?
                    {
                        absent(&k, b.file.to_str().ok_or(INCOMPLETE)?)?;
                    }
                }
                return Ok(());
            }
            // The per-user cache is shared by both views. The exact pair is
            // validated together inside the same transaction as the backup.
            Slot::Display => return Ok(()),
            Slot::Shared => {
                let other = if b.view == X64 { X86 } else { X64 };
                if let Some(k) = optional(Reader::open(false, other, SHARED))? {
                    absent(&k, b.file.to_str().ok_or(INCOMPLETE)?)?;
                }
                return Ok(());
            }
            Slot::Inproc | Slot::Local => {
                for user in [true, false] {
                    for view in [X64, X86] {
                        if (user, view) != (b.user, b.view)
                            && optional(Reader::open(user, view, &b.base()))?.is_some()
                        {
                            return Err(REFERENCED);
                        }
                    }
                }
                self.classes.get_or_init(com_index)
            }
            Slot::Application | Slot::ProgId => {
                if optional(Reader::open(false, X64, &b.base()))?.is_some() {
                    return Err(REFERENCED);
                }
                self.associations.get_or_init(association_index)
            }
        };
        check_names(b, names.as_ref().map_err(|why| *why)?)
    }
}

impl Binding {
    pub(in crate::cleanup) fn unreferenced(&self) -> Review<()> {
        References::default().verify(self)
    }
}

#[cfg(test)]
pub(super) fn extension(binding: &Binding, root: &Reader) -> Review<()> {
    let mut check = Check::new();
    check.extension(root)?;
    check_names(binding, &check.names)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cleanup::{TestKey, deep::components::tests::example, test_settings_key};

    #[test]
    fn other_classes_handlers_and_interface_proxies_veto_a_server() {
        let (base, _guard) = test_settings_key();
        let root = Reader::open(true, X64, &base).unwrap();
        let b = example(Slot::Inproc);
        let check = || {
            let mut probe = Check::new();
            probe.class_references(&root, X64).unwrap();
            check_names(&b, &probe.names)
        };
        assert!(check().is_ok());
        for (sub, field) in [
            (r"ThirdParty.File\CLSID", ""),
            (r"ThirdParty.File\shell\open\command", "DelegateExecute"),
            (r".txt\PersistentHandler", ""),
            (r"Directory\shellex\ContextMenuHandlers\Other", ""),
            (r"Interface\{other}\ProxyStubClsid32", ""),
            (r"CLSID\{other}\TreatAs", ""),
        ] {
            let _v = TestKey::create(
                format!(r"{base}\{sub}"),
                &[(field, b.name.to_ascii_lowercase())],
            );
            assert_eq!(check(), Err(REFERENCED), "{sub}");
        }
        assert!(check().is_ok());
        let mut probe = Check::new();
        probe.left = 0;
        assert_eq!(probe.class_references(&root, X64), Err(INCOMPLETE));
    }
}
