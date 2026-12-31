//! Extra directory actions use only reconstructed paths and a complete,
//! bounded manifest. The normal directory-removal code cannot claim them.
use super::{
    Candidate, Contents, Entry, Probe, Roots, Target, locations, rules, verified::Program,
};
use crate::cleanup::files;
use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
use std::{
    collections::{BTreeMap, HashSet},
    path::{Path, PathBuf},
};
use windows_sys::Win32::Storage::FileSystem::*;

fn overlaps(items: &[Candidate], id: &str) -> bool {
    items.iter().any(|c| match &c.target {
        Target::Folder(dir) | Target::VerifiedFolder(dir, _) => {
            let other = rules::reference_path(dir);
            rules::below(id, &other) || rules::below(&other, id)
        }
        _ => false,
    })
}

// ProgramData is shared by the machine. Only the empty mirror of the two
// exact vendor/product components of a registered installation qualifies.
fn empty_mirror(app: &Entry, roots: &Roots) -> Option<PathBuf> {
    let raw = app.location.as_deref()?.to_str()?;
    // InstallLocation often terminates in one backslash. This input is
    // evidence only. Reconstruct both path components under known roots.
    let install = Path::new(raw.strip_suffix('\\').unwrap_or(raw));
    let vendor = install.parent()?;
    let base = vendor.parent()?;
    let name = install.file_name()?.to_str()?;
    if app.source.user
        || !locations::usable(&app.publisher)
        || !locations::usable(name)
        || !vendor.file_name()?.eq_ignore_ascii_case(&app.publisher)
        || rules::compact(name) == rules::compact(&app.publisher)
        || !roots
            .program_files
            .iter()
            .any(|r| rules::reference_path(r) == rules::reference_path(base))
        || !roots.valid_folder(install)
    {
        return None;
    }
    let path = roots.program_data.as_ref()?.join(&app.publisher).join(name);
    roots.valid_empty_folder(&path).then_some(path)
}

const REDIRECTED: u32 = FILE_ATTRIBUTE_REPARSE_POINT
    | FILE_ATTRIBUTE_OFFLINE
    | FILE_ATTRIBUTE_RECALL_ON_OPEN
    | FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS;
const SPECIAL: u32 =
    REDIRECTED | FILE_ATTRIBUTE_SYSTEM | FILE_ATTRIBUTE_HIDDEN | FILE_ATTRIBUTE_READONLY;
pub(in crate::cleanup) const CACHE_NAMES: [&str; 5] =
    ["Cache", "Code Cache", "GPUCache", "Log", "Logs"];
const CACHE_LIMIT: usize = 128;
const TREE_LIMIT: usize = 1024;
const CACHE_DEPTH: usize = 6;

#[derive(Clone, Copy, PartialEq, Eq)]
enum TreeKind {
    Cache,
    Program,
}

#[derive(Default)]
struct TreeSummary {
    files: usize,
    dirs: usize,
    types: BTreeMap<&'static str, usize>,
}

// Never echo names from the filesystem. These fixed labels describe naming
// patterns only and cannot supply positive evidence to the move manifest.
fn cache_name(name: &str) -> Option<&'static str> {
    CACHE_NAMES
        .into_iter()
        .find(|n| n.eq_ignore_ascii_case(name))
}

fn program_extension(ext: &str) -> bool {
    matches!(
        ext,
        "exe"
            | "dll"
            | "sys"
            | "msi"
            | "bat"
            | "cmd"
            | "ps1"
            | "node"
            | "pyd"
            | "ocx"
            | "cpl"
            | "drv"
    )
}

fn file_hint(name: &str) -> &'static str {
    match name.rsplit_once('.').map(|(_, ext)| ext) {
        Some("log") => "日志",
        Some("txt") => "文本",
        Some("cache") => "缓存",
        Some("ini" | "json" | "xml" | "config" | "db" | "dat" | "sqlite" | "ldb") => "配置或数据",
        Some("lnk" | "url") => "程序或入口",
        Some(ext) if program_extension(ext) => "程序或入口",
        None if matches!(name, "index" | "data_0" | "data_1" | "data_2" | "data_3") => "疑似缓存块",
        None => "无扩展名",
        _ => "其他",
    }
}

// Hold the directory against renames, including while enumerating its
// immediate children. Do not hydrate offline data or follow a link.
fn inventory_dir(path: &Path) -> std::io::Result<std::fs::File> {
    std::fs::File::options()
        .access_mode(FILE_READ_ATTRIBUTES | FILE_LIST_DIRECTORY)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
        .custom_flags(
            FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_OPEN_NO_RECALL,
        )
        .open(path)
}

#[derive(Default)]
struct DirectorySummary {
    directories: usize,
    files: usize,
    links: usize,
    settings: usize,
    binaries: usize,
    caches: usize,
}

impl DirectorySummary {
    fn add(&mut self, name: &str, directory: bool) {
        if directory {
            self.directories += 1;
            match name {
                "local storage" | "userdata" | "user data" | "profiles" | "settings" | "config"
                | "preferences" | "network" | "storage" | "saves" | "savegames" | "mods"
                | "workspaces" | "autorecover" | "backups" => self.settings += 1,
                _ if cache_name(name).is_some() => self.caches += 1,
                _ => {}
            }
            return;
        }
        self.files += 1;
        let ext = name.rsplit_once('.').map_or("", |(_, ext)| ext);
        match ext {
            "lnk" => self.links += 1,
            ext if program_extension(ext) => self.binaries += 1,
            "ini" | "json" | "xml" | "config" | "db" | "dat" | "sqlite" | "xspf" | "m3u"
            | "m3u8" | "sav" => self.settings += 1,
            _ if matches!(name, "preferences" | "local state") => self.settings += 1,
            _ => {}
        }
    }

    fn reason(&self, menu_user: Option<bool>) -> String {
        let count = self.directories + self.files;
        if count == 0 {
            return "目录为空，仅凭目录名无法确认独占。".into();
        }
        if let Some(user) = menu_user {
            let mut reason = format!("菜单内有 {} 个快捷方式。", self.links);
            if self.links != count {
                reason.push_str("还包含其他文件或子目录。");
            }
            reason.push_str(if user {
                "当前账户的菜单入口需逐项核对，保留整个目录。"
            } else {
                "公共菜单可能影响其他账户，只逐项核对入口。"
            });
            return reason;
        }
        let mut reason = format!(
            "顶层有 {} 个子目录、{} 个文件。",
            self.directories, self.files
        );
        if self.binaries > 0 {
            reason.push_str(&format!("{} 项可能是程序或共享组件。", self.binaries));
        }
        if self.settings > 0 {
            reason.push_str(&format!("{} 项可能保存配置或个人数据。", self.settings));
        }
        if self.caches > 0 {
            reason.push_str(&format!(
                "{} 个子目录名称与缓存或日志相符。下列统计含下级目录，仅按名称和属性分类，未能核实独占路径。",
                self.caches
            ));
        }
        reason.push_str("无法确认所有内容均由该软件独占，保留整个目录。");
        reason
    }
}

impl Probe<'_, '_> {
    // Keep ancestors pinned down the stack. Never open file contents or
    // descend through redirected directories. Discard incomplete counts.
    fn inventory_tree(
        &mut self,
        path: &Path,
        summary: &mut TreeSummary,
        kind: TreeKind,
        depth: usize,
    ) -> Result<(), &'static str> {
        const UNREADABLE: &str = "无法读取目录或子项属性";
        const UNSAFE: &str = "含链接、离线内容或特殊属性";
        if kind == TreeKind::Cache && depth >= CACHE_DEPTH {
            return Err("子目录层级超过核查上限");
        }
        if !crate::cleanup::lookup::shortcut::valid_path(path)
            || !path
                .to_str()
                .is_some_and(|p| crate::command::local_path(p).is_some())
        {
            return Err(UNSAFE);
        }
        if !self.budget() {
            return Err("检查已中止");
        }
        let dir = self.read(inventory_dir(path)).ok_or(UNREADABLE)?;
        let before = self.read(dir.metadata()).ok_or(UNREADABLE)?;
        if !before.is_dir() || before.file_attributes() & SPECIAL != 0 {
            return Err(UNSAFE);
        }
        let entries = self.read(std::fs::read_dir(path)).ok_or(UNREADABLE)?;
        for (index, entry) in entries.enumerate() {
            if index
                >= if kind == TreeKind::Program {
                    512
                } else {
                    CACHE_LIMIT
                }
            {
                return Err("直接子项超过核查上限");
            }
            if summary.files + summary.dirs >= TREE_LIMIT {
                return Err("累计子项超过核查上限");
            }
            if !self.budget() {
                return Err("检查已中止");
            }
            let item = self.read(entry).ok_or(UNREADABLE)?;
            let meta = self.read(item.metadata()).ok_or(UNREADABLE)?;
            if meta.file_attributes() & SPECIAL != 0 {
                return Err(UNSAFE);
            }
            let name = item.file_name();
            let name = name.to_str().ok_or(UNREADABLE)?;
            if name.ends_with(['.', ' ']) || name.contains(['\\', '/', ':']) {
                return Err(UNSAFE);
            }
            if crate::cleanup::is_isolated(name) {
                return Err("含隔离备份");
            }
            if meta.is_dir() {
                summary.dirs += 1;
                if kind == TreeKind::Cache || depth < 2 {
                    self.inventory_tree(&item.path(), summary, kind, depth + 1)?;
                }
            } else if meta.is_file() {
                summary.files += 1;
                *summary
                    .types
                    .entry(file_hint(&name.to_ascii_lowercase()))
                    .or_insert(0) += 1;
            } else {
                return Err(UNSAFE);
            }
        }
        let after = self.read(dir.metadata()).ok_or(UNREADABLE)?;
        if after.file_attributes() & SPECIAL != 0
            || before.last_write_time() != after.last_write_time()
        {
            return Err("检查期间目录发生变化");
        }
        Ok(())
    }

    fn cache_summary(&mut self, path: &Path) -> Result<String, &'static str> {
        let mut summary = TreeSummary::default();
        self.inventory_tree(path, &mut summary, TreeKind::Cache, 0)?;
        let TreeSummary { files, dirs, types } = summary;
        let mut line = format!("{files} 个文件、{dirs} 个子目录");
        if !types.is_empty() {
            let counts = types
                .into_iter()
                .map(|(kind, count)| format!("{kind} {count}"))
                .collect::<Vec<_>>();
            line.push_str(&format!("（{}）", counts.join("、")));
        }
        Ok(line)
    }

    pub(super) fn directory_reason(
        &mut self,
        roots: &Roots,
        _app: &Entry,
        path: &Path,
        items: &[Candidate],
    ) -> String {
        let Some(_pins) = self.read(files::parents(path)) else {
            return "无法核实上级目录，已保留。".into();
        };
        let Some(dir) = self.read(inventory_dir(path)) else {
            return "无法核实目录标识，已保留。".into();
        };
        if self
            .read(dir.metadata())
            .is_none_or(|m| !m.is_dir() || m.file_attributes() & REDIRECTED != 0)
        {
            return "目录属性异常或离线，未完整核查，已保留。".into();
        }
        let Some(entries) = self.read(std::fs::read_dir(path)) else {
            return "无法读取目录内容，已保留。".into();
        };
        let menu = roots
            .shortcuts
            .iter()
            .find(|r| r.menu && path.starts_with(&r.dir));
        let mut summary = DirectorySummary::default();
        let mut caches = Vec::new();
        for (index, item) in entries.enumerate() {
            if index >= 512 {
                return "顶层超过 512 项，未能完整核实目录，已保留。".into();
            }
            if !self.budget() {
                return "目录检查未完成，已保留。".into();
            }
            let Some(child) = self.read(item) else {
                return "无法逐项读取目录内容，已保留。".into();
            };
            let Some(meta) = self.read(child.metadata()) else {
                return "无法核实子项属性，已保留。".into();
            };
            if meta.file_attributes() & REDIRECTED != 0 {
                return "含链接、重解析点或离线内容，未完整核查，不能整体隔离。".into();
            }
            let name = child.file_name();
            let name = name.to_string_lossy();
            if crate::cleanup::is_isolated(&name) {
                return "目录中有隔离备份，不能整体移动。".into();
            }
            if menu.is_none()
                && meta.is_dir()
                && let Some(label) = cache_name(&name)
            {
                let path = child.path();
                let id = rules::reference_path(&path);
                if self.seen.contains(&id) || overlaps(items, &id) {
                    summary.directories += 1;
                    continue;
                }
                if caches.len() < CACHE_NAMES.len() {
                    caches.push((label, path));
                }
            }
            summary.add(&name.to_ascii_lowercase(), meta.is_dir());
        }
        let mut reason = summary.reason(menu.map(|root| root.user));
        // Only inspect known Program Files subtrees. This summary can explain a
        // refusal, never authorize a directory move or expose a child name.
        if menu.is_none()
            && summary.directories > 0
            && roots
                .program_files
                .iter()
                .any(|root| path != root && path.starts_with(root))
        {
            let mut tree = TreeSummary::default();
            match self.inventory_tree(path, &mut tree, TreeKind::Program, 0) {
                Ok(()) => {
                    if let Some(n) = tree.types.get("程序或入口") {
                        reason.push_str(&format!(
                            "在顶层及其下两层发现 {n} 个疑似程序、组件或入口，仅核对名称和属性。"
                        ));
                    }
                }
                Err(why) => reason.push_str(&format!(
                    "程序目录向下两层核查未完成（{why}），保留全部内容。"
                )),
            }
        }
        if menu.is_none() && summary.caches > caches.len() {
            reason.push_str("疑似缓存或日志目录过多，未完整核查。");
        }
        for (label, child) in caches {
            let line = self
                .cache_summary(&child)
                .unwrap_or_else(|why| format!("{why}，未完整核查"));
            reason.push_str(&format!("\n{label}　{line}。"));
        }
        reason
    }

    pub(super) fn exclusive_folders(&mut self, roots: &Roots, items: &mut Vec<Candidate>) {
        let mut checked = HashSet::new();
        let mut cache = files::Probe::default();
        for &app in self.apps {
            if app.component || app.installer {
                continue;
            }
            if !self.budget() {
                return;
            }
            let mut dirs = Vec::new();
            for root in roots.shortcuts.iter().filter(|r| r.menu && r.user) {
                for (name, _) in locations::hints(app) {
                    let dir = root.dir.join(name);
                    if roots.valid_menu_folder(&dir) {
                        dirs.push((dir, Contents::Menu));
                    }
                }
            }
            if let Some(dir) = empty_mirror(app, roots) {
                dirs.push((dir, Contents::Empty));
            }
            for (dir, kind) in dirs {
                let id = rules::reference_path(&dir);
                if self.seen.contains(&id)
                    || self.guard.claimed(&id)
                    || overlaps(items, &id)
                    || !checked.insert((app.source.clone(), id.clone()))
                    || !self.budget()
                    || cache.inspect(&dir).is_err()
                {
                    continue;
                }
                let Some(leaf) = dir.file_name().and_then(|n| n.to_str()) else {
                    continue;
                };
                let Some(program) = Program::corroborated(app, self.guard) else {
                    continue;
                };
                if self.guard.shared_name(app, leaf)
                    || kind == Contents::Menu && !program.named(leaf)
                    || kind == Contents::Empty
                        && (Program::identify(app, self.guard).is_none()
                            || self.guard.shared_name(app, &app.publisher))
                {
                    continue;
                }
                let mut main = false;
                let result = files::private::inspect_as(&dir, kind, |path, target| {
                    if !roots.valid_shortcut(path, true)
                        || self.guard.conflict(app, &rules::reference_path(path))
                        || !locations::menu_owner(roots, path, app, &program)
                    {
                        return false;
                    }
                    if program.owns_link(path, target) {
                        main = true;
                        return true;
                    }
                    program.owns_removal_link(app, path, target)
                });
                if let Ok(stamp) = result
                    && (kind != Contents::Menu || main)
                    && self.storage_unshared(app, &id)
                    && !self.report.truncated
                {
                    items.push(Candidate {
                        entry: app.clone(),
                        target: Target::VerifiedFolder(dir, kind),
                        stamp,
                    });
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{catalog::fixture, cleanup};
    use std::fs;

    struct Temp(PathBuf);
    impl Temp {
        fn new() -> Self {
            let root = std::env::current_dir()
                .unwrap()
                .join("target")
                .join(format!("FoxFixture{}", cleanup::new_id().unwrap()));
            fs::create_dir(&root).unwrap();
            Self(root)
        }
    }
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
                    .to_str()
                    .unwrap()
                    .starts_with("FoxFixture")
            );
            fs::remove_dir_all(&self.0).unwrap();
        }
    }

    #[test]
    fn cache_inventory_counts_nested_types_privately_and_skips_verified_children() {
        let temp = Temp::new();
        let root = &temp.0;
        let logs = root.join("Logs");
        fs::create_dir_all(logs.join("private")).unwrap();
        fs::write(logs.join("private").join("hidden.exe"), []).unwrap();
        fs::write(logs.join("private.LOG"), b"secret").unwrap();
        fs::write(logs.join("profile.json"), []).unwrap();
        fs::create_dir(root.join("GPUCache")).unwrap();
        fs::write(root.join("GPUCache").join("data_0"), []).unwrap();
        fs::create_dir(root.join("Log")).unwrap();
        let cache = root.join("Cache");
        fs::create_dir(&cache).unwrap();
        let app = fixture("Harbor", "", "", None, true);
        let apps = [&app];
        let guard = rules::Guard::new(apps.into_iter());
        let mut probe = Probe::new(&apps, &guard, true);
        let approved = Candidate {
            entry: app.clone(),
            stamp: files::inspect(&cache).unwrap(),
            target: Target::VerifiedFolder(cache, Contents::Child),
        };
        let text = probe.directory_reason(&Roots::default(), &app, root, &[approved]);
        assert!(text.contains("3 个子目录名称与缓存或日志相符"));
        assert!(text.contains("Logs　3 个文件、1 个子目录") && text.contains("程序或入口 1"));
        assert!(text.contains("日志 1") && text.contains("配置或数据 1"));
        assert!(text.contains("GPUCache　1 个文件、0 个子目录（疑似缓存块 1）"));
        assert!(text.contains("Log　0 个文件、0 个子目录"));
        for excluded in ["\nCache　", "private", "secret", "profile", "hidden.exe"] {
            assert!(!text.contains(excluded));
        }
        assert!(text.contains("保留整个目录") && probe.report.findings.is_empty());
    }

    #[test]
    fn cache_inventory_rejects_backups_and_discards_partial_counts_at_the_limit() {
        let temp = Temp::new();
        let root = &temp.0;
        let logs = root.join("Logs");
        fs::create_dir(&logs).unwrap();
        fs::create_dir(logs.join(cleanup::new_id().unwrap())).unwrap();
        let cache = root.join("Cache");
        fs::create_dir(&cache).unwrap();
        for i in 0..=CACHE_LIMIT {
            fs::write(cache.join(format!("{i}.log")), []).unwrap();
        }
        let app = fixture("Harbor", "", "", None, true);
        let apps = [&app];
        let guard = rules::Guard::new(apps.into_iter());
        let mut probe = Probe::new(&apps, &guard, true);
        let text = probe.directory_reason(&Roots::default(), &app, root, &[]);
        assert!(text.contains("Logs　含隔离备份，未完整核查"));
        assert!(text.contains("Cache　直接子项超过核查上限，未完整核查"));
        assert!(!text.contains("日志 128") && !text.contains(".FoxUndo-"));
        let deep = root.join("Code Cache");
        fs::create_dir_all(deep.join("level\\".repeat(CACHE_DEPTH))).unwrap();
        assert_eq!(probe.cache_summary(&deep), Err("子目录层级超过核查上限"));
        assert!(!probe.report.truncated);
        probe.report.checked = super::super::MAX_CHECKS;
        assert!(probe.cache_summary(&cache).is_err());
        assert!(probe.report.truncated);
    }

    #[test]
    fn program_inventory_is_bounded_private_and_never_authorizes_a_move() {
        let temp = Temp::new();
        let dir = temp.0.join("ProgramFiles").join("Harbor");
        let nested = dir.join(r"bin\addons");
        let deep = nested.join("Unrelated");
        fs::create_dir_all(&deep).unwrap();
        for path in [
            dir.join("private.node"),
            nested.join("secret.DLL"),
            deep.join("ignored.exe"),
        ] {
            fs::write(path, []).unwrap();
        }
        let app = fixture("Harbor", "", "", None, false);
        let apps = [&app];
        let guard = rules::Guard::new(apps.into_iter());
        let mut probe = Probe::new(&apps, &guard, true);
        let mut roots = Roots::default();
        let summary = probe.directory_reason(&roots, &app, &dir, &[]);
        assert!(summary.contains("1 项可能是程序") && !summary.contains("两层"));
        roots.program_files.push(dir.parent().unwrap().into());
        let text = probe.directory_reason(&roots, &app, &dir, &[]);
        assert!(text.contains("两层发现 2 个") && text.contains("保留整个目录"));
        assert!(!text.contains("private") && !text.contains("secret"));
        fs::create_dir(nested.join(cleanup::new_id().unwrap())).unwrap();
        let text = probe.directory_reason(&roots, &app, &dir, &[]);
        assert!(text.contains("含隔离备份") && !text.contains("两层发现"));
        assert!(probe.report.findings.is_empty());
    }

    #[test]
    fn mixed_folders_show_all_risk_categories_without_child_names() {
        let mut folder = DirectorySummary::default();
        for name in ["user data", "code cache", "logs", "other"] {
            folder.add(name, true);
        }
        for name in ["private.db", "helper.dll", "unknown.txt", "preferences"] {
            folder.add(name, false);
        }
        let message = folder.reason(None);
        assert!(message.contains("4 个子目录、4 个文件"));
        assert!(message.contains("3 项可能保存配置"));
        assert!(message.contains("1 项可能是程序"));
        assert!(message.contains("2 个子目录名称与缓存或日志相符"));
        assert!(message.contains("保留整个目录"));
        assert!(!message.contains("private") && !message.contains("helper"));
    }

    #[test]
    fn menu_counts_are_inventory_only_even_if_all_children_are_shortcuts() {
        let mut menu = DirectorySummary::default();
        assert!(menu.reason(Some(true)).contains("目录为空"));
        menu.add("program.lnk", false);
        menu.add("manual.lnk", false);
        for user in [true, false] {
            let reason = menu.reason(Some(user));
            assert!(reason.contains("2 个快捷方式"));
            assert!(!reason.contains("可单独选择"));
            assert_eq!(reason.contains("公共菜单"), !user);
        }
        menu.add("custom.lnk", true);
        let reason = menu.reason(Some(true));
        assert!(reason.contains("2 个快捷方式") && reason.contains("其他文件或子目录"));
    }
}
