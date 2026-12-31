//! Reverse lookup is display-only. Match path components against the complete
//! catalog; never turn a query, shortcut or historical location into a Target.
mod isolation;
#[cfg(test)]
pub(super) use isolation::{inspect as inspect_isolation, measure_in};
pub(super) mod shortcut;
#[cfg(test)]
mod tests;

use super::{Roots, rules, shared::specific_folder};
use crate::{
    catalog::{Entry, Source},
    command, compare, receipts,
};
pub use isolation::{Isolation, measure};
use std::{
    cmp::Reverse,
    collections::HashSet,
    path::{Path, PathBuf},
};

pub const MAX_PATH_UNITS: usize = 32_760;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Kind {
    File,
    Install,
    Inside,
    Contains,
    Neighbor,
    Name,
    Previous,
}

#[derive(Debug)]
pub struct Evidence {
    pub kind: Kind,
    pub reason: &'static str,
    pub path: String,
}

#[derive(Debug)]
pub struct Hit {
    pub name: String,
    pub publisher: String,
    pub version: String,
    pub user: bool,
    pub view: u32,
    pub evidence: Vec<Evidence>,
    // Only an identity from the current catalog may be handed back to the UI.
    pub current: Option<Source>,
}

impl Hit {
    pub fn kind(&self) -> Kind {
        self.evidence[0].kind
    }
}

pub struct Report {
    pub path: String,
    pub shortcut: Option<String>,
    pub hits: Vec<Hit>,
    pub baseline: Result<Option<String>, String>,
    pub history: Result<Vec<ReceiptHit>, ()>,
    pub skipped: usize,
}

pub struct ReceiptHit {
    pub receipt: receipts::Receipt,
    pub lines: Vec<usize>,
}

// A receipt records what happened to a particular folder at the time.
// Only that folder or a descendant is relevant. Querying a broad ancestor
// must not dump every historical entry under it.
fn receipt_matches(
    path: &Path,
    history: Vec<receipts::Receipt>,
    cancelled: &impl Fn() -> bool,
) -> Vec<ReceiptHit> {
    let query = rules::reference_path(path);
    let mut hits = Vec::new();
    for receipt in history {
        let mut lines = Vec::new();
        for (i, line) in receipt.lines.iter().enumerate() {
            if cancelled() {
                return Vec::new();
            }
            let Some(raw) = line.folder_hint() else {
                continue;
            };
            if raw != raw.trim() || raw.contains('"') {
                continue;
            }
            if let Some(folder) = path_from(raw)
                && !isolation::is_folder_name(&folder)
                && let dir = rules::reference_path(&folder)
                && rules::below(&dir, &query)
                // A recorded subfolder can be generic (e.g. Studio\Photos)
                // when its parent is specific. Keep broad roots excluded.
                && specific_folder(&dir, |leaf| {
                    registered_name(leaf)
                        || dir.rsplit_once('\\')
                            .is_some_and(|(base, _)| specific_folder(base, registered_name))
                })
            {
                lines.push(i);
            }
        }
        if !lines.is_empty() {
            hits.push(ReceiptHit { receipt, lines });
        }
    }
    hits
}

pub enum Found {
    Apps(Report),
    Isolated(Box<Isolation>),
    Measured(Box<Isolation>, Option<super::Estimate>),
}

pub(super) fn path_from(raw: &str) -> Option<PathBuf> {
    if raw.encode_utf16().count() > MAX_PATH_UNITS || raw.chars().any(char::is_control) {
        return None;
    }
    let text = raw.trim();
    let text = text
        .strip_prefix('"')
        .and_then(|s| s.strip_suffix('"'))
        .unwrap_or(text);
    let path = command::local_path(text)?;
    let path = path.components().collect::<PathBuf>();
    if path.file_name().is_none()
        || path
            .to_str()?
            .split('\\')
            .skip(1)
            .any(|s| s.ends_with(['.', ' ']))
        || path
            .parent()?
            .to_str()?
            .split('\\')
            .any(isolation::reserved)
    {
        return None;
    }
    Some(path)
}

pub fn search(
    raw: &str,
    apps: &[Entry],
    skipped: usize,
    store: &receipts::Store,
    cancelled: &impl Fn() -> bool,
) -> Result<Found, &'static str> {
    let input = path_from(raw).ok_or("请提供带盘符的完整路径。网络路径、盘符根目录和上级跳转不受支持。要查看隔离项，请拖入整个 .FoxUndo- 文件夹。")?;
    if isolation::is_folder_name(&input) {
        return isolation::read(&input).map(|item| Found::Isolated(Box::new(item)));
    }
    let (path, shortcut) = if input
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("lnk"))
    {
        let path = shortcut::target(&input)
            .ok_or("无法读取快捷方式中的本地目标。请直接拖入应用程序，或粘贴目标的完整路径。")?;
        (path, Some(input.display().to_string()))
    } else {
        (input, None)
    };
    if isolation::is_folder_name(&path) {
        return Err("请直接拖入 .FoxUndo- 隔离文件夹，不能通过快捷方式打开恢复项。");
    }
    if cancelled() {
        return Err("已取消反查。");
    }
    let mut report = find(&path, apps, &Roots::system(), compare::load(), cancelled);
    if cancelled() {
        return Err("已取消反查。");
    }
    report.history = store
        .read()
        .map(|history| receipt_matches(&path, history, cancelled))
        .map_err(|_| ());
    report.shortcut = shortcut;
    report.skipped = skipped;
    Ok(Found::Apps(report))
}

// A short product name is enough when the directory itself is registered.
// Keep the stricter name rule for inferences and all cleanup decisions.
fn registered_name(leaf: &str) -> bool {
    rules::segment(leaf)
        || (!leaf.is_empty()
            && leaf.chars().count() <= 2
            && leaf.chars().all(char::is_alphanumeric))
}

fn install(query: &str, path: &Path) -> Option<Evidence> {
    let dir = rules::reference_path(path);
    if !specific_folder(&dir, |leaf| {
        registered_name(leaf)
            || (matches!(leaf, "bin" | "app" | "install")
                && dir
                    .rsplit_once('\\')
                    .is_some_and(|(base, _)| specific_folder(base, registered_name)))
    }) {
        return None;
    }
    let (kind, reason) = if query == dir {
        (Kind::Install, "与登记的安装目录相同")
    } else if rules::below(&dir, query) {
        (Kind::Inside, "位于登记的安装目录内")
    } else if rules::below(query, &dir) {
        (Kind::Contains, "查询目录下有此软件的安装登记")
    } else {
        return None;
    };
    Some(Evidence {
        kind,
        reason,
        path: path.display().to_string(),
    })
}

fn evidence(query: &str, app: &Entry, roots: &Roots) -> Vec<Evidence> {
    let mut matches = Vec::new();
    if let Some(item) = app.location.as_deref().and_then(|p| install(query, p)) {
        matches.push(item);
    }
    // A game that moved libraries can be measured at a path no longer
    // mentioned by the Windows registration. Only consult Steam for queries
    // inside a game library; ordinary reverse lookups stay registry-only.
    if query.contains(r"\steamapps\common\")
        && !app.component
        && crate::native::is_steam_game(app)
        && let Some(game) = crate::native::steam_install(app)
        && let dir = rules::reference_path(&game)
        && rules::below(&dir, query)
        && app
            .location
            .as_deref()
            .is_none_or(|p| rules::reference_path(p) != dir)
    {
        matches.push(Evidence {
            kind: if query == dir {
                Kind::Install
            } else {
                Kind::Inside
            },
            reason: "Steam 当前游戏库的安装清单",
            path: game.display().to_string(),
        });
    }
    let binaries = [
        (
            command::plan(app).ok().map(|p| p.file),
            "登记的卸载程序",
            "查询目录下有此软件的卸载程序",
        ),
        (
            command::icon_location(&app.icon).map(|(p, _)| p),
            "登记的图标文件",
            "查询目录下有此软件的图标文件",
        ),
    ];
    let mut aliases = None;
    for (path, same, child) in binaries {
        let Some(path) = path else { continue };
        if path
            .file_name()
            .is_some_and(|n| n.eq_ignore_ascii_case("msiexec.exe"))
        {
            continue;
        }
        let key = rules::reference_path(&path);
        let (kind, reason) = if key == query {
            (Kind::File, same)
        } else if rules::below(query, &key) {
            (Kind::Contains, child)
        } else if matches.is_empty()
            && let Some(parent) = path.parent()
            && let Some(name) = parent.file_name().and_then(|s| s.to_str())
            && let dir = rules::reference_path(parent)
            && rules::below(&dir, query)
            && specific_folder(&dir, rules::segment)
            && aliases
                .get_or_insert_with(|| rules::aliases(app))
                .iter()
                .any(|a| rules::compact(a) == rules::compact(name))
        {
            (Kind::Neighbor, "同一软件名目录中有登记的程序或图标")
        } else {
            continue;
        };
        matches.push(Evidence {
            kind,
            reason,
            path: path.display().to_string(),
        });
    }
    // A name alone is only a clue at a known application-data or program root.
    // It is intentionally weaker than a registration and cannot authorize a move.
    if matches.is_empty() && !app.component {
        for (root, user) in &roots.folders {
            if !user && app.source.user {
                continue;
            }
            let Some(suffix) = query
                .strip_prefix(&rules::reference_path(root))
                .and_then(|s| s.strip_prefix('\\'))
            else {
                continue;
            };
            let aliases = aliases.get_or_insert_with(|| rules::aliases(app));
            for alias in aliases.iter() {
                let publisher = &app.publisher;
                let relative = if rules::below(&alias.to_lowercase(), suffix) {
                    PathBuf::from(alias)
                } else if rules::segment(publisher)
                    && rules::below(&format!(r"{publisher}\{alias}").to_lowercase(), suffix)
                {
                    Path::new(publisher).join(alias)
                } else {
                    continue;
                };
                return vec![Evidence {
                    kind: Kind::Name,
                    reason: "常用目录下的文件夹与软件同名，仅作线索",
                    path: root.join(relative).display().to_string(),
                }];
            }
        }
    }
    matches.sort_by_key(|item| item.kind);
    matches
}

fn identity(source: &Source) -> (bool, u32, String) {
    (source.user, source.view, source.key.to_lowercase())
}

#[cfg(test)]
pub(crate) fn sample(path: &str, apps: &[Entry], old: compare::Snapshot) -> Report {
    find(
        Path::new(path),
        apps,
        &Roots::default(),
        Ok(Some(old)),
        &|| false,
    )
}

fn find(
    path: &Path,
    apps: &[Entry],
    roots: &Roots,
    baseline: Result<Option<compare::Snapshot>, String>,
    cancelled: &impl Fn() -> bool,
) -> Report {
    let query = rules::reference_path(path);
    let mut hits = Vec::new();
    let mut current = HashSet::new();
    for app in apps.iter().take_while(|_| !cancelled()) {
        let evidence = evidence(&query, app, roots);
        if evidence.is_empty() {
            continue;
        }
        if let Some(dir) = &app.location {
            current.insert((identity(&app.source), rules::reference_path(dir)));
        }
        hits.push(Hit {
            name: app.name.clone(),
            publisher: app.publisher.clone(),
            version: app.version.clone(),
            user: app.source.user,
            view: app.source.view,
            evidence,
            current: (!app.component).then(|| app.source.clone()),
        });
    }
    if let Ok(Some(snapshot)) = &baseline {
        for app in snapshot.apps.iter().take_while(|_| !cancelled()) {
            let folder = Path::new(&app.location);
            if let Some(mut item) = install(&query, folder)
                && !current.contains(&(identity(&app.source), rules::reference_path(folder)))
            {
                item.kind = Kind::Previous;
                hits.push(Hit {
                    name: app.name.clone(),
                    publisher: app.publisher.clone(),
                    version: app.version.clone(),
                    user: app.source.user,
                    view: app.source.view,
                    evidence: vec![item],
                    current: None,
                });
            }
        }
    }
    // Exact references first, then the closest registered ancestor.
    hits.sort_by_cached_key(|h| {
        let depth = if h.kind() == Kind::Inside {
            Path::new(&h.evidence[0].path).components().count()
        } else {
            0
        };
        (
            h.kind(),
            Reverse(depth),
            h.name.to_lowercase(),
            h.user,
            h.view,
        )
    });
    Report {
        path: path.display().to_string(),
        shortcut: None,
        hits,
        baseline: baseline.map(|s| s.map(|s| s.time)),
        history: Ok(Vec::new()),
        skipped: 0,
    }
}
