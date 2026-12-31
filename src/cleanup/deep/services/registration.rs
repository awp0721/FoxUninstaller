//! Cross-check the active control set against the SCM, without ever writing it.
use super::{CHANGED, Review, Stamp, UNKNOWN, Unit, scm::Config};
use crate::cleanup::keys::Reader;
use std::{
    collections::BTreeMap,
    time::{Duration, Instant},
};
use windows_sys::Win32::System::Registry::{
    KEY_WOW64_64KEY as X64, REG_BINARY, REG_DWORD, REG_EXPAND_SZ, REG_MULTI_SZ, REG_SZ,
};

const EXTRA: &str = "包含触发器、设备绑定、依赖项或其他附加配置，已保护。";
const FILTER: &str = "存在设备过滤器引用或无法排除这类引用，已保护。";

pub(super) fn control_set() -> Review<Reader> {
    let n = Reader::open(false, X64, r"SYSTEM\Select")
        .and_then(|k| k.number("Current"))
        .map_err(|_| UNKNOWN)?
        .filter(|n| (1..=999).contains(n))
        .ok_or(UNKNOWN)?;
    Reader::open(false, X64, &format!(r"SYSTEM\ControlSet{n:03}")).map_err(|_| UNKNOWN)
}

pub(super) fn inspect(unit: &Unit, config: &Config) -> Review<Stamp> {
    let root = control_set()?;
    let key = root
        .child("Services")
        .and_then(|k| k.child(&unit.name))
        .map_err(|_| UNKNOWN)?;
    let stamp = check(&key, unit, config)?;
    if unit.driver() {
        // Class filters and per-device filters need not be the associated
        // device service. Include disconnected devices; never load a driver.
        check_filters(&root, &unit.name)?;
    }
    Ok(stamp)
}

pub(super) fn check_filters(root: &Reader, name: &str) -> Review<()> {
    let deadline = Instant::now() + Duration::from_secs(2);
    let classes = root
        .child("Control")
        .and_then(|k| k.child("Class"))
        .map_err(|_| FILTER)?;
    let devices = root.child("Enum").map_err(|_| FILTER)?;
    filters(&classes, 1, name, deadline)?;
    filters(&devices, 3, name, deadline)
}

pub(super) fn filter_list(raw: &(u32, Vec<u8>), service: &str) -> Review<()> {
    let (ty, bytes) = raw;
    if *ty != REG_MULTI_SZ || bytes.len() % 2 != 0 || !bytes.ends_with(&[0; 4]) {
        return Err(FILTER);
    }
    let words: Vec<_> = bytes
        .as_chunks::<2>()
        .0
        .iter()
        .map(|w| u16::from_le_bytes(*w))
        .collect();
    let names = String::from_utf16(&words).map_err(|_| FILTER)?;
    let names = names.trim_end_matches('\0');
    let service = service.to_lowercase();
    for part in names.split('\0') {
        if !names.is_empty() && (part.trim().is_empty() || part.trim().to_lowercase() == service) {
            return Err(FILTER);
        }
    }
    Ok(())
}

fn filters(dir: &Reader, levels: u8, service: &str, deadline: Instant) -> Review<()> {
    for index in 0..16384 {
        if Instant::now() >= deadline {
            return Err(FILTER);
        }
        let Some(name) = dir.name(index, false).map_err(|_| FILTER)? else {
            return Ok(());
        };
        let key = dir.child(&name).map_err(|_| FILTER)?;
        if levels > 1 {
            filters(&key, levels - 1, service, deadline)?;
        } else {
            for field in ["UpperFilters", "LowerFilters"] {
                if let Some(data) = key.raw(field).map_err(|_| FILTER)? {
                    filter_list(&data, service)?;
                }
            }
        }
    }
    Err(FILTER)
}

type Values = BTreeMap<String, (u32, Vec<u8>)>;

fn string(values: &Values, name: &str) -> Review<String> {
    let (ty, raw) = values.get(name).ok_or(UNKNOWN)?;
    if !matches!(*ty, REG_SZ | REG_EXPAND_SZ) {
        return Err(UNKNOWN);
    }
    // Never expand a variable into a path that merely looks like the target.
    let text = crate::registry::decode_text(REG_SZ, raw).ok_or(UNKNOWN)?;
    if text.contains('%') || raw.len() != (text.encode_utf16().count() + 1) * 2 {
        return Err(UNKNOWN);
    }
    Ok(text)
}

fn number(values: &Values, name: &str) -> Review<u32> {
    let (REG_DWORD, raw) = values.get(name).ok_or(UNKNOWN)? else {
        return Err(UNKNOWN);
    };
    Ok(u32::from_le_bytes(
        raw.as_slice().try_into().map_err(|_| UNKNOWN)?,
    ))
}

pub(super) fn check(key: &Reader, unit: &Unit, config: &Config) -> Review<Stamp> {
    let mut values = Values::new();
    for i in 0..=8 {
        let Some(name) = key.name(i, true).map_err(|_| UNKNOWN)? else {
            break;
        };
        let id = name.to_ascii_lowercase();
        if !matches!(
            id.as_str(),
            "start"
                | "type"
                | "imagepath"
                | "displayname"
                | "errorcontrol"
                | "objectname"
                | "description"
                | "delayedautostart"
        ) {
            return Err(EXTRA);
        }
        if values
            .insert(id, key.raw(&name).map_err(|_| UNKNOWN)?.ok_or(UNKNOWN)?)
            .is_some()
        {
            return Err(UNKNOWN);
        }
    }
    if let Some(name) = key.name(0, false).map_err(|_| UNKNOWN)? {
        if !name.eq_ignore_ascii_case("security")
            || key.name(1, false).map_err(|_| UNKNOWN)?.is_some()
        {
            return Err(EXTRA);
        }
        let security = key.child(&name).map_err(|_| UNKNOWN)?;
        if security.name(0, false).map_err(|_| UNKNOWN)?.is_some()
            || security.name(1, true).map_err(|_| UNKNOWN)?.is_some()
        {
            return Err(EXTRA);
        }
        let Some((REG_BINARY, raw)) = security.raw("Security").map_err(|_| UNKNOWN)? else {
            return Err(UNKNOWN);
        };
        values.insert("security".into(), (REG_BINARY, raw));
    }
    if number(&values, "start")? != config.start
        || number(&values, "type")? != config.kind
        || number(&values, "errorcontrol")? != config.error
        || string(&values, "imagepath")? != config.image
        || string(&values, "displayname")? != config.display
        || values.contains_key("delayedautostart") && number(&values, "delayedautostart")? != 0
        || values.contains_key("description") && super::reserved(&string(&values, "description")?)
        || if unit.driver() {
            values.contains_key("objectname")
        } else {
            !string(&values, "objectname")?.eq_ignore_ascii_case(&config.account)
        }
    {
        return Err(CHANGED);
    }

    // The only mutable field is checked explicitly on each side of the write.
    // Frame all other raw values (including types and ACL) in a stable order.
    values.remove("start");
    let mut bytes = format!("{}\n{}\n", unit.name, unit.image.display()).into_bytes();
    for (name, (ty, data)) in values {
        bytes.extend_from_slice(name.as_bytes());
        bytes.push(0);
        bytes.extend_from_slice(&ty.to_le_bytes());
        bytes.extend_from_slice(&(data.len() as u32).to_le_bytes());
        bytes.extend_from_slice(&data);
    }
    Ok(Stamp {
        identity: crate::local::sha256(&bytes).map_err(|_| UNKNOWN)?,
        revision: 0,
    })
}
