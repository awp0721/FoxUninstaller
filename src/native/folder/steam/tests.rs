use super::*;
use crate::catalog::fixture;

fn registration(root: &Path) -> Entry {
    let mut game = fixture("Example", "Studio", "1", None, false);
    game.source.key = "Steam App 1234".into();
    game.location = Some(root.join(r"steamapps\common\OldFolder"));
    game.command = format!(
        r#""{}" steam://uninstall/1234"#,
        root.join("steam.exe").display()
    );
    game
}

#[test]
fn only_matching_game_ids_and_a_steam_command_qualify() {
    let mut game = registration(Path::new(r"D:\My Games\Steam"));
    assert!(is_steam_game(&game));
    game.source.key = "Steam App 1235".into();
    assert!(!is_steam_game(&game));
    game.source.key = "Steam App 1234".into();
    game.command = r#""D:\Fake\other.exe" steam://uninstall/1234"#.into();
    assert!(!is_steam_game(&game));
    game.command = r#""D:\Fake\steam.exe" steam://uninstall/1234 more"#.into();
    assert!(!is_steam_game(&game));
}

#[test]
fn a_moved_game_needs_a_single_matching_local_manifest_and_real_directory() {
    let root = std::env::current_dir()
        .unwrap()
        .join("target")
        .join(format!("fox-steam-{}", std::process::id()));
    let first = root.join("Steam");
    let second = root.join("第二个库");
    let apps = second.join("steamapps");
    let index = first.join(r"steamapps\libraryfolders.vdf");
    let acf = apps.join("appmanifest_1234.acf");
    let old = first.join(r"steamapps\common\Actual");
    let old_acf = first.join(r"steamapps\appmanifest_1234.acf");
    let actual = apps.join(r"common\Actual");
    fs::create_dir(&root).unwrap();
    fs::create_dir_all(&actual).unwrap();
    fs::create_dir_all(&old).unwrap();
    let game = registration(&first);
    fs::write(
        &index,
        format!(
            r#""libraryfolders" {{ "0" {{ "path" {:?} }} "1" {{ "path" {:?} }} }}"#,
            first, second
        ),
    )
    .unwrap();
    let manifest = |dir: &str| {
        format!(r#""AppState" {{ "appid" "1234" "StateFlags" "4" "installdir" {dir:?} }}"#)
    };
    for bad in [
        "../Actual",
        r"..\Actual",
        r"C:\Windows",
        "..",
        ".",
        "missing",
        "Actual.",
    ] {
        fs::write(&acf, manifest(bad)).unwrap();
        assert_eq!(steam_install(&game), None);
    }
    fs::write(&acf, manifest("Actual")).unwrap();
    assert_eq!(steam_install(&game), Some(actual.clone()));
    let lookup = || {
        cleanup::lookup::sample(
            &actual.to_string_lossy(),
            std::slice::from_ref(&game),
            crate::compare::Snapshot {
                time: "2026-12-25 12:45:00".into(),
                apps: Vec::new(),
            },
        )
    };
    let report = lookup();
    assert_eq!(report.hits.len(), 1);
    assert_eq!(report.hits[0].current.as_ref(), Some(&game.source));
    assert!(report.hits[0].evidence[0].reason.contains("Steam"));
    fs::write(&old_acf, manifest("Actual")).unwrap();
    assert_eq!(steam_install(&game), None);
    assert!(lookup().hits.is_empty());
    for file in [&index, &acf, &old_acf] {
        fs::remove_file(file).unwrap();
    }
    for dir in [&actual, &old] {
        fs::remove_dir(dir).unwrap();
        fs::remove_dir(dir.parent().unwrap()).unwrap();
        fs::remove_dir(dir.parent().unwrap().parent().unwrap()).unwrap();
    }
    fs::remove_dir(first).unwrap();
    fs::remove_dir(second).unwrap();
    fs::remove_dir(root).unwrap();
}

#[test]
#[ignore = "Requires a local Steam game via FOX_TEST_STEAM_ID and FOX_TEST_STEAM_DIR. Read-only."]
fn verify_local_game_folder_and_preview_without_launching_anything() {
    let id: u32 = std::env::var("FOX_TEST_STEAM_ID").unwrap().parse().unwrap();
    let expected = PathBuf::from(std::env::var_os("FOX_TEST_STEAM_DIR").unwrap());
    let key = format!("Steam App {id}");
    let entries: Vec<_> = crate::registry::enumerate()
        .items
        .into_iter()
        .map(|i| i.data)
        .collect();
    let index = entries.iter().position(|e| e.source.key == key).unwrap();
    let app = &entries[index];
    assert!(super::super::has_folder_candidate(app));
    let folder = steam_install(app).expect("verified Steam library");
    assert!(
        folder
            .as_os_str()
            .eq_ignore_ascii_case(expected.as_os_str())
    );
    assert!(checked_directory(&folder).is_ok());
    let preview = cleanup::preview(app, &entries, &|| false).unwrap();
    assert!(!preview.stale);
    let selected = &preview.paths[preview.install_index.expect("preview must follow the game")];
    assert!(
        Path::new(&selected.path)
            .as_os_str()
            .eq_ignore_ascii_case(folder.as_os_str())
    );
    if app.location.as_deref() != Some(&folder) {
        assert!(matches!(selected.policy, cleanup::PathPolicy::ReadOnly));
    }
    let start = std::time::Instant::now();
    let mut usage = None;
    let mut previous = 0;
    assert!(cleanup::space::scan(
        &entries,
        &[index],
        &|| false,
        |step| {
            match step {
                cleanup::space::Progress::Measuring { index: i, visited } => {
                    assert_eq!(index, i);
                    assert!(visited >= previous);
                    previous = visited;
                }
                cleanup::space::Progress::Ready(row) => usage = Some(row),
                cleanup::space::Progress::Discovering(_) => {}
            }
        }
    ));
    let elapsed = start.elapsed();
    let usage = usage.expect("expected the selected Steam game");
    assert_eq!(usage.index, index);
    assert!(!usage.stale);
    let program = usage
        .folders
        .iter()
        .find(|f| f.kind == cleanup::space::Kind::Program)
        .expect("the ledger must follow the current game library");
    assert!(
        Path::new(&program.path)
            .as_os_str()
            .eq_ignore_ascii_case(folder.as_os_str())
    );
    let report = cleanup::lookup::sample(
        &program.path,
        &entries,
        crate::compare::Snapshot {
            time: crate::local::timestamp(),
            apps: Vec::new(),
        },
    );
    assert!(report.hits.iter().any(|hit| {
        hit.current.as_ref() == Some(&app.source)
            && hit
                .evidence
                .iter()
                .any(|e| e.kind == cleanup::lookup::Kind::Install)
    }));
    let status = if program.bytes().is_some() {
        "complete"
    } else {
        program.reason.lines().next().unwrap_or("incomplete")
    };
    println!(
        "Steam App {id}: manifest, preview, ledger and reverse lookup match; size: {status} ({elapsed:.2?}), last progress {previous} entries"
    );
}

#[test]
#[ignore = "Read-only inventory of local Steam installations. Prints counts only."]
fn local_steam_folder_coverage() {
    let (mut total, mut resolved, mut missing, mut corrected) = (0, 0, 0, 0);
    for entry in crate::registry::enumerate()
        .items
        .into_iter()
        .map(|i| i.data)
    {
        if !is_steam_game(&entry) {
            continue;
        }
        total += 1;
        let stale = entry
            .location
            .as_deref()
            .is_none_or(|p| checked_directory(p).is_err());
        missing += i32::from(stale);
        if steam_install(&entry).is_some() {
            resolved += 1;
            corrected += i32::from(stale);
        }
    }
    println!(
        "Steam registrations: {total}, verified manifests: {resolved}, invalid registered locations: {missing}, corrected: {corrected}"
    );
}
