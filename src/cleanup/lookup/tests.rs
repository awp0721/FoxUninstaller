use super::*;
use crate::catalog::{Item, fixture};

fn app(name: &str, path: &str) -> Entry {
    let mut e = fixture(name, "Vendor", "2.0", None, false);
    e.location = (!path.is_empty()).then(|| path.into());
    e
}

fn query(text: &str, apps: &[Entry]) -> Report {
    find(
        &path_from(text).unwrap(),
        apps,
        &Roots::default(),
        Ok(None),
        &|| false,
    )
}

#[test]
fn quoted_unicode_paths_keep_component_boundaries_and_distinct_owners() {
    let mut direct = app("Studio", r"D:\Apps\Studio");
    direct.icon = r#""D:\Apps\Studio\工具 箱\文件.dll",-2"#.into();
    let mut reference = app("Other", r"D:\OtherApp");
    reference.icon = direct.icon.clone();
    let apps = [
        app("Studio Plus", r"D:\Apps\Studio Plus"),
        app("Extension", r"D:\Apps\Studio\工具 箱"),
        direct,
        reference,
        app("Shared", r"D:\Apps\Studio"),
    ];
    let result = query(r#" "d:/APPS/Studio\\.\工具 箱/文件.dll" "#, &apps);
    let names: Vec<_> = result.hits.iter().map(|h| h.name.as_str()).collect();
    assert_eq!(names, ["Other", "Studio", "Extension", "Shared"]);
    assert_eq!(result.hits[0].kind(), Kind::File);
    assert_eq!(result.hits[1].evidence.len(), 2);
    assert_eq!(result.hits[2].kind(), Kind::Inside);
    let folder = query(r"D:\Apps\Studio\", &apps);
    assert_eq!(folder.hits.len(), 4);
    assert_eq!(folder.hits[0].kind(), Kind::Install);
    assert_eq!(folder.hits[3].kind(), Kind::Contains);
    assert!(query(r"D:\Apps\Studio2\six.exe", &apps).hits.is_empty());
}

#[test]
fn short_explicit_installation_folders_are_visible_but_never_expand_name_matching() {
    let apps = [
        app("Editor", r"D:\Apps\VS"),
        app("Shared", r"C:\Windows\System32\VS"),
        app("VS", ""),
    ];
    let report = query(r"D:\Apps\VS\bin\edit.exe", &apps);
    assert_eq!(report.hits.len(), 1);
    assert_eq!(report.hits[0].name, "Editor");
    assert!(
        query(r"C:\Windows\System32\VS\edit.exe", &apps)
            .hits
            .is_empty()
    );
    assert!(!rules::segment("VS"));
}

#[test]
fn rejects_unusable_queries_and_never_uses_arguments_or_windows_installer() {
    for raw in [
        "",
        "C:",
        r"C:\",
        r"\\server\file",
        r"C:relative",
        r"\\?\D:\Fox",
        r"C:\one\..\Fox",
        r"D:\App\x.dll:stream",
        r"D:\App\trailing.\file",
        "D:\\x\ny",
        "D:\\x\u{202e}y",
        r#""D:\Apps\Studio.exe" -arg"#,
        r"D:\Apps\.FOXUNDO-089\files",
    ] {
        assert!(path_from(raw).is_none(), "{raw}");
    }
    assert!(path_from(&format!("D:\\{}", "x".repeat(MAX_PATH_UNITS))).is_none());
    let mut first = app("Studio", "");
    first.command = r#""D:\Apps\Studio\remove.exe" /path "D:\Elsewhere\hidden.exe""#.into();
    let mut second = app("Blank", r"C:\Program Files");
    second.command = r"MsiExec.exe /x{12345678-ABCD-abcd-1234-1234567890AB}".into();
    let msi = command::plan(&second).unwrap().file;
    let apps = [first, second];
    assert_eq!(
        query(r"D:\Apps\Studio\remove.exe", &apps).hits[0].kind(),
        Kind::File
    );
    assert_eq!(
        query(r"D:\Apps\Studio\data\file.db", &apps).hits[0].kind(),
        Kind::Neighbor
    );
    for q in [
        msi.to_str().unwrap(),
        r"D:\Elsewhere\hidden.exe",
        r"C:\Program Files\Alien",
    ] {
        assert!(query(q, &apps).hits.is_empty(), "{q}");
    }
}

#[test]
fn only_known_roots_admit_exact_name_clues_and_components_stay_read_only() {
    let mut component = app("Runtime", r"D:\Vendor\Studio");
    component.component = true;
    let apps = [component, app("Studio 2.0 (x64)", "")];
    let roots = Roots {
        folders: vec![(r"D:\Vendor".into(), true)],
        ..Roots::default()
    };
    let check = |q| find(Path::new(q), &apps, &roots, Ok(None), &|| false);
    let r = check(r"D:\Vendor\Studio\settings.json");
    assert!(r.hits[0].current.is_none());
    assert_eq!(r.hits[1].kind(), Kind::Name);
    assert!(check(r"D:\Vendor\Studio Plus").hits.is_empty());
    assert!(check(r"D:\Random\Studio").hits.is_empty());
    assert_eq!(check(r"D:\Vendor\Vendor\Studio").hits[0].kind(), Kind::Name);
}

#[test]
fn history_is_only_a_clue_even_if_a_namesake_or_same_registration_has_moved() {
    let old = app("Studio", r"D:\Apps\Studio");
    let snapshot = compare::Snapshot::capture(&[Item::new(old.clone())]);
    let run = |apps: &[Entry]| {
        find(
            Path::new(r"D:\Apps\Studio\file.exe"),
            apps,
            &Roots::default(),
            Ok(Some(snapshot.clone())),
            &|| false,
        )
    };
    let r = run(&[]);
    assert_eq!(r.hits[0].kind(), Kind::Previous);
    assert!(r.hits[0].current.is_none());
    let mut fresh = old.clone();
    fresh.source.key = "STUDIO".to_owned();
    fresh.location = Some("d:/apps/STUDIO/".into());
    assert_eq!(run(&[fresh]).hits.len(), 1);
    let mut namesake = old;
    namesake.source.user = true;
    let r = run(&[app("Studio", r"D:\New\Studio"), namesake]);
    assert_eq!(r.hits.len(), 2);
    assert!(r.hits[0].current.as_ref().unwrap().user);
    assert!(r.hits[1].current.is_none());
    let r = find(
        Path::new(r"D:\Apps\Studio"),
        &[app("Other", r"D:\Apps\Studio")],
        &Roots::default(),
        Err("bad".into()),
        &|| false,
    );
    assert!(r.baseline.is_err());
    assert_eq!(r.hits.len(), 1);
}

#[test]
fn receipt_paths_are_scoped_to_folder_rows_and_one_result_per_operation() {
    use receipts::{Line, Receipt, State};
    let mut r = Receipt::new(receipts::Kind::Batch, "Studio", 2);
    let line = |state, label: &str, path: &str| Line {
        state,
        label: format!("{label}   ·   Studio"),
        detail: format!("{path}\n说明"),
        link: None,
    };
    r.lines = vec![
        line(State::Kept, "关联目录", r"D:\Apps\Studio"),
        line(State::Restored, "安装目录", r"D:\Apps\Studio\Photos"),
        line(State::Skipped, "目录重叠", r"D:\Apps\Studio Plus"),
        line(State::Skipped, "软件设置", r"D:\Apps\Studio"),
        line(State::Skipped, "关联目录", "无法读取\nD:\\Apps\\Studio"),
        line(State::Failed, "安装目录", r"D:\Apps\Other\..\Studio"),
        line(State::Info, "安装目录", r"D:\Apps\Studio"),
        line(State::Purged, "关联目录", r"D:\Apps\Studio"),
        line(State::Skipped, "安装目录", r"\\host\Apps\Studio"),
        line(State::Kept, "关联目录", r"D:\Photos"),
        line(State::Restored, "关联目录", r"C:\Users\Example\Photos"),
        line(State::Restored, "关联目录", r"C:\Users\Public\Studio"),
    ];
    let check = |path: &str| receipt_matches(Path::new(path), vec![r.clone()], &|| false);
    let hits = check(r"d:\APPS\studio\Photos\Album.db");
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].lines, [0, 1, 7]);
    assert_eq!(hits[0].receipt, r);
    assert_eq!(check(r"D:\Apps\Studio")[0].lines, [0, 7]);
    assert_eq!(check(r"D:\Apps\Studio Plus")[0].lines, [2]);
    assert!(check(r"D:\Apps").is_empty());
    assert!(check(r"D:\Apps\Studio2").is_empty());
    assert!(check(r"D:\Photos\Album.db").is_empty());
    assert!(check(r"C:\Users\Example\Photos\Album.db").is_empty());
    assert!(check(r"C:\Users\Public\Studio\Album.db").is_empty());
    assert!(receipt_matches(Path::new(r"D:\Apps\Studio"), vec![r], &|| true).is_empty());
}

#[test]
fn cancelled_lookup_stops_before_walking_the_catalog() {
    let apps = [app("Studio", r"D:\Apps\Studio")];
    let snapshot = compare::Snapshot::capture(&[Item::new(app("Old", r"D:\Apps\Studio"))]);
    let r = find(
        Path::new(r"D:\Apps\Studio"),
        &apps,
        &Roots::default(),
        Ok(Some(snapshot)),
        &|| true,
    );
    assert!(r.hits.is_empty());
}

#[test]
#[ignore = "Read-only local coverage check, never prints actual names or paths"]
fn desktop_lookup_coverage() {
    let scan = crate::registry::enumerate();
    let apps: Vec<_> = scan.items.into_iter().map(|i| i.data).collect();
    let entries: Vec<_> = apps.iter().filter(|e| !e.component).collect();
    let mut cases = 0;
    let mut found = 0;
    let mut excluded = std::collections::BTreeMap::new();
    let roots = Roots::system();
    let start = std::time::Instant::now();
    for entry in &entries {
        let Some(path) = entry.location.as_deref() else {
            continue;
        };
        cases += 1;
        if find(path, &apps, &roots, Ok(None), &|| false)
            .hits
            .iter()
            .any(|h| h.current.as_ref() == Some(&entry.source))
        {
            found += 1;
        } else {
            let dir = rules::reference_path(path);
            let leaf = dir.rsplit('\\').next().unwrap_or("");
            let why = if path.file_name().is_none() {
                "drive root"
            } else if dir.split('\\').any(|s| {
                matches!(
                    s,
                    "windows"
                        | "windowsapps"
                        | "common files"
                        | "package cache"
                        | "system32"
                        | "public"
                )
            }) {
                "system/shared"
            } else if leaf.starts_with('.') {
                "dot folder"
            } else if leaf.contains('~') {
                "short alias"
            } else if rules::compact(leaf).len() <= 2 {
                "short name"
            } else if !rules::segment(leaf) {
                "generic name"
            } else {
                "other"
            };
            *excluded.entry(why).or_insert(0) += 1;
        }
    }
    println!(
        "{} apps / {found} of {cases} registered locations / {excluded:?} / {:?} total",
        entries.len(),
        start.elapsed()
    );
}
