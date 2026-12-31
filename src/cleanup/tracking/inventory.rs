//! Two bounded passive inventories. No remote roots, following shell links,
//! opening user documents, querying task arguments for display, or watchers.
use super::*;
use keys::Reader;
use std::{fs, io, os::windows::fs::MetadataExt, path::Path};
use windows_sys::Win32::{
    Storage::FileSystem::*,
    System::Registry::{KEY_WOW64_32KEY as X86, KEY_WOW64_64KEY as X64},
};

pub(super) fn key_name(user: bool, view: u32, path: &str) -> String {
    format!(
        r"{}\{}  [{} 位]",
        if user { "HKCU" } else { "HKLM" },
        path,
        if view == X86 { 32 } else { 64 }
    )
}

impl Snapshot {
    fn gap(&mut self, kind: &str) {
        self.gaps.insert(kind.to_owned());
    }
    fn put(&mut self, kind: &str, address: String, stamp: String, summary: impl Into<String>) {
        if self.rows.len() >= MAX_ROWS {
            self.gap("项目上限");
            return;
        }
        if !rules::clean_text(&address) {
            self.gap(kind);
            return;
        }
        let key = address.to_lowercase();
        let value = Row {
            kind: kind.into(),
            address,
            stamp,
            summary: summary.into(),
        };
        if let Some(prev) = self.rows.get(&key) {
            if prev.kind != value.kind || prev.stamp != value.stamp || prev.address != value.address
            {
                self.gap(kind);
            }
        } else {
            self.rows.insert(key, value);
        }
    }

    fn keys(&mut self, user: bool, view: u32, base: &str, kind: &str) {
        let root = match Reader::open(user, view, base) {
            Ok(k) => k,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return,
            Err(_) => {
                self.gap(kind);
                return;
            }
        };
        let start = root.last_write().ok();
        for i in 0..8192 {
            if self.rows.len() >= MAX_ROWS {
                self.gap("项目上限");
                return;
            }
            let name = match root.name(i, kind == START) {
                Ok(Some(n)) => n,
                Ok(None) => {
                    if start.is_none() || start != root.last_write().ok() {
                        self.gap(kind)
                    }
                    return;
                }
                Err(_) => break,
            };
            if super::super::is_isolated(&name) || name.is_empty() {
                continue;
            }
            if kind == START {
                let addr = format!("{}　·　{name}", key_name(user, view, base));
                if !rules::clean_text(&name) {
                    // Preserve the occurrence, not its ambiguous display name.
                    // The synthetic key cannot match a RunValue target.
                    self.put(
                        "特殊启动值",
                        format!(
                            "特殊名称 {} {}",
                            key_name(user, view, base),
                            fingerprint(&name)
                        ),
                        root.raw(&name)
                            .ok()
                            .flatten()
                            .map(fingerprint)
                            .unwrap_or_default(),
                        "名称不规范，仅记录",
                    );
                    continue;
                }
                let stamp = root
                    .raw(&name)
                    .ok()
                    .flatten()
                    .map(fingerprint)
                    .unwrap_or_default();
                self.put(kind, addr, stamp, "启动值");
                continue;
            }
            let child = root.child(&name);
            let key = child.as_ref().ok();
            if kind == SERVICE {
                let number = |field: &str| key?.number(field).ok().flatten();
                let ty = number("Type");
                let class = if ty.is_some_and(|t| t & 0xb != 0) {
                    DRIVER
                } else {
                    SERVICE
                };
                let image = key.and_then(|k| k.raw("ImagePath").ok());
                let mode = number("Start");
                let stamp = if ty.is_some() && image.is_some() {
                    fingerprint((
                        ty,
                        mode,
                        image,
                        number("ErrorControl"),
                        key.and_then(|k| k.last_write().ok()),
                    ))
                } else {
                    String::new()
                };
                self.put(
                    class,
                    format!(r"HKLM\SYSTEM\CurrentControlSet\Services\{name}　·　ImagePath"),
                    stamp,
                    match mode {
                        Some(0) => "引导启动",
                        Some(1) => "系统启动",
                        Some(2) => "自动启动",
                        Some(3) => "手动启动",
                        Some(4) => "已禁用",
                        _ => "启动方式未知",
                    },
                );
                continue;
            }
            let path = format!(r"{base}\{name}");
            let addr = key_name(user, view, &path);
            let stamp = key
                .and_then(|k| k.last_write().ok())
                .map(fingerprint)
                .unwrap_or_default();
            if kind == RAW {
                // Include registrations hidden from the desktop list, but
                // never use an unlisted record to authorize a move.
                self.put(kind, format!("登记键 {addr}"), stamp, "登记键写入标识");
            } else {
                if base == "Software" && name.eq_ignore_ascii_case("FoxUninstaller") {
                    continue;
                }
                self.put(kind, addr, stamp, "键写入标识");
                if kind == SETTINGS
                    && base == "Software"
                    && rules::segment(&name)
                    && !matches!(
                        name.to_ascii_lowercase().as_str(),
                        "classes" | "microsoft" | "policies" | "windows" | "wow6432node"
                    )
                {
                    self.keys(user, view, &path, kind);
                }
            }
        }
        self.gap(kind)
    }

    fn registry(&mut self) {
        for (user, bits) in [(true, X64), (false, X64), (false, X86)] {
            self.keys(user, bits, registry::ROOT, RAW);
            self.keys(user, bits, "Software", SETTINGS);
            for base in [
                keys::RUN,
                r"Software\Microsoft\Windows\CurrentVersion\RunOnce",
            ] {
                self.keys(user, bits, base, START);
            }
            if bits == X64 {
                self.keys(user, bits, rules::APP_PATHS, ALIAS)
            }
        }
        let number = Reader::open(false, X64, r"SYSTEM\Select").and_then(|r| r.number("Current"));
        if let Ok(Some(n @ 1..=999)) = number {
            self.keys(
                false,
                X64,
                &format!(r"SYSTEM\ControlSet{n:03}\Services"),
                SERVICE,
            )
        } else {
            self.gap(SERVICE)
        }
        if self.gaps.contains(SERVICE) {
            self.gap(DRIVER)
        }
        if !deep::tasks::inventory(|path, digest| self.put(TASK, path, digest, "任务定义")) {
            self.gap(TASK);
        }
    }
}

pub(super) const RAW: &str = "卸载键";
const DATA: &str = "数据目录";
pub(super) const CHILD: &str = "数据子目录";
pub(super) const COVERAGE: &str = "范围 数据子目录 v1";
const SHELL: &str = "菜单目录";
const ROOT: &str = "扫描范围";
const ATTRS: u32 = FILE_ATTRIBUTE_REPARSE_POINT
    | FILE_ATTRIBUTE_OFFLINE
    | FILE_ATTRIBUTE_RECALL_ON_OPEN
    | FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS
    | FILE_ATTRIBUTE_SYSTEM;
struct Walk<'a> {
    snapshot: &'a mut Snapshot,
    roots: &'a Roots,
    remaining: usize,
}

impl Walk<'_> {
    // Only probe these literal directory names. Do not list the contents of
    // arbitrary profiles or infer ownership from the presence of a cache.
    fn caches(&mut self, path: &Path) -> io::Result<()> {
        let _lock = files::dir(path, false, true)?;
        for name in deep::folders::CACHE_NAMES {
            if self.remaining == 0 {
                self.snapshot.gap("项目上限");
                break;
            }
            self.remaining -= 1;
            let child = path.join(name);
            let meta = match fs::symlink_metadata(&child) {
                Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
                other => other?,
            };
            if !meta.is_dir() {
                continue;
            }
            let stamp = (meta.file_attributes() & ATTRS == 0)
                .then(|| files::inspect(&child).ok())
                .flatten()
                .map(|s| fingerprint((s.identity, s.revision)))
                .unwrap_or_default();
            if let Some(s) = child.to_str() {
                self.snapshot.put(
                    CHILD,
                    s.into(),
                    stamp,
                    "疑似缓存或日志目录，仅记录标识及修改时间",
                );
            }
        }
        Ok(())
    }

    fn walk(&mut self, path: &Path, kind: &str, depth: usize) -> io::Result<()> {
        let _parents = files::parents(path)?;
        let _lock = files::dir(path, false, true)?;
        for child in fs::read_dir(path)? {
            if self.remaining == 0 || self.snapshot.rows.len() >= MAX_ROWS {
                self.snapshot.gap("项目上限");
                break;
            }
            self.remaining -= 1;
            let child = child?;
            let file = child.path();
            let Some(name) = file.file_name().and_then(|s| s.to_str()) else {
                self.snapshot.gap(kind);
                continue;
            };
            if super::super::is_isolated(name) {
                continue;
            }
            let meta = child.metadata()?;
            let attr = meta.file_attributes();
            let Some(address) = file.to_str() else {
                self.snapshot.gap(kind);
                continue;
            };
            let valid = attr & ATTRS == 0;
            if meta.is_dir() {
                if kind == SHELL && depth == 0 {
                    continue;
                }
                let marker = if valid {
                    files::inspect(&file)
                        .ok()
                        .map(|s| fingerprint((s.identity, s.revision)))
                        .unwrap_or_default()
                } else {
                    String::new()
                };
                let inspect_children = !marker.is_empty() && matches!(kind, DATA | CHILD);
                self.snapshot
                    .put(kind, address.into(), marker, "目录标识及修改时间");
                if inspect_children {
                    let result = if kind == DATA
                        && (name.eq_ignore_ascii_case("Adobe")
                            || name.eq_ignore_ascii_case("Google"))
                    {
                        self.walk(&file, CHILD, 0)
                    } else {
                        self.caches(&file)
                    };
                    if result.is_err() {
                        self.snapshot.gap(CHILD);
                    }
                }
                if depth > 0
                    && valid
                    && kind != DATA
                    && !matches!(
                        name.to_ascii_lowercase().as_str(),
                        "windowsapps"
                            | "modifiablewindowsapps"
                            | "common files"
                            | "windows defender"
                            | "windows nt"
                            | "microsoft update health tools"
                    )
                    && self.walk(&file, kind, depth - 1).is_err()
                {
                    self.snapshot.gap(kind)
                }
                continue;
            }
            let ext = file
                .extension()
                .and_then(|s| s.to_str())
                .unwrap_or("")
                .to_ascii_lowercase();
            let marker = || {
                if valid {
                    fingerprint((
                        meta.creation_time(),
                        meta.last_write_time(),
                        meta.file_size(),
                        attr,
                    ))
                } else {
                    String::new()
                }
            };
            if kind == SHELL && ext == "lnk" {
                let startup = self
                    .roots
                    .startup
                    .iter()
                    .any(|root| rules::below(root, &rules::reference_path(&file)));
                let stamp = if valid {
                    files::retired_shortcut(&file)
                        .map(|(s, _)| fingerprint(s))
                        .unwrap_or_else(|_| marker())
                } else {
                    String::new()
                };
                self.snapshot.put(
                    if startup { START } else { LINK },
                    address.to_owned(),
                    stamp,
                    "快捷方式",
                );
            } else if kind == DIRECTORY
                && matches!(
                    ext.as_str(),
                    "exe" | "dll" | "sys" | "ocx" | "pyd" | "node" | "msi" | "manifest"
                )
            {
                self.snapshot.put(
                    PROGRAM,
                    address.to_owned(),
                    marker(),
                    format!("{} 字节", meta.file_size()),
                );
            }
        }
        Ok(())
    }

    fn root(&mut self, path: &Path, kind: &str, depth: usize) {
        if !path.ancestors().last().is_some_and(files::fixed) {
            self.snapshot.gap(kind);
            return;
        }
        let result = files::inspect(path);
        if result
            .as_ref()
            .is_err_and(|e| e.kind() == io::ErrorKind::NotFound)
            && files::pin_missing(path).is_ok()
        {
            return;
        }
        if let Ok(stamp) = result {
            self.snapshot.put(
                ROOT,
                format!("范围 {}", path.display()),
                fingerprint(stamp.identity),
                "目录标识",
            );
        } else {
            self.snapshot.gap(kind);
            return;
        }
        if self.walk(path, kind, depth).is_err() {
            self.snapshot.gap(kind)
        }
    }
}

// An inaccessible existing parent cannot establish that a child is new.
pub(super) fn covered(snapshot: &Snapshot, address: &str) -> bool {
    snapshot.rows.contains_key(&COVERAGE.to_lowercase())
        && Path::new(address).ancestors().skip(1).all(|p| {
            p.to_str()
                .and_then(|s| snapshot.rows.get(&s.to_lowercase()))
                .is_none_or(|r| !r.stamp.is_empty())
        })
}

fn filesystem(s: &mut Snapshot, roots: &Roots) {
    let mut w = Walk {
        snapshot: s,
        roots,
        remaining: 80000,
    };
    if roots.shortcuts.len() != 4 {
        w.snapshot.gap(SHELL)
    }
    for r in &roots.shortcuts {
        w.root(&r.dir, SHELL, if r.menu { rules::MENU_DEPTH } else { 0 })
    }
    if roots.program_files.len() != 2 {
        w.snapshot.gap(DIRECTORY)
    }
    if let Some(local) = rules::local() {
        w.root(&local.join("Programs"), DIRECTORY, 2)
    } else {
        w.snapshot.gap(DIRECTORY)
    }
    for r in &roots.program_files {
        w.root(r, DIRECTORY, 2)
    }
    if roots.user_data.len() != 3 || roots.program_data.is_none() {
        w.snapshot.gap(DATA)
    }
    for r in roots.user_data.iter().chain(roots.program_data.iter()) {
        w.root(r, DATA, 0)
    }
    if w.snapshot.gaps.contains(DATA) {
        w.snapshot.gap(CHILD);
    }
    w.snapshot.put(
        ROOT,
        COVERAGE.into(),
        fingerprint(COVERAGE),
        "厂商目录与缓存目录",
    );
    if w.snapshot.gaps.contains(SHELL) {
        w.snapshot.gap(LINK);
        w.snapshot.gap(START)
    }
    if w.snapshot.gaps.contains(DIRECTORY) {
        w.snapshot.gap(PROGRAM)
    }
}

pub(super) fn capture(roots: &Roots) -> Result<(Snapshot, Vec<Entry>), String> {
    let mut s = Snapshot {
        time: local::timestamp(),
        ..Default::default()
    };
    let scan = registry::enumerate();
    if scan.items.is_empty() || scan.skipped != 0 {
        return Err("软件登记清单不完整。已有档案和安装前快照均保留，请稍后重试。".into());
    }
    let apps: Vec<_> = scan.items.into_iter().map(|v| v.data).collect();
    for app in &apps {
        s.put(
            APP,
            source(&app.source),
            fingerprint(app),
            format!(
                "{}　{}　{}　{}",
                app.name,
                app.version,
                app.publisher,
                app.scope()
            ),
        );
    }
    s.registry();
    filesystem(&mut s, roots);
    let check = registry::enumerate();
    if check.skipped != 0
        || check.items.len() != apps.len()
        || check.items.iter().any(|i| !apps.contains(&i.data))
        || s.gaps.contains(APP)
    {
        return Err("读取过程中软件登记有变化或不完整。请等安装结束后重试，原记录已保留。".into());
    }
    Ok((s, apps))
}
