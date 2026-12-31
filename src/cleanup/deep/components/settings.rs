//! Only exact, path-keyed settings. No compatibility history, custom
//! databases, policy keys, shell-wide caches, or commands are writable.
use super::super::{inventory::COMMON, matches::binary};
use super::{Binding, Entry, Kind, Probe, Reader, Slot, X64, rules};

pub(super) const LAYERS: &str =
    r"Software\Microsoft\Windows NT\CurrentVersion\AppCompatFlags\Layers";
pub(super) const CACHE: &str =
    r"Software\Classes\Local Settings\Software\Microsoft\Windows\Shell\MuiCache";
const PATH_MISMATCH: &str = "登记名不是原样的完整程序路径，已保护。";

pub(super) fn publisher(s: &str) -> bool {
    let id = rules::compact(s);
    rules::clean_text(s)
        && id.chars().count() >= 2
        && !matches!(
            id.as_str(),
            "unknown" | "publisher" | "company" | "未知" | "未知发布者"
        )
        && !s.starts_with('@')
        && !s.contains(['\\', '/', '%'])
}

impl Binding {
    // A different installation could claim the directory while the backup
    // is held, before it has put a file back. An unchanged Force entry may
    // still be present and must independently qualify as the sole owner.
    pub(super) fn can_restore_settings<'a>(
        &self,
        product: &str,
        apps: impl Iterator<Item = &'a Entry> + Clone,
    ) -> bool {
        let Some(dir) = self.file.parent() else {
            return false;
        };
        let guard = rules::Guard::new(apps.clone());
        !guard.claimed(&rules::reference_path(dir))
            || apps
                .into_iter()
                .any(|e| e.name == product && self.owned_by(e, &guard))
    }

    pub(in crate::cleanup) fn check_restore_owner(&self, product: &str) -> std::io::Result<()> {
        let current = crate::registry::enumerate();
        if current.skipped != 0
            || !self.can_restore_settings(product, current.items.iter().map(|i| &i.data))
        {
            return Err(std::io::Error::other(
                "软件登记读取不完整，或原目录已被其他软件使用。已保留备份。",
            ));
        }
        Ok(())
    }

    pub fn setting(&self) -> bool {
        self.kind().program_setting()
    }

    pub fn paired(&self) -> bool {
        self.slot == Slot::Display && !self.name.is_empty()
    }

    pub fn company_field(&self) -> String {
        format!("{}.ApplicationCompany", self.file.display())
    }

    pub fn title_field(&self) -> String {
        format!("{}.FriendlyAppName", self.file.display())
    }
}

impl Probe<'_, '_> {
    pub(in crate::cleanup::deep) fn program_settings(&mut self) {
        let unreadable = self.report.unreadable;
        for (user, view) in COMMON {
            if let Some(key) = self.read(Reader::open(user, view, LAYERS)) {
                self.layer_values(&key, user, view);
            }
        }
        if let Some(key) = self.read(Reader::open(true, X64, CACHE)) {
            self.display_values(&key);
        }
        self.settings_incomplete = self.report.unreadable != unreadable || self.report.truncated;
    }

    pub(super) fn layer_values(&mut self, key: &Reader, user: bool, view: u32) {
        self.each(key, true, |p, name| {
            if let Some(path) = binary(name, Kind::Compatibility) {
                let veto = (path.to_str() != Some(name)).then(|| PATH_MISMATCH.to_owned());
                p.note_binding(Binding::new(Slot::Layers, user, view, "", path), veto);
            }
        });
    }

    pub(super) fn display_values(&mut self, key: &Reader) {
        self.each(key, true, |p, name| {
            let Some((raw, field)) = name.rsplit_once('.') else {
                return;
            };
            let company = field.eq_ignore_ascii_case("ApplicationCompany");
            if !company && !field.eq_ignore_ascii_case("FriendlyAppName") {
                return;
            }
            let Some(file) = binary(raw, Kind::MuiCache) else {
                return;
            };
            let Some((owner, _)) = p.index.find(&rules::reference_path(&file), Kind::MuiCache)
            else {
                return;
            };
            let mut b = Binding::new(Slot::Display, true, X64, "", file);
            let veto = if b.file.to_str() != Some(raw) {
                Some(PATH_MISMATCH.to_owned())
            } else if company {
                // Visit a pair once, from its title, independently of enumeration order.
                if let Some(Some(_)) = p.read(key.raw(&b.title_field())) {
                    return;
                }
                Some("缺少可核实的程序显示名，仅有发布者不能确认归属。".to_owned())
            } else if let Some(Some(_)) = p.read(key.raw(&b.company_field())) {
                // Never trust the cache to supply the expected publisher.
                b.name = p.apps[owner].publisher.clone();
                (!publisher(&b.name)).then(|| "无法核实缓存的发布者，已保护。".to_owned())
            } else {
                None
            };
            p.note_binding(b, veto);
        });
    }
}
