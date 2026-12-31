//! A deep match is always a single key without children. Bind the reviewed values
//! to the recovery record so restore and purge never act on a changed subtree.
use super::*;
use std::collections::BTreeMap;

pub(in crate::cleanup) type Values = BTreeMap<String, String>;

// Only App Paths carries a second witness. Legacy receipts contain just
// the registry digest. No other key can opt out of its own stamp check.
pub(in crate::cleanup) fn alias_parts(identity: &str) -> Option<(&str, &str)> {
    let (leaf, image) = identity.split_once('|')?;
    (super::super::digest(leaf) && (image == "missing" || super::super::digest(image)))
        .then_some((leaf, image))
}

pub(super) fn split_stamp<'a>(
    k: &KeyPath,
    stamp: &'a Stamp,
) -> io::Result<(std::borrow::Cow<'a, Stamp>, Option<&'a str>)> {
    use std::borrow::Cow;
    if !rules::app_path(k) && stamp.identity.contains('|') {
        return Err(invalid());
    }
    if !rules::app_path(k) || stamp.is_digest() {
        return Ok((Cow::Borrowed(stamp), None));
    }
    let (identity, image) = alias_parts(&stamp.identity).ok_or_else(invalid)?;
    Ok((
        Cow::Owned(Stamp {
            identity: identity.to_owned(),
            revision: stamp.revision,
        }),
        Some(image),
    ))
}

impl Key {
    pub(super) fn leaf_values(&self, strict: bool) -> io::Result<(String, Values)> {
        let mut children = 0;
        result(unsafe {
            RegQueryInfoKeyW(
                self.0,
                null_mut(),
                null_mut(),
                null(),
                &mut children,
                null_mut(),
                null_mut(),
                null_mut(),
                null_mut(),
                null_mut(),
                null_mut(),
                null_mut(),
            )
        })?;
        if children != 0 {
            return Err(invalid());
        }
        let mut values = Values::new();
        let mut fields = BTreeMap::<String, Vec<u8>>::new();
        for i in 0..=33 {
            let mut name = [0u16; 256];
            let mut data = [0u8; 8192];
            let (mut chars, mut bytes, mut kind) = (name.len() as u32, data.len() as u32, 0);
            let rc = unsafe {
                RegEnumValueW(
                    self.0,
                    i,
                    name.as_mut_ptr(),
                    &mut chars,
                    null_mut(),
                    &mut kind,
                    data.as_mut_ptr(),
                    &mut bytes,
                )
            };
            if rc == ERROR_NO_MORE_ITEMS {
                // Registry enumeration order is unspecified and can change when
                // the recovery marker is inserted. Bind exact bytes in name order.
                let mut payload = Vec::new();
                for (name, data) in fields {
                    payload.extend_from_slice(&(name.len() as u32).to_le_bytes());
                    payload.extend_from_slice(name.as_bytes());
                    payload.extend_from_slice(&(data.len() as u32).to_le_bytes());
                    payload.extend_from_slice(&data);
                }
                let hash = crate::local::sha256(&payload).map_err(io::Error::other)?;
                return Ok((hash, values));
            }
            result(rc)?;
            let name = String::from_utf16(&name[..chars as usize]).map_err(|_| invalid())?;
            // The marker is verified separately on the same handle.
            if name == MARKER {
                continue;
            }
            if kind != REG_SZ || name.contains('\0') || values.len() >= 32 {
                return Err(invalid());
            }
            let data = &data[..bytes as usize];
            let text = registry::decode_text(kind, data).ok_or_else(invalid)?;
            if strict && data.len() != 2 * (text.encode_utf16().count() + 1) {
                return Err(invalid());
            }
            if values.insert(name.to_ascii_lowercase(), text).is_some() {
                return Err(invalid());
            }
            fields.insert(name, data.to_vec());
        }
        Err(invalid())
    }

    pub(super) fn matches_leaf(&self, expected: &Stamp) -> io::Result<()> {
        if self.leaf_values(false)?.0 != expected.identity {
            return Err(invalid());
        }
        Ok(())
    }
}

pub(in crate::cleanup) fn inspect_leaf(k: &KeyPath) -> io::Result<(Stamp, Values)> {
    if !rules::valid_leaf(k) {
        return Err(invalid());
    }
    let key = Key::open(k, KEY_READ)?;
    let mut stamp = key.stamp(false)?;
    let (digest, values) = key.leaf_values(true)?;
    if key.stamp(false)? != stamp {
        return Err(invalid());
    }
    stamp.identity = digest;
    if rules::app_path(k) {
        let pin = super::super::deep::verified::pin_alias(k, &values, None).ok_or_else(invalid)?;
        stamp.identity.push('|');
        stamp.identity.push_str(&pin.id);
    }
    Ok((stamp, values))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_shell_aliases_may_carry_a_separate_program_identity() {
        let alias = KeyPath {
            path: format!(r"{}\HarborMail.exe", rules::APP_PATHS),
            user: true,
            view: KEY_WOW64_64KEY,
            registration: false,
        };
        let settings = KeyPath {
            path: r"Software\HarborMail".into(),
            ..alias.clone()
        };
        let raw = Stamp {
            identity: crate::local::sha256(b"reviewed key").unwrap(),
            revision: 71,
        };
        let image = crate::local::sha256(b"original EXE").unwrap();
        let legacy = split_stamp(&alias, &raw).unwrap();
        assert_eq!((legacy.0.as_ref(), legacy.1), (&raw, None));
        for id in ["missing", image.as_str()] {
            let bound = Stamp {
                identity: format!("{}|{id}", raw.identity),
                ..raw.clone()
            };
            let (registry, verified) = split_stamp(&alias, &bound).unwrap();
            assert_eq!(registry.as_ref(), &raw);
            assert_eq!(verified, Some(id));
            assert!(split_stamp(&settings, &bound).is_err());
        }
        for bad in ["prefs", "absent", "missing", "prefs|missing"] {
            assert!(
                split_stamp(
                    &alias,
                    &Stamp {
                        identity: bad.into(),
                        ..raw.clone()
                    }
                )
                .is_err()
            );
        }
    }
}
