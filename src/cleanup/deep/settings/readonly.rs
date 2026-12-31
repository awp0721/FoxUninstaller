//! Explanations for settings that must stay in place. No capability to
//! isolate an item, and no user-specific value is included in the text.
use super::{Entry, KeyPath, Reader, X64, X86, literal};
use crate::registry;
use std::path::Path;

// A new field or an unreadable child invalidates the explanation. Only
// enumerate names here. In particular never request the content of Token.
fn schema(key: &Reader, fields: &[&str], children: &[&str]) -> bool {
    for (values, names) in [(true, fields), (false, children)] {
        let mut pending = names.to_vec();
        for index in 0..names.len() {
            let Ok(Some(name)) = key.name(index as u32, values) else {
                return false;
            };
            let Some(i) = pending.iter().position(|s| *s == name) else {
                return false;
            };
            pending.swap_remove(i);
        }
        if !key
            .name(names.len() as u32, values)
            .is_ok_and(|n| n.is_none())
        {
            return false;
        }
    }
    true
}

fn lower_hex(text: &str, size: usize) -> bool {
    text.len() == size && text.bytes().all(|b| matches!(b,b'0'..=b'9'|b'a'..=b'f'))
}

fn same_state(state: &Reader, id: &str, dir: &Path, hash: &str) -> bool {
    if !lower_hex(id, 32) || !lower_hex(hash, 64) || !schema(state, &[], &[id]) {
        return false;
    }
    let Ok(record) = state.child(id) else {
        return false;
    };
    schema(
        &record,
        &["InstallLocation", "PendingHash", "CurrentHash", "Token"],
        &[],
    ) && record
        .strict_string("InstallLocation")
        .is_ok_and(|s| literal(&s, dir))
        && ["PendingHash", "CurrentHash"]
            .iter()
            .all(|name| record.strict_string(name).is_ok_and(|s| s == hash))
}

pub(super) fn installer_state(app: &Entry, key: &KeyPath, reader: &Reader, state: &Reader) -> bool {
    if !key.user
        || key.view != X64
        || key.registration
        || key.path != r"Software\jgjs-rust"
        || !app.source.user
        || app.source.view != X64
        || app.name != "極光加速 Rust (x64)"
        || !schema(reader, &["LastInstallLocation"], &["InstallState"])
    {
        return false;
    }
    let Some(id) = app
        .source
        .key
        .strip_prefix("JGJS-Rust.")
        .filter(|v| lower_hex(v, 32))
    else {
        return false;
    };
    let Some(dir) = app.location.as_deref() else {
        return false;
    };
    let Ok(source) = Reader::open(
        true,
        X64,
        &format!(r"{}\{}", registry::ROOT, app.source.key),
    ) else {
        return false;
    };
    dir.file_name().is_some_and(|n| n == "jgjs-rust")
        && reader
            .strict_string("LastInstallLocation")
            .is_ok_and(|s| literal(&s, dir))
        && source
            .strict_string("InstallLocation")
            .is_ok_and(|s| literal(&s, dir))
        && source
            .strict_string("DisplayName")
            .is_ok_and(|s| s == app.name)
        && source
            .strict_string("DisplayVersion")
            .is_ok_and(|s| s == app.version)
        && source
            .strict_string("UninstallerSHA256")
            .is_ok_and(|hash| same_state(state, id, dir, &hash))
}

// Never short-circuit the general path-conflict checks for the mixed HKCU
// key. Only a path-free, childless machine record matches this layout.
pub(super) fn rad_layout(app: &Entry, key: &KeyPath, reader: &Reader) -> bool {
    !key.user
        && key.view == X86
        && !key.registration
        && key.path == r"Software\RAD Game Tools\RAD Video Tools"
        && !app.source.user
        && app.source.view == X86
        && app.source.key == "RADVideo"
        && app.name == "RAD Video Tools"
        && app.publisher == "RAD Game Tools, Inc."
        && schema(reader, &["X", "Y", "W", "H"], &[])
        && ["X", "Y"]
            .iter()
            .all(|n| matches!(reader.number(n), Ok(Some(_))))
        && ["W", "H"]
            .iter()
            .all(|n| matches!(reader.number(n), Ok(Some(1..=65_535))))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cleanup::{TestKey, test_settings_key};

    #[test]
    fn installer_state_requires_one_identifier_matching_paths_and_both_digests() {
        let (base, _key) = test_settings_key();
        let state = Reader::open(true, X64, &base).unwrap();
        let id = "a".repeat(32);
        let digest = "b".repeat(64);
        let dir = Path::new(r"E:\jgjs-rust");
        let path = format!(r"{base}\{id}");
        let _record = TestKey::create(
            path.clone(),
            &[
                ("CurrentHash", digest.clone()),
                ("PendingHash", digest.clone()),
                ("InstallLocation", dir.display().to_string()),
            ],
        );
        assert!(!same_state(&state, &id, dir, &digest));
        // Opaque binary fixture. No text decoding or token validation.
        crate::local::write(&path, "Token", b"opaque").unwrap();
        assert!(same_state(&state, &id, dir, &digest));
        assert!(!same_state(&state, &"c".repeat(32), dir, &digest));
        assert!(!same_state(
            &state,
            &id,
            Path::new(r"D:\jgjs-rust"),
            &digest
        ));
        assert!(!same_state(&state, &id, dir, &"b".repeat(63)));
        assert!(!same_state(&state, &id, dir, &"c".repeat(64)));
        let _extra = TestKey::create(format!(r"{base}\Other"), &[]);
        assert!(!same_state(&state, &id, dir, &digest));
    }

    #[test]
    fn mixed_preferences_do_not_match_the_layout_schema() {
        let (base, _key) = test_settings_key();
        let path = format!(r"{base}\Window");
        let _record = TestKey::create(
            path.clone(),
            &[
                ("W", "1".into()),
                ("X", "0".into()),
                ("H", "2".into()),
                ("Y", "0".into()),
            ],
        );
        let reader = Reader::open(true, X64, &path).unwrap();
        assert!(schema(&reader, &["X", "Y", "W", "H"], &[]));
        assert!(!schema(&reader, &["X", "Y", "W", "Path"], &[]));
        let _child = TestKey::create(format!(r"{path}\Other"), &[]);
        assert!(!schema(&reader, &["X", "Y", "W", "H"], &[]));
    }
}
