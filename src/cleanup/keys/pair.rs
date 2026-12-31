//! Only an exact pair of equal HKCU directory pointers can be removed from
//! a mixed product key. No rename, recursive copy, child write or key creation.
use super::{
    transaction::{Change, Transaction},
    *,
};
use crate::{
    cleanup::{lookup, shared},
    local,
};
use std::path::{Path, PathBuf};

const LIMIT: u32 = 8192;
const FIELDS: [&str; 2] = ["Path", "Path64"];

pub(in crate::cleanup) fn valid(k: &KeyPath) -> bool {
    k.user
        && k.view == KEY_WOW64_64KEY
        && !k.registration
        && rules::valid_key(k)
        && k.path.split('\\').count() == 2
        && !k.path.eq_ignore_ascii_case(local::KEY)
}

fn directory(k: &KeyPath, bytes: &[u8]) -> io::Result<PathBuf> {
    let raw = registry::decode_text(REG_SZ, bytes).ok_or_else(invalid)?;
    let path = lookup::path_from(&raw).ok_or_else(invalid)?;
    let leaf = k.leaf()?;
    if !valid(k)
        || bytes.len() > 2048
        || bytes.len() != 2 * (raw.encode_utf16().count() + 1)
        || raw.contains(['%', '$', ';', '"', '/'])
        || path.to_str() != Some(raw.strip_suffix('\\').unwrap_or(&raw))
        || !path
            .file_name()
            .is_some_and(|n| n.eq_ignore_ascii_case(leaf))
        || !shared::specific_folder(&rules::reference_path(&path), rules::segment)
    {
        return Err(invalid());
    }
    Ok(path)
}

// Values in a profile or account subtree are never copied. Bind the bounded
// tree's names and key timestamps so even a same-name replacement is vetoed.
fn children(parent: &Key, level: u8, left: &mut usize, out: &mut Vec<u8>) -> io::Result<()> {
    let mut names = Vec::new();
    for i in 0..=32 {
        let Some(n) = parent.name(i, false)? else {
            break;
        };
        if !rules::clean_text(&n) || is_isolated(&n) || n.contains('\\') {
            return Err(invalid());
        }
        names.push(n);
    }
    if (level == 0 && names.is_empty()) || names.len() > 32 || level > 8 || names.len() > *left {
        return Err(invalid());
    }
    *left -= names.len();
    names.sort();
    out.push(names.len() as u8);
    for n in names {
        let child = Key::child(parent.0, &n, KEY_READ, KEY_WOW64_64KEY)?;
        let before = child.stamp(false)?;
        out.extend_from_slice(&(n.len() as u32).to_le_bytes());
        out.extend_from_slice(n.as_bytes());
        out.extend_from_slice(&before.revision.to_le_bytes());
        children(&child, level + 1, left, out)?;
        if child.stamp(false)? != before {
            return Err(invalid());
        }
    }
    Ok(())
}

// Unknown extra values, a missing parent or a changed layout stop restore.
fn context(source: &Key, present: bool) -> io::Result<String> {
    let mut names = Vec::new();
    for i in 0..=2 {
        let Some(n) = source.name(i, true)? else {
            break;
        };
        if !present {
            return Err(io::ErrorKind::AlreadyExists.into());
        }
        names.push(n);
    }
    names.sort();
    if present && names != FIELDS {
        return Err(invalid());
    }
    let mut tree = Vec::new();
    children(source, 0, &mut 128, &mut tree)?;
    local::sha256(&tree).map_err(io::Error::other)
}

fn seal(k: &KeyPath, revision: u64, context: &str, raw: &[u8]) -> io::Result<Stamp> {
    let mut bound = format!(
        "Fox.InstallPair/1\n{}\n{}\n{}\n{revision}\n{context}\n",
        k.user, k.view, k.path
    )
    .into_bytes();
    bound.extend_from_slice(raw);
    Ok(Stamp {
        identity: local::sha256(&bound).map_err(io::Error::other)?,
        revision,
    })
}

struct Pair {
    stamp: Stamp,
    context: String,
    raw: Vec<u8>,
    dir: PathBuf,
}

fn snapshot(k: &KeyPath, source: &Key) -> io::Result<Pair> {
    let original = source.stamp(false)?;
    let context = context(source, true)?;
    let [Some((REG_SZ, raw)), Some((REG_SZ, other))] = [
        source.bounded_value(FIELDS[0], 2048)?,
        source.bounded_value(FIELDS[1], 2048)?,
    ] else {
        return Err(invalid());
    };
    if raw != other || source.stamp(false)? != original {
        return Err(invalid());
    }
    let dir = directory(k, &raw)?;
    let stamp = seal(k, original.revision, &context, &raw)?;
    Ok(Pair {
        stamp,
        context,
        raw,
        dir,
    })
}

pub(in crate::cleanup) fn inspect(k: &KeyPath) -> io::Result<(Stamp, PathBuf)> {
    if !valid(k) {
        return Err(invalid());
    }
    let pair = snapshot(k, &Key::open(k, KEY_READ)?)?;
    Ok((pair.stamp, pair.dir))
}

fn transfer(
    k: &KeyPath,
    archive: &str,
    id: &str,
    stamp: &Stamp,
    op: Change,
    owner: impl Fn(&Path) -> bool,
) -> io::Result<()> {
    if !valid(k) || !is_isolated(id) || !stamp.is_digest() || k.path.eq_ignore_ascii_case(archive) {
        return Err(invalid());
    }
    let store = KeyPath {
        path: archive.into(),
        ..k.clone()
    };
    let tag = format!("Fox.InstallPair/1\n{id}\n");
    Transaction::apply(|tx| {
        let backup = tx.key(&store, op == Change::Isolate)?;
        let saved = backup.bounded_value(id, LIMIT)?;
        if op == Change::Isolate {
            if saved.is_some() {
                return Err(invalid());
            }
            let source = tx.open(k, KEY_READ | KEY_SET_VALUE, false)?;
            let pair = snapshot(k, &source)?;
            if &pair.stamp != stamp {
                return Err(invalid());
            }
            // Both literals have exactly the same type and bytes.
            let mut plain = format!("{tag}{}\n", pair.context).into_bytes();
            plain.extend_from_slice(&pair.raw);
            backup.set(id, REG_BINARY, &local::protect(plain, true, LIMIT as u64)?)?;
            for name in FIELDS {
                result(unsafe { RegDeleteValueW(source.0, wide(name).as_ptr()) })?;
            }
            return Ok(());
        }
        let Some((REG_BINARY, saved)) = saved else {
            return Err(invalid());
        };
        let plain = local::protect(saved, false, LIMIT as u64)?;
        let body = plain.strip_prefix(tag.as_bytes()).ok_or_else(invalid)?;
        let mut parts = body.splitn(2, |&c| c == b'\n');
        let hash = std::str::from_utf8(parts.next().ok_or_else(invalid)?).map_err(|_| invalid())?;
        let raw = parts.next().ok_or_else(invalid)?;
        let dir = directory(k, raw)?;
        if !super::super::digest(hash) || seal(k, stamp.revision, hash, raw)? != *stamp {
            return Err(invalid());
        }
        if op == Change::Restore {
            if !owner(&dir) {
                return Err(io::Error::other(
                    "安装目录已被其他软件使用或登记无法核实，已保留备份。",
                ));
            }
            let dest = tx.open(k, KEY_READ | KEY_SET_VALUE, false)?;
            dest.stamp(false)?;
            if context(&dest, false)? != hash {
                return Err(invalid());
            }
            for name in FIELDS {
                if dest.bounded_value(name, 2048)?.is_some() {
                    return Err(io::ErrorKind::AlreadyExists.into());
                }
                dest.set(name, REG_SZ, raw)?;
            }
        }
        result(unsafe { RegDeleteValueW(backup.0, wide(id).as_ptr()) })
    })
}

pub(in crate::cleanup) fn isolate(k: &KeyPath, id: &str, stamp: &Stamp) -> io::Result<()> {
    transfer(k, local::KEY, id, stamp, Change::Isolate, |_| false)
}
pub(in crate::cleanup) fn finish(
    k: &KeyPath,
    id: &str,
    stamp: &Stamp,
    expected: Option<&Path>,
    purge: bool,
) -> io::Result<()> {
    if purge {
        return transfer(k, local::KEY, id, stamp, Change::Purge, |_| false);
    }
    transfer(k, local::KEY, id, stamp, Change::Restore, |dir| {
        expected.is_some_and(|p| rules::reference_path(p) == rules::reference_path(dir))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cleanup::{TestKey, new_id, test_settings_key};

    fn bytes(text: &str) -> Vec<u8> {
        wide(text).into_iter().flat_map(u16::to_le_bytes).collect()
    }

    struct Sample {
        root: KeyPath,
        backup: String,
        data: Vec<u8>,
        _child: TestKey,
        _root: TestKey,
        _store: TestKey,
    }
    impl Sample {
        fn new() -> Self {
            let (path, root) = test_settings_key();
            let (backup, store) = test_settings_key();
            let key = KeyPath {
                user: true,
                view: KEY_WOW64_64KEY,
                registration: false,
                path,
            };
            let child = TestKey::create(
                format!(r"{}\Preferences", key.path),
                &[("History", "keep this".into())],
            );
            let data = bytes(&format!("E:\\Apps\\{}\\", key.leaf().unwrap()));
            let sample = Self {
                root: key,
                backup,
                data,
                _child: child,
                _root: root,
                _store: store,
            };
            for name in FIELDS {
                sample.source().set(name, REG_SZ, &sample.data).unwrap();
            }
            sample
        }
        fn source(&self) -> Key {
            Key::open(&self.root, KEY_READ | KEY_SET_VALUE).unwrap()
        }
        fn backup(&self) -> Key {
            Key::open(
                &KeyPath {
                    path: self.backup.clone(),
                    ..self.root.clone()
                },
                KEY_READ | KEY_SET_VALUE,
            )
            .unwrap()
        }
        fn history(&self) -> String {
            Reader::open(true, self.root.view, &self.root.path)
                .unwrap()
                .child("Preferences")
                .unwrap()
                .strict_string("History")
                .unwrap()
        }
    }

    #[test]
    fn two_values_move_as_one_and_never_replace_new_settings() {
        let s = Sample::new();
        let (stamp, dir) = inspect(&s.root).unwrap();
        let id = new_id().unwrap();
        let run = |op| transfer(&s.root, &s.backup, &id, &stamp, op, |p| p == dir);
        run(Change::Isolate).unwrap();
        for name in FIELDS {
            assert_eq!(s.source().value(name).unwrap(), None);
        }
        assert_eq!(s.history(), "keep this");
        let saved = s.backup().bounded_value(&id, LIMIT).unwrap().unwrap();
        assert_eq!(saved.0, REG_BINARY);
        assert!(!saved.1.windows(s.data.len()).any(|w| w == s.data));
        assert!(transfer(&s.root, &s.backup, &id, &stamp, Change::Restore, |_| false).is_err());
        assert!(
            transfer(
                &s.root,
                &s.backup,
                &id,
                &Stamp {
                    revision: 0,
                    ..stamp.clone()
                },
                Change::Restore,
                |_| true
            )
            .is_err()
        );
        let replacement = bytes(r"E:\Other");
        s.source().set("Path64", REG_SZ, &replacement).unwrap();
        assert_eq!(
            run(Change::Restore).unwrap_err().kind(),
            io::ErrorKind::AlreadyExists
        );
        assert_eq!(s.source().value("Path").unwrap(), None);
        assert_eq!(
            s.source().value("Path64").unwrap(),
            Some((REG_SZ, replacement))
        );
        assert_eq!(
            s.backup().bounded_value(&id, LIMIT).unwrap(),
            Some(saved.clone())
        );
        s.source().remove("Path64").unwrap();
        let changed = TestKey::create(format!(r"{}\AnotherProduct", s.root.path), &[]);
        assert!(run(Change::Restore).is_err());
        drop(changed);
        run(Change::Restore).unwrap();
        assert_eq!(s.history(), "keep this");
        for name in FIELDS {
            assert_eq!(
                s.source().value(name).unwrap(),
                Some((REG_SZ, s.data.clone()))
            );
        }
        assert_eq!(s.backup().value(&id).unwrap(), None);
        assert!(run(Change::Isolate).is_err());
    }

    #[test]
    fn stale_pair_or_tampered_archive_cannot_move_or_purge_live_values() {
        let s = Sample::new();
        let id = new_id().unwrap();
        let (before, _) = inspect(&s.root).unwrap();
        s.source()
            .set("Path64", REG_SZ, &bytes(r"E:\Other"))
            .unwrap();
        let run = |op, stamp: &Stamp| transfer(&s.root, &s.backup, &id, stamp, op, |_| true);
        assert!(run(Change::Isolate, &before).is_err());
        assert!(s.backup().value(&id).unwrap().is_none());
        assert_eq!(
            s.source().value("Path").unwrap(),
            Some((REG_SZ, s.data.clone()))
        );
        s.source().set("Path64", REG_SZ, &s.data).unwrap();
        let (stamp, _) = inspect(&s.root).unwrap();
        run(Change::Isolate, &stamp).unwrap();
        let saved = s.backup().bounded_value(&id, LIMIT).unwrap().unwrap().1;
        s.backup().set(&id, REG_BINARY, b"broken").unwrap();
        assert!(run(Change::Restore, &stamp).is_err());
        assert!(run(Change::Purge, &stamp).is_err());
        s.backup().set(&id, REG_BINARY, &saved).unwrap();
        let replacement = bytes(r"E:\Other");
        s.source().set("Path", REG_SZ, &replacement).unwrap();
        run(Change::Purge, &stamp).unwrap();
        assert_eq!(
            s.source().value("Path").unwrap(),
            Some((REG_SZ, replacement))
        );
        assert_eq!(s.source().value("Path64").unwrap(), None);
        assert_eq!(s.history(), "keep this");
        assert_eq!(s.backup().value(&id).unwrap(), None);
    }

    #[test]
    fn restore_refuses_a_changed_profile_even_when_the_parent_names_match() {
        let s = Sample::new();
        let id = new_id().unwrap();
        let (stamp, _) = inspect(&s.root).unwrap();
        let run = |op| transfer(&s.root, &s.backup, &id, &stamp, op, |_| true);
        run(Change::Isolate).unwrap();
        let _nested = TestKey::create(
            format!(r"{}\Preferences\NewOwner", s.root.path),
            &[("InstallDir", r"E:\Other".into())],
        );
        assert!(run(Change::Restore).is_err());
        assert!(s.backup().bounded_value(&id, LIMIT).unwrap().is_some());
        assert!(
            FIELDS
                .iter()
                .all(|field| s.source().value(field).unwrap().is_none())
        );
        assert_eq!(s.history(), "keep this");
        run(Change::Purge).unwrap();
        assert_eq!(s.history(), "keep this");
    }

    #[test]
    fn reject_nonliteral_pairs_and_disallowed_locations() {
        let s = Sample::new();
        assert!(inspect(&s.root).is_ok());
        for k in [
            KeyPath {
                user: false,
                ..s.root.clone()
            },
            KeyPath {
                registration: true,
                ..s.root.clone()
            },
            KeyPath {
                view: KEY_WOW64_32KEY,
                ..s.root.clone()
            },
            KeyPath {
                path: r"Software\Microsoft".into(),
                ..s.root.clone()
            },
            KeyPath {
                path: local::KEY.into(),
                ..s.root.clone()
            },
            KeyPath {
                path: format!(r"{}\Nested", s.root.path),
                ..s.root.clone()
            },
        ] {
            assert!(!valid(&k));
        }
        s.source().set("Extra", REG_SZ, &bytes("unknown")).unwrap();
        assert!(inspect(&s.root).is_err());
        s.source().remove("Extra").unwrap();
        // Windows may append the missing terminator during RegSetValueExW.
        // Test the raw decoder directly for this malformed storage case.
        assert!(directory(&s.root, &s.data[..s.data.len() - 2]).is_err());
        for (kind, data) in [
            (REG_EXPAND_SZ, s.data.clone()),
            (REG_BINARY, s.data.clone()),
            (REG_SZ, [s.data.clone(), vec![0, 0]].concat()),
            (REG_SZ, bytes(r"E:\Other")),
            (REG_SZ, bytes(r"E:\Apps;E:\Other")),
        ] {
            for name in FIELDS {
                s.source().set(name, kind, &data).unwrap();
            }
            assert!(inspect(&s.root).is_err());
        }
    }
}
