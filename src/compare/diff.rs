//! Match registrations first. Only an unambiguous version change may cross keys.
use super::{App, Snapshot, Source};
use std::{collections::HashMap, hash::Hash};

#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub enum Kind {
    Added,
    Updated,
    Changed,
    Removed,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Change {
    pub kind: Kind,
    pub before: Option<usize>,
    pub after: Option<usize>,
}

fn location(app: &App) -> String {
    app.location
        .trim_end_matches(['/', '\\'])
        .replace('/', "\\")
        .to_lowercase()
}

// Count duplicates across the whole snapshot, including records already paired
// by source. Removing those first could make a side-by-side install look unique.
fn pairs<'a, K: Eq + Hash>(
    before: &'a [App],
    after: &'a [App],
    key: impl Fn(&'a App) -> Option<K>,
) -> Vec<(usize, usize)> {
    let index = |apps: &'a [App]| {
        let mut map = HashMap::new();
        for (i, app) in apps.iter().enumerate() {
            if let Some(k) = key(app) {
                map.entry(k).and_modify(|v| *v = None).or_insert(Some(i));
            }
        }
        map
    };
    let right = index(after);
    index(before)
        .into_iter()
        .filter_map(|(k, i)| Some((i?, right.get(&k).copied().flatten()?)))
        .collect()
}

fn version_changed(old: &App, new: &App) -> bool {
    old.version != new.version && !old.version.is_empty() && !new.version.is_empty()
}

fn changed(old: &App, new: &App) -> Option<Kind> {
    if version_changed(old, new) {
        return Some(Kind::Updated);
    }
    (old.name != new.name
        || old.publisher != new.publisher
        || old.version != new.version
        || old.kib != new.kib
        || old.date != new.date
        || location(old) != location(new))
    .then_some(Kind::Changed)
}

pub(super) fn compare(
    before: &Snapshot,
    after: &Snapshot,
    absent: impl Fn(&Source) -> bool,
) -> (Vec<Change>, usize) {
    let (old, new) = (&before.apps, &after.apps);
    let mut matched = vec![None; old.len()];
    let mut taken = vec![false; new.len()];
    for (i, j) in pairs(old, new, |a| {
        Some((a.source.user, a.source.view, a.source.key.to_lowercase()))
    }) {
        matched[i] = Some(j);
        taken[j] = true;
    }
    // A component or an inaccessible entry can vanish from the list while
    // its key still exists. It cannot be counted as removed or upgraded.
    let uncertain: Vec<_> = matched
        .iter()
        .enumerate()
        .map(|(i, m)| m.is_none() && !absent(&old[i].source))
        .collect();
    if matched.contains(&None) && taken.contains(&false) {
        for (i, j) in pairs(old, new, |a| {
            if a.name.is_empty() || a.publisher.is_empty() || a.location.is_empty() {
                return None;
            }
            Some((
                a.source.user,
                a.source.view,
                &a.name,
                &a.publisher,
                location(a),
            ))
        }) {
            if !uncertain[i]
                && matched[i].is_none()
                && !taken[j]
                && version_changed(&old[i], &new[j])
            {
                matched[i] = Some(j);
                taken[j] = true;
            }
        }
    }

    let mut changes = Vec::new();
    for (i, after) in matched.into_iter().enumerate() {
        if uncertain[i] {
            continue;
        }
        let kind = match after {
            Some(j) => {
                let Some(kind) = changed(&old[i], &new[j]) else {
                    continue;
                };
                kind
            }
            None => Kind::Removed,
        };
        changes.push(Change {
            kind,
            before: Some(i),
            after,
        });
    }
    for (j, found) in taken.into_iter().enumerate() {
        if !found {
            changes.push(Change {
                kind: Kind::Added,
                before: None,
                after: Some(j),
            });
        }
    }
    changes.sort_by_cached_key(|c| {
        let app = match c.after {
            Some(j) => &new[j],
            None => &old[c.before.unwrap()],
        };
        (c.kind, app.name.to_lowercase())
    });
    (changes, uncertain.into_iter().filter(|x| *x).count())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn compare(old: &Snapshot, new: &Snapshot) -> Vec<Change> {
        super::compare(old, new, |_| true).0
    }

    fn app(key: &str, v: &str) -> App {
        App {
            source: Source {
                user: true,
                view: 256,
                key: key.into(),
            },
            name: "Harbor Mail".into(),
            publisher: "Harbor".into(),
            version: v.into(),
            kib: Some(1200),
            date: "2026-10-17".into(),
            location: r"C:\Apps\Harbor".into(),
        }
    }

    fn list(apps: Vec<App>) -> Snapshot {
        Snapshot {
            time: String::new(),
            apps,
        }
    }

    #[test]
    fn registration_identity_beats_name_and_row_order() {
        let old = list(vec![app("a", "1"), app("b", "2")]);
        let mut a = app("A", "1");
        a.location = "c:/APPS/Harbor/".into();
        let mut new = list(vec![app("b", "2"), a]);
        assert!(compare(&old, &new).is_empty());
        new.apps[0].name = "Mail Plus".into();
        new.apps[1].version = "3".into();
        new.apps[1].kib = None;
        assert_eq!(
            compare(&old, &new),
            [
                Change {
                    kind: Kind::Updated,
                    before: Some(0),
                    after: Some(1)
                },
                Change {
                    kind: Kind::Changed,
                    before: Some(1),
                    after: Some(0)
                },
            ]
        );
    }

    #[test]
    fn a_new_key_alone_does_not_prove_an_upgrade() {
        let old = list(vec![app("old", "1")]);
        let new = list(vec![app("new", "2")]);
        assert_eq!(compare(&old, &new)[0].kind, Kind::Updated);
        let (changes, unconfirmed) = super::compare(&old, &new, |_| false);
        assert_eq!(unconfirmed, 1);
        assert_eq!(
            changes,
            [Change {
                kind: Kind::Added,
                before: None,
                after: Some(0)
            }]
        );
        for index in 0..6 {
            let mut candidate = app("new", "2");
            match index {
                0 => candidate.source.view = 512,
                1 => candidate.source.user = false,
                2 => candidate.location.clear(),
                3 => candidate.publisher.clear(),
                4 => candidate.version.clear(),
                _ => candidate.version = "1".into(),
            }
            let changes = compare(&old, &list(vec![candidate]));
            assert_eq!(
                changes.iter().map(|c| c.kind).collect::<Vec<_>>(),
                [Kind::Added, Kind::Removed]
            );
        }
    }

    #[test]
    fn parallel_installs_do_not_become_unique_after_pairing() {
        let old = list(vec![app("retained", "1"), app("old", "2")]);
        let new = list(vec![app("retained", "1"), app("new", "3")]);
        let changes = compare(&old, &new);
        assert_eq!(changes.len(), 2);
        assert_eq!(changes[0].kind, Kind::Added);
        assert_eq!(changes[1].kind, Kind::Removed);
    }

    #[test]
    fn metadata_and_added_rows_are_grouped_then_sorted_by_name() {
        let old = list(vec![app("existing", "")]);
        let mut a = app("new", "3");
        a.name = "Atlas".into();
        let new = list(vec![app("other", "9"), app("existing", "2"), a]);
        let changes = compare(&old, &new);
        assert_eq!(
            changes.iter().map(|c| c.after).collect::<Vec<_>>(),
            [Some(2), Some(0), Some(1)]
        );
        assert_eq!(changes[2].kind, Kind::Changed);
    }
}
