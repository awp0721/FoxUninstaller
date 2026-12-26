use super::*;
use crate::catalog::fixture;

fn sample() -> Entry {
    fixture("Harbor Studio 2.4 (x64)", "Northwind", "2.4", None, false)
}

#[test]
fn only_access_failures_offer_an_admin_retry() {
    for (code, denied, fallback) in [
        (ERROR_ACCESS_DENIED, true, false),
        (ERROR_PRIVILEGE_NOT_HELD, true, false),
        (ERROR_ELEVATION_REQUIRED, true, false),
        (ERROR_FILE_NOT_FOUND, false, true),
        (ERROR_PATH_NOT_FOUND, false, true),
        (ERROR_DIRECTORY, false, true),
        (ERROR_INVALID_DRIVE, false, false),
        (ERROR_NOT_READY, false, false),
        (ERROR_SHARING_VIOLATION, false, false),
        (ERROR_CANCELLED, false, false),
    ] {
        let path = r"D:\Apps\测试";
        let error = FolderError {
            path: path.into(),
            problem: io::Error::from_raw_os_error(code as i32).into(),
        };
        assert_eq!(error.access_denied(), denied, "{code}");
        assert_eq!(error.can_fallback(), fallback, "{code}");
        assert!(error.to_string().contains(path));
    }
}

#[test]
fn toolbar_only_considers_specific_registered_program_paths() {
    let mut app = sample();
    assert!(!has_folder_candidate(&app));
    app.icon = r#""D:\Apps\Harbor Studio\mail.exe",-5"#.into();
    assert!(has_folder_candidate(&app));
    app.component = true;
    assert!(!has_folder_candidate(&app));
    app.component = false;
    for icon in [
        r"D:\Other\mail.exe",
        r"D:\Windows\Harbor Studio\mail.exe",
        r"D:\ProgramData\Package Cache\Harbor Studio\update.exe",
        r"D:\Program Files\Common Files\Harbor Studio\mail.exe",
        r"D:\Temp\Harbor Studio\mail.exe",
        r"D:\Apps\Harbor Studio\..\mail.exe",
        r"\\host\apps\Harbor Studio\mail.exe",
        r"\\?\D:\Apps\Harbor Studio\mail.exe",
        r"D:\Apps\Harbor Studio\mail.exe:alternate.exe",
    ] {
        app.icon = icon.into();
        assert!(!has_folder_candidate(&app), "{icon}");
    }
    app.command = r#""D:\Apps\HarborStudio\Uninstall.exe" /remove"#.into();
    assert!(has_folder_candidate(&app));
    app.command = r#""D:\Apps\HarborStudio\cmd.exe" /c whatever"#.into();
    assert!(!has_folder_candidate(&app));
}

// Create only our own inert fixture files. No shell calls or actual programs.
#[test]
fn fallbacks_require_real_files_and_never_override_a_working_registration() {
    let root = std::env::current_dir()
        .unwrap()
        .join("target")
        .join(format!("folder-test-{}", std::process::id()));
    let a = root.join("Harbor Studio");
    let b = root.join("HarborStudio");
    let icon = a.join("Mail.exe");
    let uninstaller = b.join("Uninstall.exe");
    fs::create_dir(&root).unwrap();
    fs::create_dir(&a).unwrap();
    fs::create_dir(&b).unwrap();
    fs::write(&icon, b"file for folder test").unwrap();
    fs::write(&uninstaller, b"file for folder test").unwrap();

    let mut app = sample();
    app.icon = format!(r#""{}",-12"#, icon.display());
    assert_eq!(folder_fallback(&app), Some(a.clone()));
    app.location = Some(r"\\host\share\Harbor Studio".into());
    assert!(folder_fallback(&app).is_none());
    app.location = Some(root.clone());
    assert!(checked_directory(&root).is_ok());
    assert!(folder_fallback(&app).is_none());
    let missing = root.join("已移动");
    app.location = Some(missing.clone());
    let err = FolderError {
        problem: checked_directory(&missing).unwrap_err(),
        path: missing,
    };
    assert!(err.can_fallback() && !err.access_denied());
    assert!(err.to_string().contains("已移动"));
    assert_eq!(folder_fallback(&app), Some(a.clone()));
    app.command = format!(r#""{}" /remove"#, uninstaller.display());
    assert!(folder_fallback(&app).is_none());
    app.location = Some(icon.clone());
    assert!(matches!(
        checked_directory(&icon),
        Err(Problem::NotDirectory)
    ));
    app.icon.clear();
    app.name = "Different registration name".into();
    assert_eq!(folder_fallback(&app), Some(a.clone()));
    app.name = sample().name;
    app.location = None;
    assert_eq!(folder_fallback(&app), Some(b.clone()));
    fs::remove_file(uninstaller).unwrap();
    assert!(folder_fallback(&app).is_none());
    fs::remove_file(icon).unwrap();
    fs::remove_dir(&b).unwrap();
    fs::remove_dir(&a).unwrap();
    fs::remove_dir(root).unwrap();
}

#[test]
fn network_and_ambiguous_names_are_rejected_before_opening_any_files() {
    let path = Path::new(r"\\host\share\Harbor Studio");
    assert!(matches!(checked_directory(path), Err(Problem::NotLocal)));
    for path in [r"D:\Apps\Foo.exe.", r"D:\Apps\Foo \bar"] {
        assert!(matches!(
            check_drive(Path::new(path)),
            Err(Problem::UnsafePath)
        ));
    }
}
