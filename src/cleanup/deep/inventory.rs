//! Bounded enumeration of documented locations. Read each hive/view once
//! per scan batch, never invoke a registered server, handler or startup item.
use super::{
    Candidate, Kind, Probe, Reader, Target,
    components::{Binding, Slot},
    matches::binary,
    rules,
    verified::Program,
};
use crate::cleanup::keys::{RUN, RunValue};
use windows_sys::Win32::{
    Foundation::ERROR_MORE_DATA,
    System::Registry::{KEY_WOW64_32KEY as X86, KEY_WOW64_64KEY as X64},
};

pub(super) const SHARED: &str = r"Software\Microsoft\Windows\CurrentVersion\SharedDLLs";
pub(super) const CLASSES: &str = r"Software\Classes";
pub(super) const COMMON: [(bool, u32); 3] = [(true, X64), (false, X64), (false, X86)];
const RUN_ONCE: &str = r"Software\Microsoft\Windows\CurrentVersion\RunOnce";
const POLICY_RUN: &str = r"Software\Microsoft\Windows\CurrentVersion\Policies\Explorer\Run";

// The machine Policies key is shared by WOW64. Opening the same path again
// in the 32-bit view can hit a registry link. Never traverse that link.
// https://learn.microsoft.com/windows/win32/winprog64/shared-registry-keys
fn startup_locations(view: u32) -> &'static [&'static str] {
    if view == X86 {
        &[RUN_ONCE]
    } else {
        &[RUN_ONCE, POLICY_RUN]
    }
}

pub(super) fn address(user: bool, view: u32, key: &str) -> String {
    format!(
        r"{}\{}  [{} 位]",
        if user { "HKCU" } else { "HKLM" },
        key,
        if view == X86 { 32 } else { 64 }
    )
}

impl Probe<'_, '_> {
    pub(super) fn each(
        &mut self,
        key: &Reader,
        values: bool,
        mut visit: impl FnMut(&mut Self, &str),
    ) -> bool {
        for i in 0..50_000 {
            if !self.budget() {
                return false;
            }
            let name = match key.name(i, values) {
                Ok(None) => return true,
                Ok(Some(name)) => name,
                Err(e) if e.raw_os_error() == Some(ERROR_MORE_DATA as i32) => {
                    self.report.unreadable += 1;
                    continue;
                }
                Err(_) => {
                    self.report.unreadable += 1;
                    return false;
                }
            };
            if !name.is_empty()
                && !crate::cleanup::is_isolated(&name)
                && (values || rules::clean_text(&name))
            {
                visit(self, &name);
            }
        }
        self.report.truncated = true;
        false
    }

    fn registered(
        &mut self,
        key: &Reader,
        name: &str,
        kind: Kind,
        location: impl FnOnce() -> String,
    ) {
        if let Some(Some(text)) = self.read(key.text(name))
            && let Some(path) = binary(&text, kind)
        {
            self.reference(kind, location(), &path);
        }
    }

    pub(super) fn system_references(&mut self) -> bool {
        // CurrentControlSet is a registry link. Resolve the active number
        // explicitly rather than weakening the no-link rule.
        let current = self
            .read(Reader::open(false, X64, r"SYSTEM\Select"))
            .and_then(|key| self.read(key.number("Current")))
            .flatten();
        let mut complete = false;
        if let Some(n @ 1..=999) = current
            && let Some(root) = self.read(Reader::open(
                false,
                X64,
                &format!(r"SYSTEM\ControlSet{n:03}\Services"),
            ))
        {
            complete = self.services(&root);
        }
        for view in [X64, X86] {
            match Reader::open(false, view, SHARED) {
                Ok(key) => complete &= self.shared_values(&key, view),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(_) => {
                    self.report.unreadable += 1;
                    complete = false;
                }
            }
        }
        if !complete {
            self.report.truncated = true;
        }
        complete
    }

    pub(super) fn shared_values(&mut self, key: &Reader, view: u32) -> bool {
        self.each(key, true, |p, name| {
            if let Some(path) = binary(name, Kind::SharedDll) {
                let veto = match p.read(key.number(name)).flatten() {
                    Some(0) if path.to_str() == Some(name) => None,
                    Some(0) => Some("计数为 0，但登记路径不明确，已保护。".to_owned()),
                    Some(1) => Some("引用计数为 1，无法核实最后一个引用的归属。".to_owned()),
                    Some(n) => Some(format!("引用计数为 {n}，保留共享登记。")),
                    None => Some("无法读取有效的引用计数，已保护。".to_owned()),
                };
                p.note_binding(Binding::new(Slot::Shared, false, view, "", path), veto);
            }
        })
    }

    pub(super) fn services(&mut self, root: &Reader) -> bool {
        self.each(root, false, |p, name| {
            let Some(key) = p.read(root.child(name)) else {
                p.service_inventory_incomplete = true;
                return;
            };
            // All service images must be readable to rule out a shared binary.
            // A private Parameters key on a different service only limits its
            // DLL evidence. A candidate with Parameters is always rejected.
            let unreadable = p.report.unreadable;
            let driver = p
                .read(key.number("Type"))
                .flatten()
                .is_some_and(|n| n & 0xb != 0);
            let kind = if driver { Kind::Driver } else { Kind::Service };
            let location = || format!(r"HKLM\SYSTEM\CurrentControlSet\Services\{name}");
            if let Some(Some(text)) = p.read(key.text("ImagePath"))
                && let Some(path) = binary(&text, kind)
            {
                p.reference(kind, format!("{}　·　ImagePath", location()), &path);
                if p.full {
                    p.note_service(kind, name, path);
                }
            }
            p.service_inventory_incomplete |= p.report.unreadable != unreadable;
            if !driver {
                let dll = key
                    .query_child("Parameters")
                    .and_then(|k| k.text("ServiceDll"));
                p.service_dll(name, dll, location);
            }
        })
    }

    fn service_dll(
        &mut self,
        name: &str,
        result: std::io::Result<Option<String>>,
        location: impl FnOnce() -> String,
    ) {
        // Do not persist arbitrary registry text in warnings or receipts.
        if result
            .as_ref()
            .is_err_and(|e| e.kind() == std::io::ErrorKind::PermissionDenied)
            && self.report.denied_parameters.len() < 3
            && (1..=32).contains(&name.len())
            && name
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
        {
            self.report.denied_parameters.push(name.to_owned());
        }
        if let Some(Some(raw)) = self.read(result)
            && let Some(path) = binary(&raw, Kind::Service)
        {
            self.reference(
                Kind::Service,
                format!(r"{}\Parameters　·　ServiceDll", location()),
                &path,
            );
        }
    }

    pub(super) fn startup(&mut self, root: &Reader, key: &str) {
        self.each(root, true, |p, name| {
            if rules::clean_text(name) {
                p.registered(root, name, Kind::Startup, || format!("{key}　·　{name}"));
            }
        });
    }

    pub(super) fn run_values(
        &mut self,
        root: &Reader,
        user: bool,
        view: u32,
        items: &mut Vec<Candidate>,
        allow: bool,
    ) {
        self.each(root, true, |p, name| {
            if !rules::clean_text(name) {
                return;
            }
            let value = RunValue {
                user,
                view,
                name: name.into(),
            };
            if allow
                && value.valid()
                && let Ok((stamp, file)) = root.run_value(name).and_then(|raw| value.decode(&raw))
                && p.launch_allowed(&file)
                && let Some((i, _)) = p.index.find(&rules::reference_path(&file), Kind::Startup)
                && let app = p.apps[i]
                && (user || !app.source.user)
                && !p.guard.shared_name(app, name)
                && Program::identify(app, p.guard).is_some_and(|prog| prog.owns_launch(name, &file))
            {
                p.offer(app, Target::Run(value), stamp, items);
            } else if p.full
                && let Some(Some(text)) = p.read(root.text(name))
                && let Some(path) = binary(&text, Kind::Startup)
            {
                let why = if !allow {
                    "软件登记读取不完整，不能排除其他软件共用。"
                } else if !value.valid() {
                    "启动值的名称或注册表范围不符合隔离条件。"
                } else if p.launch_allowed(&path)
                    && let Some((i,_)) = p.index.find(&rules::reference_path(&path), Kind::Startup)
                    && super::spotify::signed(p.apps[i], &value, &text, p.guard)
                {
                    "主程序和卸载器的离线签名验证通过，签名证书及发行人与登记相符。此启动项带有两个参数，恢复后会自动运行，无法保证届时仍指向原程序，继续保护。"
                } else if crate::command::split_command(text.trim())
                    .is_some_and(|(_, args)| !super::verified::simple_arguments(args))
                {
                    "启动命令包含组合参数或未经核实的开关，不能排除其他用途。"
                } else if super::verified::run_program(&text).is_none() {
                    "启动命令的路径、引号或程序类型不符合直接启动条件。"
                } else {
                    "启动值的格式、账户范围、名称或程序归属未全部通过核对。"
                };
                p.reference_reason(
                    Kind::Startup,
                    Target::Run(value).address(),
                    &path,
                    Some(why),
                );
            }
        });
    }

    pub(super) fn run_keys(&mut self, items: &mut Vec<Candidate>, allow: bool) {
        for (user, view) in COMMON {
            if let Some(key) = self.read(Reader::open(user, view, RUN)) {
                self.run_values(&key, user, view, items, allow);
            }
        }
    }

    pub(super) fn common_registry(&mut self) {
        for (user, view) in COMMON {
            for &location in startup_locations(view) {
                if let Some(root) = self.read(Reader::open(user, view, location)) {
                    self.startup(&root, &address(user, view, location));
                }
            }
            // Unlike RunOnce, App Paths is one shared key per hive on Windows 7+.
            // Do not traverse a redirection link or offer a second rename.
            if view == X86 {
                continue;
            }
            let apps = rules::APP_PATHS;
            if let Some(root) = self.read(Reader::open(user, view, apps)) {
                self.each(&root, false, |p, name| {
                    if let Some(key) = p.read(root.child(name))
                        && let Some(Some(text)) = p.read(key.text(""))
                        && let Some(file) = binary(&text, Kind::AppPath)
                        && let Some((i, _)) =
                            p.index.find(&rules::reference_path(&file), Kind::AppPath)
                    {
                        let app = p.apps[i];
                        let why = if user != app.source.user {
                            "卸载登记与应用路径分属当前账户和全机，不能跨范围认领。"
                        } else if !super::verified::unshadowed(user, name) {
                            "另一范围有同名的应用路径，或无法核对该范围，保留两边的登记。"
                        } else if !file
                            .file_name()
                            .is_some_and(|f| f.eq_ignore_ascii_case(name))
                        {
                            "键名与目标程序文件名不同，可能是其他用途的命令别名。"
                        } else if !crate::command::icon_location(&app.icon).is_some_and(
                            |(icon, _)| {
                                rules::reference_path(&icon) == rules::reference_path(&file)
                            },
                        ) {
                            "默认值没有指向登记的主程序，不能凭目录位置确认归属。"
                        } else {
                            super::verified::path_reason(app, p.guard, &key, &file)
                        };
                        p.reference_reason(
                            Kind::AppPath,
                            address(user, view, &format!(r"{apps}\{name}")),
                            &file,
                            Some(why),
                        );
                    }
                });
            }
        }
    }

    // A short recheck only needs a veto for each distinct path. Still read
    // every registration and every view, but parse identical data just once
    // in this pass. Full scans keep all sources for grouping and ownership.
    fn class_path(&mut self, raw: String, kind: Kind) -> Option<std::path::PathBuf> {
        if !self.full
            && raw.len() <= 512
            && self.checked_classes.len() < 8192
            && !self.checked_classes.insert((kind, raw.clone()))
        {
            return None;
        }
        binary(&raw, kind)
    }

    pub(super) fn associations(&mut self, root: &Reader, user: bool, view: u32, branch: &str) {
        self.each(root, false, |p, name| {
            // Do not enumerate an arbitrary subtree. Only query the default
            // open verb, even for an application-defined URL protocol.
            if let Some(command) = p.read(
                root.child(name)
                    .and_then(|k| k.child("shell"))
                    .and_then(|k| k.child("open"))
                    .and_then(|k| k.child("command")),
            ) && let Some(Some(raw)) = p.read(command.text(""))
                && let Some(file) = p.class_path(raw, Kind::Association)
            {
                // An extension can itself contain an open command. It can
                // veto another registration, but is never a writable target.
                if name.starts_with('.') {
                    p.reference(
                        Kind::Association,
                        address(user, view, &format!(r"{branch}\{name}\shell\open\command")),
                        &file,
                    );
                    return;
                }
                let slot = if branch == CLASSES {
                    Slot::ProgId
                } else {
                    Slot::Application
                };
                p.note_binding(Binding::new(slot, user, view, name, file), None);
            }
        });
    }

    pub(super) fn com(&mut self, root: &Reader, user: bool, view: u32) {
        self.each(root, false, |p, id| {
            if !id.starts_with('{') || !id.ends_with('}') {
                return;
            }
            let Some(clsid) = p.read(root.child(id)) else {
                return;
            };
            for branch in ["InprocServer32", "LocalServer32", "InprocHandler32"] {
                let Some(server) = p.read(clsid.child(branch)) else {
                    continue;
                };
                if branch == "LocalServer32" {
                    p.registered(&server, "ServerExecutable", Kind::Com, || {
                        format!(
                            "{}　·　ServerExecutable",
                            address(user, view, &format!(r"{CLASSES}\CLSID\{id}\{branch}"))
                        )
                    });
                }
                if let Some(Some(raw)) = p.read(server.text(""))
                    && let Some(file) = p.class_path(raw, Kind::Com)
                {
                    let slot = match branch {
                        "InprocServer32" => Slot::Inproc,
                        "LocalServer32" => Slot::Local,
                        _ => {
                            p.reference(
                                Kind::Com,
                                address(user, view, &format!(r"{CLASSES}\CLSID\{id}\{branch}")),
                                &file,
                            );
                            continue;
                        }
                    };
                    p.note_binding(Binding::new(slot, user, view, id, file), None);
                }
            }
        });
    }

    pub(super) fn classes(&mut self) {
        let unreadable = self.report.unreadable;
        for (user, view) in [(true, X64), (false, X64), (true, X86), (false, X86)] {
            if !self.budget() {
                break;
            }
            let Some(root) = self.read(Reader::open(user, view, CLASSES)) else {
                continue;
            };
            if view == X64 {
                // These class subkeys are shared across both registry views.
                self.associations(&root, user, view, CLASSES);
                if let Some(apps) = self.read(root.child("Applications")) {
                    self.associations(&apps, user, view, r"Software\Classes\Applications");
                }
            }
            if let Some(clsid) = self.read(root.child("CLSID")) {
                self.com(&clsid, user, view);
            }
        }
        self.classes_incomplete = self.report.truncated || self.report.unreadable != unreadable;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{catalog::fixture, cleanup::rules::Guard};
    use std::io;

    #[test]
    fn run_once_keeps_both_machine_views_but_shared_policy_is_read_once() {
        let views = |key| {
            COMMON
                .into_iter()
                .filter(|&(_, view)| startup_locations(view).contains(&key))
                .collect::<Vec<_>>()
        };
        assert_eq!(views(RUN_ONCE), COMMON);
        assert_eq!(views(POLICY_RUN), [(true, X64), (false, X64)]);
    }

    #[test]
    fn missing_parameters_are_not_denials_and_access_failures_never_authorize_a_service() {
        let entry = fixture("Example", "", "", None, true);
        let apps = [&entry];
        let guard = Guard::new(apps.into_iter());
        let mut p = Probe::new(&apps, &guard, true);
        p.service_dll("Missing", Err(io::ErrorKind::NotFound.into()), String::new);
        p.service_dll("NoDll", Ok(None), String::new);
        assert_eq!(p.report.unreadable, 0);
        assert!(p.report.preview_warning(false).is_empty());
        for name in ["SampleA", "SampleB", "non-public\nname"] {
            p.service_dll(
                name,
                Err(io::ErrorKind::PermissionDenied.into()),
                String::new,
            );
        }
        assert_eq!(p.report.unreadable, 3);
        let warning = p.report.warning();
        assert!(p.report.preview_warning(false).contains("管理员窗口"));
        assert_eq!(p.report.preview_warning(true), warning);
        assert!(warning.contains("SampleA、SampleB") && !warning.contains("non-public"));
        assert!(p.report.findings.is_empty() && !p.report.truncated);
    }
}
