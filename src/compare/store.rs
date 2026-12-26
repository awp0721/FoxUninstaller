//! One explicitly saved baseline per Windows user. Only display fields and
//! registration identities enter the versioned record, never launch commands.
use super::{App, Snapshot};
use crate::local::{self, KEY, valid_time};
use crate::{
    catalog::{Source, display_date},
    command,
};
use std::collections::HashSet;
use windows_sys::Win32::System::Registry::{KEY_WOW64_32KEY, KEY_WOW64_64KEY};

const VALUE: &str = "InstallSnapshot";
const FORMAT: &str = "FoxUninstaller/InstallSnapshot/1";
const LIMIT: usize = 1024 * 1024;
const INVALID: &str = "安装对比记录格式无效，请重新记录。";
const TOO_LARGE: &str = "安装对比记录超过 1 MiB，未写入。";

fn protect_snapshot(bytes: Vec<u8>, seal: bool) -> std::io::Result<Vec<u8>> {
    crate::local::protect(bytes, seal, LIMIT as u64)
}

fn validate(snapshot: &Snapshot) -> Result<(), String> {
    if !valid_time(&snapshot.time) {
        return Err(INVALID.into());
    }
    let mut seen = HashSet::new();
    let mut remaining = LIMIT;
    for app in &snapshot.apps {
        let Source { user, view, key } = &app.source;
        for field in [
            key,
            &app.name,
            &app.publisher,
            &app.version,
            &app.date,
            &app.location,
        ] {
            remaining = remaining.checked_sub(field.len()).ok_or(TOO_LARGE)?;
            if field.contains('\0') {
                return Err(INVALID.into());
            }
        }
        if !matches!(*view, KEY_WOW64_32KEY | KEY_WOW64_64KEY)
            || key.is_empty()
            || key.contains('\\')
            || key.encode_utf16().count() > 255
            || !seen.insert((*user, *view, key.to_lowercase()))
            || app.name.trim().is_empty()
            || (!app.date.is_empty() && display_date(&app.date) != app.date)
            || (!app.location.is_empty() && command::local_path(&app.location).is_none())
        {
            return Err(INVALID.into());
        }
    }
    Ok(())
}

fn encode(snapshot: &Snapshot) -> Result<Vec<u8>, String> {
    validate(snapshot)?;
    let apps: Vec<_> = snapshot
        .apps
        .iter()
        .map(|a| {
            (
                a.source.user,
                a.source.view,
                &a.source.key,
                &a.name,
                &a.publisher,
                &a.version,
                a.kib,
                &a.date,
                &a.location,
            )
        })
        .collect();
    let raw = serde_json::to_vec(&(FORMAT, &snapshot.time, apps)).map_err(|_| INVALID)?;
    if raw.len() > LIMIT {
        return Err(TOO_LARGE.into());
    }
    let bytes = protect_snapshot(raw, true).map_err(|_| "无法保护安装对比记录，未写入。")?;
    if bytes.is_empty() || bytes.len() > LIMIT {
        return Err(TOO_LARGE.into());
    }
    Ok(bytes)
}

fn decode(bytes: Vec<u8>) -> Result<Snapshot, String> {
    if bytes.is_empty() || bytes.len() > LIMIT {
        return Err(INVALID.into());
    }
    let raw = protect_snapshot(bytes, false)
        .map_err(|_| "无法打开安装对比记录，可能已损坏或不属于当前 Windows 用户。")?;
    type Row = (
        bool,
        u32,
        String,
        String,
        String,
        String,
        Option<u64>,
        String,
        String,
    );
    let (format, time, rows): (String, String, Vec<Row>) =
        serde_json::from_slice(&raw).map_err(|_| INVALID)?;
    if format != FORMAT {
        return Err(INVALID.into());
    }
    let apps = rows
        .into_iter()
        .map(
            |(user, view, key, name, publisher, version, kib, date, location)| App {
                source: Source { user, view, key },
                name,
                publisher,
                version,
                kib,
                date,
                location,
            },
        )
        .collect();
    let snapshot = Snapshot { time, apps };
    validate(&snapshot)?;
    Ok(snapshot)
}

pub fn load() -> Result<Option<Snapshot>, String> {
    load_at(KEY)
}

fn load_at(key: &str) -> Result<Option<Snapshot>, String> {
    local::read(key, VALUE, LIMIT)
        .map_err(|e| format!("无法读取安装对比记录。{e}"))?
        .map(decode)
        .transpose()
}

pub fn save(snapshot: &Snapshot) -> Result<(), String> {
    save_at(KEY, snapshot)
}

fn save_at(key: &str, snapshot: &Snapshot) -> Result<(), String> {
    local::write(key, VALUE, &encode(snapshot)?).map_err(|e| format!("无法保存安装对比记录。{e}"))
}

pub fn clear() -> Result<(), String> {
    clear_at(KEY)
}

fn clear_at(key: &str) -> Result<(), String> {
    local::clear(key, VALUE).map_err(|e| format!("无法清除安装对比记录。{e}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn example() -> Snapshot {
        Snapshot {
            time: "2026-12-26 17:21:08".into(),
            apps: vec![App {
                source: Source {
                    user: true,
                    view: KEY_WOW64_64KEY,
                    key: "Sample.editor".into(),
                },
                name: "编辑器 \"Fox\"".into(),
                publisher: "Example".into(),
                version: "1.0".into(),
                kib: None,
                date: "2024-02-29".into(),
                location: r"D:\工具 箱\Editor".into(),
            }],
        }
    }

    #[test]
    fn save_replace_and_clear_only_the_fixture_value() {
        let (key, _guard) = crate::cleanup::test_settings_key();
        assert!(load_at(&key).unwrap().is_none());
        let mut data = example();
        save_at(&key, &data).unwrap();
        assert_eq!(load_at(&key).unwrap().as_ref(), Some(&data));
        let mut invalid = data.clone();
        invalid.time.clear();
        assert!(save_at(&key, &invalid).is_err());
        assert_eq!(load_at(&key).unwrap().as_ref(), Some(&data));
        data.apps[0].version = "2.0".into();
        save_at(&key, &data).unwrap();
        assert_eq!(load_at(&key).unwrap(), Some(data));
        clear_at(&key).unwrap();
        assert!(load_at(&key).unwrap().is_none());
    }

    #[test]
    #[ignore = "checks desktop snapshot compatibility in memory, with no persisted record"]
    fn desktop_snapshot_compatibility() {
        let scan = crate::registry::enumerate();
        let data = Snapshot::capture(&scan.items);
        let bytes = encode(&data).unwrap();
        println!(
            "{} desktop registrations, {} unreadable, {} protected bytes",
            data.apps.len(),
            scan.skipped,
            bytes.len()
        );
        assert!(decode(bytes).unwrap() == data);
    }

    #[test]
    fn protected_snapshot_round_trip_and_damage() {
        let mut data = example();
        let mut machine = data.apps[0].clone();
        machine.source.user = false;
        machine.kib = Some(u64::MAX);
        data.apps.push(machine);
        let mut bytes = encode(&data).unwrap();
        assert_eq!(decode(bytes.clone()).unwrap(), data);
        bytes.pop();
        assert!(decode(bytes).is_err());
        let foreign =
            protect_snapshot(br#"["Other","2026-12-26 17:21:08",[]]"#.to_vec(), true).unwrap();
        assert!(decode(foreign).is_err());
    }

    #[test]
    fn invalid_or_ambiguous_baselines_are_rejected_before_writing() {
        let mut data = example();
        let mut duplicate = data.apps[0].clone();
        duplicate.source.key.make_ascii_uppercase();
        data.apps.push(duplicate);
        assert!(encode(&data).is_err());
        data.apps.pop();
        data.time = "2026-02-29 12:71:00".into();
        assert!(encode(&data).is_err());
        let mut large = example();
        large.apps[0].publisher = "x".repeat(LIMIT + 1);
        assert!(encode(&large).is_err());
        assert!(decode(vec![0; LIMIT + 1]).is_err());
    }
}
