//! Additional, exact spelling variants and read-only local shortcut hints.
use super::{
    Candidate, Entry, Kind, Probe, Reader, Roots, Target, inventory::address, rules,
    verified::Program,
};
use crate::{
    cleanup::{KeyPath, Stamp, files, keys, lookup},
    command,
};
use std::{
    collections::HashSet,
    fs,
    os::windows::fs::MetadataExt,
    path::{Path, PathBuf},
};
use windows_sys::Win32::{
    Storage::FileSystem::*,
    System::Registry::{KEY_WOW64_32KEY as X86, KEY_WOW64_64KEY as X64},
    UI::Shell::*,
};

pub(super) fn usable(s: &str) -> bool {
    rules::segment(s)
        && !matches!(
            rules::compact(s).as_str(),
            "application"
                | "client"
                | "launcher"
                | "setup"
                | "updater"
                | "uninst"
                | "uninstaller"
                | "service"
                | "helper"
                | "browser"
                | "main"
                | "electron"
                | "profiles"
                | "plugins"
                | "logs"
                | "runtime"
                | "settings"
        )
}

// A spelling is a search hint only. It is never sufficient proof of ownership.
pub(super) fn hints(app: &Entry) -> Vec<(String, &'static str)> {
    let mut names = Vec::new();
    let mut add = |s: &str, reason| {
        if usable(s)
            && !names
                .iter()
                .any(|(name, _): &(String, _)| name.eq_ignore_ascii_case(s))
        {
            names.push((s.to_owned(), reason));
        }
    };
    for name in rules::aliases(app) {
        add(&name, "与软件名相同");
        add(
            &name.replace([' ', '-'], ""),
            "与去除空格和连字符的软件名相同",
        );
    }
    if let Some((icon, _)) = command::icon_location(&app.icon)
        && icon
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("exe"))
        && let Some(stem) = icon.file_stem().and_then(|s| s.to_str())
        && !stem.to_ascii_lowercase().starts_with("unins")
    {
        add(stem, "与登记的图标程序文件名相同");
    }
    if let Some(dir) = &app.location
        && let Some(leaf) = dir.file_name().and_then(|s| s.to_str())
        && rules::binaries(app)
            .any(|bin| rules::below(&rules::reference_path(dir), &rules::reference_path(&bin)))
    {
        add(leaf, "与登记的程序目录名相同");
    }
    let mut publishers = Vec::new();
    if usable(&app.publisher) {
        publishers.push(app.publisher.as_str());
    }
    if let Some((prefix, suffix)) = app.publisher.rsplit_once(' ')
        && matches!(
            suffix.trim_end_matches('.').to_ascii_lowercase().as_str(),
            "inc" | "llc" | "ltd" | "gmbh" | "corp" | "corporation" | "limited"
        )
        && let base = prefix.trim_end_matches([',', ' '])
        && usable(base)
    {
        publishers.push(base);
    }
    let mut result = Vec::new();
    for (name, reason) in names {
        if rules::compact(&name) != rules::compact(&app.publisher) {
            result.push((name.clone(), reason));
        }
        for publisher in &publishers {
            if rules::compact(publisher) != rules::compact(&name) {
                result.push((format!(r"{publisher}\{name}"), reason));
            }
        }
    }
    result
}

struct Links<'a> {
    roots: &'a Roots,
    visited: HashSet<String>,
    items: &'a mut Vec<Candidate>,
    allow: bool,
}

impl Probe<'_, '_> {
    // Do not move a parent over a sibling product, a recovery backup, a
    // directory link, or a shortcut to someone else's installation.
    pub(super) fn folder_risk(
        &self,
        app: &Entry,
        dir: &Path,
        roots: &Roots,
    ) -> std::io::Result<Option<&'static str>> {
        let id = rules::reference_path(dir);
        let menu = roots
            .shortcuts
            .iter()
            .any(|root| root.menu && rules::below(&rules::reference_path(&root.dir), &id));
        let mut pending = vec![(dir.to_owned(), 0)];
        let program = std::cell::OnceCell::new();
        let mut remaining = 4096;
        while let Some((dir, depth)) = pending.pop() {
            let _pins = files::parents(&dir)?;
            let _handle = files::dir(&dir, false, true)?;
            for item in fs::read_dir(&dir)? {
                if remaining == 0 || std::time::Instant::now() >= self.deadline {
                    return Ok(Some("目录内项目过多或检查超时，无法确认独占。"));
                }
                remaining -= 1;
                let entry = item?;
                let meta = entry.metadata()?;
                let name = entry.file_name();
                let Some(name) = name.to_str() else {
                    return Ok(Some("目录内含无法识别的名称。"));
                };
                if crate::cleanup::is_isolated(name) {
                    return Ok(Some("含有之前的隔离项，已保护整个目录。"));
                }
                if meta.file_attributes()
                    & (FILE_ATTRIBUTE_REPARSE_POINT
                        | FILE_ATTRIBUTE_OFFLINE
                        | FILE_ATTRIBUTE_RECALL_ON_OPEN
                        | FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS)
                    != 0
                {
                    return Ok(Some("含有链接、重解析点或离线文件，已保护整个目录。"));
                }
                if meta.is_dir() && rules::segment(name) && self.guard.shared_name(app, name) {
                    return Ok(Some("子目录与其他软件或发布者同名，已保护整个目录。"));
                }
                if meta.is_dir() {
                    if depth >= 12 || !rules::clean_text(name) || name.ends_with('.') {
                        return Ok(Some("有子目录超出核查范围，无法确认独占。"));
                    }
                    pending.push((entry.path(), depth + 1));
                }
                let link = meta.is_file()
                    && entry
                        .path()
                        .extension()
                        .is_some_and(|e| e.eq_ignore_ascii_case("lnk"));
                if menu && (!link || !roots.valid_shortcut(&entry.path(), app.source.user)) {
                    return Ok(Some("菜单目录含有子目录或其他内容，只能逐个核实快捷方式。"));
                }
                if link {
                    let Ok((_, target)) = files::shortcut(&entry.path()) else {
                        return Ok(Some("快捷方式带有参数或目标未能核实，已保护整个目录。"));
                    };
                    if !program
                        .get_or_init(|| super::verified::Program::identify(app, self.guard))
                        .as_ref()
                        .is_some_and(|p| {
                            p.owns_link(&entry.path(), &target)
                                && (!menu || menu_owner(roots, &entry.path(), app, p))
                        })
                    {
                        return Ok(Some("包含无法确认归属的快捷方式，已保护整个目录。"));
                    }
                }
            }
        }
        Ok(None)
    }

    pub(super) fn extra_locations(&mut self, roots: &Roots, items: &[Candidate]) {
        let mut cache = files::Probe::default();
        for &app in self.apps {
            for (name, basis) in hints(app) {
                let leaf = name.rsplit('\\').next().unwrap_or_default();
                let shared = self.guard.shared_name(app, leaf);
                let conflict = "名称或路径也被其他软件使用，无法确认独占。";
                for (root, user) in &roots.folders {
                    if !user && app.source.user {
                        continue;
                    }
                    let path = root.join(&name);
                    let id = rules::lower(&path);
                    if self.seen.contains(&id) {
                        continue;
                    }
                    if !self.budget() {
                        return;
                    }
                    if self.read(cache.inspect(&path)).is_some() {
                        let overlap = self.guard.conflict(app, &id);
                        if !shared
                            && !overlap
                            && (roots.valid_menu_folder(&path)
                                && roots.shortcuts.iter().any(|r| {
                                    r.user && r.menu && path.parent() == Some(r.dir.as_path())
                                })
                                || !app.source.user
                                    && !user
                                    && roots.valid_public_menu(&path)
                                    && rules::public_menu_key(&path)
                                        == Some(app.source.key.as_str()))
                            && !self.guard.claimed(&id)
                        {
                            self.report
                                .links
                                .menu_paths
                                .insert(id.clone(), (app.source.clone(), path.clone()));
                        }
                        let why = if shared || overlap {
                            conflict.to_owned()
                        } else {
                            self.directory_reason(roots, app, &path, items)
                        };
                        self.push(
                            app,
                            Kind::Folder,
                            path.display().to_string(),
                            format!("{basis}。{why}"),
                            shared || overlap,
                        );
                    }
                }
                let key = format!(r"Software\{name}");
                for (user, view) in [(true, X64), (false, X64), (false, X86)] {
                    if !user && app.source.user {
                        continue;
                    }
                    let label = address(user, view, &key);
                    if self.seen.contains(&label.to_lowercase()) {
                        continue;
                    }
                    if !self.budget() {
                        return;
                    }
                    if let Some(reader) = self.read(Reader::open(user, view, &key)) {
                        let k = KeyPath {
                            user,
                            view,
                            path: key.clone(),
                            registration: false,
                        };
                        let mut protected = shared;
                        let why = if shared {
                            conflict
                        } else if let Some(reason) =
                            super::settings::detail(app, &k, &reader, items)
                        {
                            reason
                        } else if let Some(reason) = self
                            .read(self.key_tree_risk(app, &reader, 0, &mut 1024))
                            .unwrap_or(Some("无法核实下级键的归属，已保护整个注册表键。"))
                        {
                            protected = true;
                            reason
                        } else {
                            match self.read(reader.name(0, false)) {
                                Some(Some(_)) => self
                                    .read(super::settings::child_reason(&reader))
                                    .unwrap_or("无法完整核实下级键，保留原设置。"),
                                Some(None) => match keys::inspect_leaf(&k) {
                                    Err(_) => {
                                        "含非文本数据、字段超限或无法完整读取，不能逐值核实。"
                                    }
                                    Ok((_, values))
                                        if ![
                                            "",
                                            "exepath",
                                            "installdir",
                                            "instdir",
                                            "install_dir",
                                            "lastinstalllocation",
                                            "path64",
                                            "installlocation",
                                            "installpath",
                                            "path",
                                        ]
                                        .iter()
                                        .any(|k| values.contains_key(*k)) =>
                                    {
                                        "缺少可核实的程序路径或安装路径，同名不足以确认归属。"
                                    }
                                    Ok(_) => "程序路径、键名或字段内容未全部通过独占核验。",
                                },
                                None => "无法核实是否包含其他子项，已保留。",
                            }
                        };
                        self.push(
                            app,
                            Kind::Preferences,
                            label,
                            format!("{basis}。{why}"),
                            protected,
                        );
                    }
                }
            }
        }
    }

    // Use the same traversal for review and the pre-write check. The two
    // startup locations are inventoried first and cannot become ordinary links.
    pub(super) fn shortcuts(&mut self, roots: &Roots, items: &mut Vec<Candidate>, allow: bool) {
        let mut links = Links {
            roots,
            items,
            allow,
            visited: HashSet::new(),
        };
        if self.full {
            for id in [FOLDERID_Startup, FOLDERID_CommonStartup] {
                if let Some(path) = rules::known(&id)
                    && path.components().count() >= 3
                {
                    self.links_in(path, 0, Kind::Startup, &mut links);
                }
            }
        }
        for root in &roots.shortcuts {
            let depth = if root.menu { rules::MENU_DEPTH } else { 0 };
            self.links_in(root.dir.clone(), depth, Kind::Shortcut, &mut links);
        }
        // Missing startup information removes the writable roots. Keep the
        // read-only inventory available even then.
        if self.full && roots.shortcuts.is_empty() {
            for (id, depth) in [
                (FOLDERID_Programs, rules::MENU_DEPTH),
                (FOLDERID_CommonPrograms, rules::MENU_DEPTH),
                (FOLDERID_Desktop, 0),
                (FOLDERID_PublicDesktop, 0),
            ] {
                if let Some(path) = rules::known(&id)
                    && path.components().count() >= 3
                {
                    self.links_in(path, depth, Kind::Shortcut, &mut links);
                }
            }
        }
    }

    fn links_in(&mut self, dir: PathBuf, depth: usize, kind: Kind, links: &mut Links) {
        if !links.visited.insert(rules::reference_path(&dir)) || !self.budget() {
            return;
        }
        let Some(entries) = self.read(open_dir(&dir)) else {
            return;
        };
        for item in entries {
            if !self.budget() {
                return;
            }
            let Some(entry) = self.read(item) else {
                continue;
            };
            let Some(meta) = self.read(entry.metadata()) else {
                continue;
            };
            if meta.file_attributes()
                & (FILE_ATTRIBUTE_REPARSE_POINT
                    | FILE_ATTRIBUTE_OFFLINE
                    | FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS
                    | FILE_ATTRIBUTE_RECALL_ON_OPEN)
                != 0
                || entry
                    .file_name()
                    .to_str()
                    .is_none_or(|n| !rules::clean_text(n) || crate::cleanup::is_isolated(n))
            {
                continue;
            }
            if meta.is_dir() && depth > 0 {
                self.links_in(entry.path(), depth - 1, kind, links);
            } else if meta.is_file()
                && entry
                    .path()
                    .extension()
                    .is_some_and(|e| e.eq_ignore_ascii_case("lnk"))
                && let Some(target) = lookup::shortcut::target(&entry.path())
            {
                let path = entry.path();
                let id = rules::lower(&path);
                if self.seen.contains(&id) {
                    continue;
                }
                if !links.allow || kind != Kind::Shortcut {
                    let why =
                        (!links.allow).then_some("软件登记读取不完整，无法排除其他软件共用。");
                    self.reference_reason(kind, path.display().to_string(), &target, why);
                    continue;
                }
                let Some((i, _)) = self.index.find(&rules::reference_path(&target), kind) else {
                    continue;
                };
                let app = self.apps[i];
                match self.verify_shortcut(links.roots, links.items, app, &path, &target) {
                    Ok((item, stamp)) => self.offer(app, item, stamp, links.items),
                    Err(why) => {
                        let why = if self.full && kind == Kind::Shortcut {
                            self.observe_link(app, links.roots, links.items, &path, &target)
                                .unwrap_or(why)
                        } else {
                            why
                        };
                        self.reference_reason(kind, path.display().to_string(), &target, Some(why))
                    }
                }
            }
        }
    }

    fn verify_shortcut(
        &self,
        roots: &Roots,
        items: &[Candidate],
        app: &Entry,
        path: &Path,
        target: &Path,
    ) -> Result<(Target, Stamp), &'static str> {
        let id = rules::lower(path);
        if super::retired::inno::tool(path).is_some() {
            if path
                .file_stem()
                .and_then(|s| s.to_str())
                .is_some_and(|s| self.guard.shared_name(app, s))
            {
                return Err("入口名称也被其他软件登记使用，不能确认独占，继续保留。");
            }
            return Err(
                "此公共菜单入口需同时核实安装器日志、登记、目标文件和原始链接，证据不足时保留。",
            );
        }
        if !roots.valid_shortcut(path, app.source.user) {
            return Err("快捷方式的位置、账户范围或文件名不符合隔离条件。");
        }
        if self.guard.conflict(app, &id)
            || items.iter().any(
                |c| matches!(&c.target, Target::Folder(p) if rules::below(&rules::lower(p), &id)),
            )
        {
            return Err("快捷方式与其他登记或可选目录重叠，不能单独隔离。");
        }
        let (stamp, direct) = files::shortcut(path).map_err(|_| {
            if app.source.key == "VLC media player"
                && path
                    .ends_with(r"VideoLAN\VLC media player - reset preferences and cache files.lnk")
                && target.ends_with(r"VLC\vlc.exe")
            {
                "此入口标注为重置偏好设置和缓存，不能套用同组皮肤入口的固定参数规则，继续保留。"
            } else {
                "含启动参数、间接目标或文件状态异常，无法核实为单一入口。"
            }
        })?;
        if rules::reference_path(&direct) != rules::reference_path(target) {
            return Err("两次读取的快捷方式目标不一致，请重新扫描。");
        }
        if !direct
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("exe"))
        {
            return Err("目标不是可核实的主程序或卸载器，保留文档、网址和其他文件入口。");
        }
        if let Some(why) = super::retired::instance_limit(roots, app, path, target) {
            return Err(why);
        }
        let main = command::icon_location(&app.icon)
            .is_some_and(|(icon, _)| rules::reference_path(&icon) == rules::reference_path(target));
        let menu_reason = "无法将所在菜单目录与产品或发布者对应，保留自定义分类中的入口。";
        let primary = Program::identify(app, self.guard);
        let recognized = main && primary.as_ref().is_some_and(|p| p.owns_link(path, &direct));
        if recognized
            && primary
                .as_ref()
                .is_some_and(|p| menu_owner(roots, path, app, p))
        {
            return Ok((Target::Shortcut(path.to_owned()), stamp));
        }
        if let Some(program) = Program::link_layout(app, self.guard)
            && program.owns_link(path, &direct)
            && menu_owner(roots, path, app, &program)
        {
            return Ok((Target::Shortcut(path.to_owned()), stamp));
        }
        if !main
            && !command::plan(app)
                .is_ok_and(|p| rules::reference_path(&p.file) == rules::reference_path(target))
        {
            return Err(super::retired::bcut_limit(roots, app, path, target)
                .unwrap_or("目标与登记的主程序和卸载器均不一致，仅凭所在目录不能确认归属。"));
        }
        if !self.report.truncated
            && !self.service_inventory_incomplete
            && self.launch_allowed(&direct)
        {
            if main && super::verified::installer_link(app, self.guard, roots, path, &direct) {
                return Ok((Target::Shortcut(path.to_owned()), stamp));
            }
            if let Some(item) = super::links::supplemental(app, self.guard, roots, path, &direct) {
                return Ok((item, stamp));
            }
        }
        if main
            && !direct
                .file_stem()
                .and_then(|n| n.to_str())
                .is_some_and(usable)
        {
            return Err("程序文件名过于通用或属于保留名称，仅凭图标和路径不能确认独占。");
        }
        if direct
            .parent()
            .is_some_and(|p| self.guard.conflict(app, &rules::reference_path(p)))
            || rules::aliases(app)
                .iter()
                .any(|n| self.guard.shared_name(app, n))
        {
            return Err("其他软件也使用此名称或程序目录，无法单独确认快捷方式归属。");
        }
        let program = Program::corroborated(app, self.guard).ok_or(if recognized {
            menu_reason
        } else if main && primary.is_some() {
            "目标程序匹配，但快捷方式名称与已核实的产品名称不符。"
        } else {
            "主程序、卸载器、文件信息或产品目录不能相互印证，无法排除共用。"
        })?;
        let item = if main && program.owns_link(path, &direct) {
            Target::Shortcut(path.to_owned())
        } else if !main && program.owns_removal_link(app, path, &direct) {
            Target::UninstallLink(path.to_owned())
        } else {
            return Err("入口名称与登记的产品不匹配，或卸载命令含有参数。");
        };
        if !menu_owner(roots, path, app, &program) {
            return Err(menu_reason);
        }
        Ok((item, stamp))
    }
}

// Keep arbitrary subfolders outside the allowlist, even if a user placed a
// product-named link inside. Accept a publisher, product and version chain.
pub(super) fn menu_owner(roots: &Roots, path: &Path, app: &Entry, program: &Program) -> bool {
    let Some(parent) = path.parent() else {
        return false;
    };
    roots.shortcuts.iter().any(|root| {
        if !root.user && app.source.user {
            return false;
        }
        let Ok(relative) = parent.strip_prefix(&root.dir) else {
            return false;
        };
        if relative.as_os_str().is_empty() {
            return true;
        }
        if !root.menu {
            return false;
        }
        let mut dir = relative;
        if !app.version.is_empty()
            && dir
                .file_name()
                .is_some_and(|v| v.eq_ignore_ascii_case(&app.version))
            && let Some(p) = dir.parent()
        {
            dir = p;
        }
        if dir.as_os_str().eq_ignore_ascii_case(&app.publisher) && usable(&app.publisher) {
            return true;
        }
        hints(app).iter().any(|(name, _)| {
            dir.as_os_str().eq_ignore_ascii_case(name)
                && program.named(name.rsplit('\\').next().unwrap_or_default())
        })
    })
}

// A batch may spend time on other candidates after discovery. Rebuild
// ownership at the write boundary too, before creating the undo record.
pub(in crate::cleanup) fn shortcut_current(c: &Candidate, roots: &Roots) -> bool {
    let (Target::Shortcut(path) | Target::UninstallLink(path)) = &c.target else {
        return false;
    };
    let current = crate::registry::enumerate();
    if current.skipped != 0 {
        return false;
    }
    let apps = [&c.entry];
    let guard = super::Guard::new(current.items.iter().map(|row| &row.data).chain(apps));
    let mut probe = Probe::new(&apps, &guard, false);
    let Some(target) = lookup::shortcut::target(path) else {
        return false;
    };
    if c.entry.source.user
        && c.entry.name.to_ascii_lowercase().ends_with(" (user)")
        && (!probe.system_references()
            || probe.report.truncated
            || probe.service_inventory_incomplete
            || !probe.launch_allowed(&target))
    {
        return false;
    }
    probe
        .verify_shortcut(roots, &[], &c.entry, path, &target)
        .is_ok_and(|(target, stamp)| target == c.target && stamp == c.stamp)
}

fn open_dir(dir: &Path) -> std::io::Result<fs::ReadDir> {
    let _pins = files::parents(dir)?;
    let _handle = files::dir(dir, false, true)?;
    fs::read_dir(dir)
}
