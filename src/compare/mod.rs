//! An explicit, single baseline for comparing desktop registrations. This is
//! a read-only report, never input to the uninstaller or the cleanup engine.
mod diff;
mod store;

use crate::{
    catalog::{Item, Source},
    local, registry,
};
pub use diff::{Change, Kind};
pub use store::{clear, load};

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Snapshot {
    pub time: String,
    pub apps: Vec<App>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct App {
    pub source: Source,
    pub name: String,
    pub publisher: String,
    pub version: String,
    pub kib: Option<u64>,
    pub date: String,
    pub location: String,
}

impl Snapshot {
    pub fn capture(items: &[Item]) -> Self {
        let apps = items
            .iter()
            .map(|i| &i.data)
            .filter(|e| !e.component)
            .map(|e| App {
                source: e.source.clone(),
                name: e.name.clone(),
                publisher: e.publisher.clone(),
                version: e.version.clone(),
                kib: e.kib,
                date: e.date.clone(),
                location: e
                    .location
                    .as_ref()
                    .map(|p| p.display().to_string())
                    .unwrap_or_default(),
            })
            .collect();
        Self {
            time: local::timestamp(),
            apps,
        }
    }
}

pub struct Report {
    pub before: Option<Snapshot>,
    pub now: Snapshot,
    pub changes: Vec<Change>,
    pub skipped: usize,
    pub unconfirmed: usize,
}

impl Report {
    pub fn read(scan: &registry::Snapshot) -> Result<Self, String> {
        let now = Snapshot::capture(&scan.items);
        let before = store::load()?;
        Ok(Self::between(before, now, scan.skipped, registry::absent))
    }

    pub(crate) fn between(
        before: Option<Snapshot>,
        now: Snapshot,
        skipped: usize,
        absent: impl Fn(&Source) -> bool,
    ) -> Self {
        let (changes, unconfirmed) = before
            .as_ref()
            .map(|previous| diff::compare(previous, &now, absent))
            .unwrap_or_default();
        Self {
            before,
            now,
            changes,
            skipped,
            unconfirmed,
        }
    }

    pub fn recordable(&self) -> bool {
        self.skipped == 0 && self.unconfirmed == 0 && !self.now.apps.is_empty()
    }

    pub fn save(&self) -> Result<usize, String> {
        if !self.recordable() {
            return Err("当前清单不完整或为空，请刷新后重试。".into());
        }
        // A second instance could have changed the record while the dialog was open.
        if store::load()? != self.before {
            return Err("原记录已变化，请重新打开安装对比。".into());
        }
        store::save(&self.now)?;
        Ok(self.now.apps.len())
    }

    pub fn current_app(&self, index: usize) -> Option<&App> {
        self.now.apps.get(self.changes.get(index)?.after?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::catalog::fixture;

    #[test]
    fn capture_ignores_components_estimates_and_uninstall_commands() {
        let mut app = fixture("Alpha", "Lab", "3.0", None, false);
        app.command = "ignored".into();
        let mut component = fixture("Hidden", "Lab", "1.0", None, false);
        component.component = true;
        let mut items = [Item::new(app), Item::new(component)];
        let original = Snapshot::capture(&items);
        assert_eq!(original.apps.len(), 1);
        items[0].set_estimate(123456789);
        items[0].data.command = "changed".into();
        items[0].data.icon = "changed".into();
        let now = Snapshot::capture(&items);
        assert_eq!(original.apps, now.apps);
        let report = Report::between(Some(original), now, 0, |_| panic!());
        assert!(report.changes.is_empty() && report.recordable());
    }

    #[test]
    fn unknown_removals_are_excluded_and_partial_reads_cannot_replace_the_baseline() {
        let items =
            ["Alpha", "Beta", "Gamma"].map(|name| Item::new(fixture(name, "Lab", "1", None, true)));
        let before = Snapshot::capture(&items);
        let now = Snapshot::capture(&items[2..]);
        let hidden = Report::between(Some(before.clone()), now.clone(), 0, |_| false);
        assert_eq!(hidden.unconfirmed, 2);
        assert!(hidden.changes.is_empty() && !hidden.recordable());
        let partial = Report::between(None, now.clone(), 1, |_| panic!());
        assert!(!partial.recordable());
        let report = Report::between(Some(before), now, 1, |s| s.key == "Alpha");
        assert_eq!(report.unconfirmed, 1);
        assert_eq!(report.changes.len(), 1);
        assert_eq!(report.changes[0].kind, Kind::Removed);
        assert!(report.current_app(0).is_none() && report.current_app(1).is_none());
        assert!(!report.recordable() && report.save().is_err());
    }
}
