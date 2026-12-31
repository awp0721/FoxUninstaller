//! Read-only corroboration for Spotify's desktop Run value. The recovery
//! format does not bind both signed files, so this never authorizes a write.
use super::{Entry, Guard, Reader, rules, verified};
use crate::cleanup::{
    files::{product, signer},
    keys::{RUN, RunValue},
};
use std::path::Path;
use windows_sys::Win32::{
    System::Registry::KEY_WOW64_64KEY as X64, UI::Shell::FOLDERID_RoamingAppData,
};

pub(super) fn signed(app: &Entry, value: &RunValue, text: &str, guard: &Guard) -> bool {
    if !value.user || value.view != X64 || value.name != "Spotify" || app.name != "Spotify" {
        return false;
    }
    check(app, value, text, guard).is_some()
}

fn check(app: &Entry, value: &RunValue, text: &str, guard: &Guard) -> Option<()> {
    let home = rules::known(&FOLDERID_RoamingAppData)?.join("Spotify");
    if !layout(app, text, &home) || !verified::single_source(app) {
        return None;
    }
    let main = verified::launch_path(&app.icon)?;
    let uninstall = crate::command::plan(app).ok()?.file;
    if !verified::Program::identify(app, guard)?.owns_launch(&value.name, &main) {
        return None;
    }

    // Keep the same images open across version-resource and trust checks.
    let a = product::pin_image(&main)?;
    let b = product::pin_image(&uninstall)?;
    if a.id == "missing"
        || b.id == "missing"
        || !versions(
            &app.version,
            &product::read(&main)?,
            &product::read(&uninstall)?,
        )
        || !signer::same_publisher(&main, &uninstall, &app.publisher)
        || !crate::registry::unchanged(app)
    {
        return None;
    }

    // Re-read literal REG_SZ values. Expanded, trimmed or stale strings
    // from the display catalog are insufficient even for this explanation.
    let key = Reader::open(true, X64, &format!(r"{}\Spotify", crate::registry::ROOT)).ok()?;
    for (field, expected) in [
        ("DisplayName", app.name.as_str()),
        ("Publisher", &app.publisher),
        ("DisplayVersion", &app.version),
        ("InstallLocation", home.to_str()?),
        ("DisplayIcon", &app.icon),
        ("UninstallString", &app.command),
    ] {
        if key.strict_string(field).ok()? != expected {
            return None;
        }
    }
    let run = Reader::open(true, X64, RUN).ok()?;
    (run.strict_string(&value.name).ok()? == text).then_some(())
}

fn layout(app: &Entry, text: &str, home: &Path) -> bool {
    let Some(dir) = home.to_str() else {
        return false;
    };
    app.source.user
        && app.source.view == X64
        && app.source.key == "Spotify"
        && app.name == "Spotify"
        && app.publisher == "Spotify AB"
        && rules::supports_force(app)
        && app.location.as_deref() == Some(home)
        && app.icon == format!(r"{dir}\Spotify.exe")
        && app.command == format!(r#""{dir}\uninstall.exe""#)
        && text.encode_utf16().count() <= 260
        && text == format!(r#""{dir}\Spotify.exe" --autostart --minimized"#)
}

fn versions(display: &str, main: &product::Product, remover: &product::Product) -> bool {
    let Some((number, build)) = display.split_once(".g") else {
        return false;
    };
    // These are distinct, literal resource and certificate identities. Never
    // normalize company suffixes or infer a publisher from the product name.
    number.split('.').count() == 4
        && number
            .split('.')
            .all(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()))
        && build.len() == 12
        && build
            .bytes()
            .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
        && main.version == number
        && remover.version == number
        && main.name == "Spotify"
        && remover.name == "Spotify"
        && main.company == "Spotify Ltd"
        && remover.company == "Spotify Ltd"
        && main.original == "Spotify.exe"
        && remover.original == "uninstall.exe"
        && main.description == "Spotify"
        && remover.description == "Spotify Uninstaller"
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_exact_current_user_layout_can_explain_the_two_switches() {
        let dir = Path::new(r"D:\User\AppData\Roaming\Spotify");
        let mut app = crate::catalog::fixture("Spotify", "Spotify AB", "", None, true);
        app.source.view = X64;
        app.location = Some(dir.to_owned());
        app.icon = dir.join("Spotify.exe").display().to_string();
        app.command = format!(r#""{}\uninstall.exe""#, dir.display());
        let run = format!(r#""{}" --autostart --minimized"#, app.icon);
        assert!(layout(&app, &run, dir));
        assert!(verified::run_program(&run).is_none());
        for wrong in [
            format!("{run} --other"),
            run.replace("--minimized", "--startup"),
            run.replace("Spotify.exe", "Launcher.exe"),
            run.replace("--autostart --minimized", "--minimized --autostart"),
        ] {
            assert!(!layout(&app, &wrong, dir));
        }
        app.publisher = "Spotify Ltd".into();
        assert!(!layout(&app, &run, dir));
        app.publisher = "Spotify AB".into();
        app.source.user = false;
        assert!(!layout(&app, &run, dir));
    }

    #[test]
    fn both_product_versions_and_the_exact_build_syntax_must_match() {
        let main = product::Product {
            company: "Spotify Ltd".into(),
            name: "Spotify".into(),
            description: "Spotify".into(),
            original: "Spotify.exe".into(),
            version: "1.2.3.4".into(),
        };
        let mut remover = product::Product {
            company: main.company.clone(),
            name: main.name.clone(),
            description: "Spotify Uninstaller".into(),
            original: "uninstall.exe".into(),
            version: main.version.clone(),
        };
        let display = "1.2.3.4.g123456abcdef";
        assert!(versions(display, &main, &remover));
        assert!(!versions("1.2.3.4.g123", &main, &remover));
        assert!(!versions("1.2.3.40.g123456abcdef", &main, &remover));
        remover.version = "1.2.3.5".into();
        assert!(!versions(display, &main, &remover));
    }
}
