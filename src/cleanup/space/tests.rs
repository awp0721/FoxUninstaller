use super::*;
use crate::{
    catalog::fixture,
    cleanup::{self, fake_uninstaller, test_settings_key},
};
use std::{
    cell::Cell,
    time::{Duration, Instant},
};

fn example() -> (Vec<Entry>, Vec<Usage>) {
    let mut editor = fixture("Fox Editor", "Fox", "1", Some(1), true);
    editor.source.view = windows_sys::Win32::System::Registry::KEY_WOW64_64KEY;
    editor.command = "do not save this".into();
    let folders = vec![
        Folder::example(r"E:\Apps\Fox Editor", Kind::Program, 400, 1),
        Folder::example(
            r"C:\Users\Demo\AppData\Local\Fox Editor",
            Kind::Related,
            600,
            2,
        ),
        Folder::example(r"D:\Shared\Addon", Kind::Shared, 700, 3),
    ];
    (
        vec![editor],
        vec![Usage {
            folders,
            ..Default::default()
        }],
    )
}

#[test]
fn explicit_record_matches_only_complete_same_directory_and_registration() {
    let (all, mut rows) = example();
    let (key, _guard) = test_settings_key();
    assert!(Baseline::load(&key).unwrap().is_none());
    let time = "2026-12-26 23:45:37".to_string();
    assert!(rows[0].cross_drive());
    let old = Baseline::from_scan(time.clone(), &all, &rows);
    assert_eq!(old.count(), 2);
    old.save(&key).unwrap();
    let saved = Baseline::load(&key).unwrap().unwrap();
    assert_eq!(saved, old);
    let source = &all[0].source;
    let mut another = source.clone();
    another.user = false;
    let mut now = rows[0].folders[0].clone();
    now.size.as_mut().unwrap().bytes = 1024;
    now.stamp.as_mut().unwrap().revision += 2;
    assert_eq!(old.previous(source, &now), Some(400));
    assert_eq!(old.previous(&another, &now), None);
    now.path.make_ascii_lowercase();
    assert_eq!(old.previous(source, &now), Some(400));
    now.kind = Kind::Related;
    assert_eq!(old.previous(source, &now), None);
    now.kind = Kind::Program;
    now.stamp.as_mut().unwrap().identity = "1".repeat(40);
    assert_eq!(old.previous(source, &now), None);
    now = rows[0].folders[0].clone();
    now.path = r"D:\Apps\Fox Editor".into();
    assert_eq!(old.previous(source, &now), None);
    rows[0].folders[0].size.as_mut().unwrap().complete = false;
    assert!(!rows[0].cross_drive());
    assert_eq!(old.previous(source, &rows[0].folders[0]), None);
    let changed = Baseline::from_scan(time.clone(), &all, &rows);
    assert_eq!(changed.count(), 1);
    changed.save(&key).unwrap();
    rows[0].stale = true;
    assert!(Baseline::from_scan(time, &all, &rows).save(&key).is_err());
    assert_eq!(Baseline::load(&key).unwrap().unwrap(), changed);
    Baseline::clear(&key).unwrap();
    assert!(Baseline::load(&key).unwrap().is_none());
}

#[test]
fn overlapping_trees_and_same_directory_ids_are_never_charged_twice() {
    let (_, mut rows) = example();
    rows[0].folders.push(Folder::example(
        r"E:\Apps\Fox Editor\Data",
        Kind::Related,
        10,
        5,
    ));
    rows.push(Usage {
        index: 1,
        folders: vec![
            Folder::example(
                r"C:\Users\Demo\AppData\Local\Fox Editor\Plugins",
                Kind::Program,
                6,
                4,
            ),
            Folder::example(r"E:\Apps\Fox Editor Plus", Kind::Program, 20, 6),
            Folder::example(r"D:\Data\Alias", Kind::Related, 30, 7),
            Folder::example(r"F:\Alias", Kind::Related, 30, 7),
        ],
        ..Default::default()
    });
    exclude_overlaps(&mut rows);
    assert_eq!(
        rows.iter()
            .flat_map(|r| &r.folders)
            .filter_map(Folder::bytes)
            .collect::<Vec<_>>(),
        [400, 20]
    );
    rows.reverse();
    exclude_overlaps(&mut rows);
    assert_eq!(
        rows.iter()
            .flat_map(|r| &r.folders)
            .filter_map(Folder::bytes)
            .collect::<Vec<_>>(),
        [20, 400]
    );
}

#[test]
fn only_data_roots_and_one_publisher_level_are_included() {
    let root = Path::new(r"C:\Users\Demo\AppData\Local");
    for relative in ["Notes", r"Vendor\Notes"] {
        assert!(in_data_root(&root.join(relative), root));
    }
    for relative in [
        r"Vendor\Nested\Notes",
        r"Programs\Notes",
        r"C:\Program Files\Notes",
        r"C:\Users\Demo\AppData\LocalLow\Notes",
    ] {
        assert!(!in_data_root(&root.join(relative), root));
    }
}

#[test]
fn custom_installations_are_measured_but_never_added_to_cleanup() {
    use std::fs;
    let dir = std::env::current_dir()
        .unwrap()
        .join("target")
        .join(format!("FoxLedger{}", cleanup::new_id().unwrap()));
    let name = dir.file_name().unwrap().to_str().unwrap();
    fs::create_dir(&dir).unwrap();
    let exe = dir.join("client.exe");
    fs::write(&exe, b"example").unwrap();
    let mut entry = fixture(name, "Example", "1", None, true);
    entry.location = Some(dir.clone());
    let guard = Guard::default();
    let targets = Roots::default().targets(&entry, false, &guard);
    assert!(!targets.contains(&cleanup::Target::Folder(dir.clone())));
    let mut row = Usage {
        folders: vec![program(&entry, &guard).unwrap()],
        ..Default::default()
    };
    let mut visits = 0;
    row.measure(estimate::QUICK, &|| false, &mut |n| visits += n);
    assert_eq!(visits, 1);
    assert_eq!(row.folders[0].bytes(), Some(7));
    let mut other = fixture("Another", "", "", None, false);
    other.location = Some(dir.join("nested"));
    assert!(program(&entry, &Guard::new(std::iter::once(&other))).is_none());
    let mut stale = row.clone();
    stale.folders[0].stamp.as_mut().unwrap().identity.clear();
    stale.measure(estimate::SINGLE_APP, &|| false, &mut |_| {
        panic!("stale path")
    });
    assert_eq!(stale.folders[0].bytes(), None);
    let unsafe_names = [
        r"C:\Windows\Custom",
        r"C:\Users\Public",
        r"D:\Programs",
        r"C:\Users\Example",
        r"C:\Program Files\Common Files\Shared",
    ];
    for name in unsafe_names {
        entry.location = Some(PathBuf::from(name));
        assert!(program(&entry, &guard).is_none());
    }
    fs::remove_file(exe).unwrap();
    fs::remove_dir(dir).unwrap();
}

#[test]
fn cancellation_and_missing_registrations_never_publish_live_paths() {
    let (entry, guard) = fake_uninstaller(false);
    let all = vec![entry];
    let stop = Cell::new(false);
    assert!(!scan(&all, &[0], &|| stop.get(), |step| {
        if let Progress::Discovering(n) = step {
            assert_eq!(n, 1);
            stop.set(true);
        } else {
            panic!("unexpected work after cancellation")
        }
    }));
    drop(guard);
    let mut rows = Vec::new();
    assert!(scan(&all, &[0], &|| false, |step| {
        if let Progress::Ready(row) = step {
            rows.push(row)
        }
    }));
    assert_eq!(rows.len(), 1);
    assert!(rows[0].stale && rows[0].folders.is_empty());
}

#[test]
#[ignore = "reads local desktop registrations and counts logical sizes, prints aggregates only"]
fn desktop_space_coverage() {
    let entries: Vec<_> = registry::enumerate()
        .items
        .into_iter()
        .map(|i| i.data)
        .collect();
    let selected: Vec<_> = (0..entries.len())
        .filter(|&i| !entries[i].component)
        .collect();
    let mut rows = Vec::new();
    let start = Instant::now();
    let mut prepared = Duration::ZERO;
    assert!(scan(
        &entries,
        &selected,
        &|| start.elapsed() > Duration::from_secs(150),
        |step| match step {
            Progress::Discovering(_) => prepared = start.elapsed(),
            Progress::Measuring { index, .. } => assert!(!entries[index].component),
            Progress::Ready(row) => rows.push(row),
        }
    ));
    assert_eq!(rows.len(), selected.len());
    let mut seen = HashSet::new();
    let mut counted = 0;
    let mut incomplete = 0;
    let mut categories = [0; 3];
    for row in &rows {
        counted += usize::from(row.folders.iter().any(|f| f.bytes().is_some()));
        for f in &row.folders {
            if f.bytes().is_some() {
                assert!(seen.insert(&f.stamp.as_ref().unwrap().identity));
                assert!(
                    !Path::new(&f.path)
                        .iter()
                        .any(|p| p.to_str().is_some_and(cleanup::is_isolated))
                );
            } else if f.kind != Kind::Shared {
                incomplete += 1;
            }
            categories[f.kind as usize] += 1;
        }
    }
    let saved = Baseline::from_scan(crate::local::timestamp(), &entries, &rows);
    assert_eq!(saved.count(), seen.len());
    println!(
        "apps {counted}/{}, cross-drive {}, folders (program/data/shared) {categories:?}, incomplete {incomplete}, discovery {prepared:.2?}, elapsed {:.2?}",
        selected.len(),
        rows.iter().filter(|r| r.cross_drive()).count(),
        start.elapsed()
    );
}
