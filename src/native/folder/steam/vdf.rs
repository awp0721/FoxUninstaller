//! Only the quoted KeyValues subset written by Steam. Parse the entire
//! document, but keep just the two levels needed for library discovery.
use std::collections::HashSet;

type Fields = Vec<(String, Value)>;
enum Value {
    Text(String),
    Object(Fields),
}

struct Reader<'a>(&'a str);
impl Reader<'_> {
    fn skip(&mut self) {
        loop {
            self.0 = self.0.trim_ascii_start();
            let Some(comment) = self.0.strip_prefix("//") else {
                return;
            };
            self.0 = &comment[comment.find(['\r', '\n']).unwrap_or(comment.len())..];
        }
    }

    fn quoted(&mut self) -> Option<String> {
        let mut chars = self.0.strip_prefix('"')?.chars();
        let mut text = String::new();
        loop {
            match chars.next()? {
                '"' => {
                    self.0 = chars.as_str();
                    return Some(text);
                }
                '\\' => text.push(match chars.next()? {
                    c @ ('"' | '\\') => c,
                    'n' => '\n',
                    't' => '\t',
                    'r' => '\r',
                    _ => return None,
                }),
                c if c.is_control() => return None,
                c => text.push(c),
            }
        }
    }

    fn object(&mut self, depth: usize) -> Option<Fields> {
        if depth >= 16 {
            return None;
        }
        self.0 = self.0.strip_prefix('{')?;
        let mut fields = Vec::new();
        loop {
            self.skip();
            if let Some(rest) = self.0.strip_prefix('}') {
                self.0 = rest;
                return Some(fields);
            }
            let key = self.quoted()?;
            self.skip();
            let value = if self.0.starts_with('{') {
                Value::Object(self.object(depth + 1)?)
            } else {
                Value::Text(self.quoted()?)
            };
            if depth < 2 {
                fields.push((key, value));
            }
        }
    }
}

fn root(text: &str, name: &str) -> Option<Fields> {
    let mut input = Reader(text.strip_prefix('\u{feff}').unwrap_or(text));
    input.skip();
    if !input.quoted()?.eq_ignore_ascii_case(name) {
        return None;
    }
    input.skip();
    let fields = input.object(0)?;
    input.skip();
    input.0.is_empty().then_some(fields)
}

fn field<'a>(fields: &'a Fields, name: &str) -> Option<&'a str> {
    let mut found = fields.iter().filter(|(k, _)| k.eq_ignore_ascii_case(name));
    let Value::Text(value) = &found.next()?.1 else {
        return None;
    };
    found.next().is_none().then_some(value)
}

fn number(text: &str) -> Option<u32> {
    if !text.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    text.parse().ok()
}

pub(super) fn libraries(text: &str) -> Option<Vec<String>> {
    let mut result = Vec::new();
    let mut seen = HashSet::new();
    for (index, item) in root(text, "libraryfolders")? {
        if !index.bytes().all(|b| b.is_ascii_digit()) {
            continue;
        }
        if !seen.insert(number(&index)?) {
            return None;
        }
        let path = match item {
            Value::Object(fields) => field(&fields, "path")?.to_owned(),
            Value::Text(path) => path, // Legacy libraryfolders.vdf.
        };
        if path.is_empty() {
            return None;
        }
        result.push(path);
    }
    Some(result)
}

pub(super) fn install_dir(text: &str, app_id: u32) -> Option<String> {
    const UNINSTALLED: u32 = 1;
    const FULLY_INSTALLED: u32 = 4;
    const UNINSTALLING: u32 = 2048;
    let fields = root(text, "AppState")?;
    let flags = number(field(&fields, "StateFlags")?)?;
    if app_id == 0
        || number(field(&fields, "appid")?)? != app_id
        || flags & FULLY_INSTALLED == 0
        || flags & (UNINSTALLED | UNINSTALLING) != 0
    {
        return None;
    }
    let dir = field(&fields, "installdir")?;
    (!dir.is_empty()).then(|| dir.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_only_direct_paths_in_modern_and_legacy_libraries() {
        let text = r#""LibraryFolders" {
            "label" "ignore // \"quotes\" }"
            "0" { "apps" { "path" "wrong" } "PATH" "D:\\Steam 图库" }
            // "1" "wrong"
            "2" "F:\\旧库"
        } // done"#;
        assert_eq!(
            libraries(&format!("\u{feff} // note\r\n{text}")).unwrap(),
            [r"D:\Steam 图库", r"F:\旧库"]
        );
        for data in [
            r#""0" { "apps" { "path" "fake" } }"#,
            r#""0" { "path" "a" "Path" "b" }"#,
            r#""1" "a" "01" "b""#,
            r#""1" "unterminated"#,
        ] {
            assert!(libraries(&format!(r#""libraryfolders" {{ {data} }}"#)).is_none());
        }
        assert!(libraries(r#""other" {}"#).is_none());
        assert!(libraries(r#""libraryfolders" {} "more" {}"#).is_none());
        let deep = format!(
            r#""libraryfolders" {{ {} {} }}"#,
            r#""a" {"#.repeat(17),
            "}".repeat(17)
        );
        assert!(libraries(&deep).is_none());
    }

    #[test]
    fn requires_matching_finished_installation_and_unique_direct_fields() {
        let manifest = |flags: &str, extra: &str| {
            format!(
                r#""APPstate" {{ "AppID" "304930" "StateFlags" "{flags}"
                "installdir" "Unturned" "nested" {{ "installdir" "wrong" }} {extra} }}"#
            )
        };
        assert_eq!(
            install_dir(&manifest("132", ""), 304930).as_deref(),
            Some("Unturned")
        );
        assert!(install_dir(&manifest("4", ""), 1).is_none());
        for flags in ["0", "1", "5", "2052", "-4", "4294967296"] {
            assert!(install_dir(&manifest(flags, ""), 304930).is_none());
        }
        for extra in [
            r#""appid" "304930""#,
            r#""InstallDir" "spoof""#,
            r#""stateflags" "4""#,
        ] {
            assert!(install_dir(&manifest("4", extra), 304930).is_none());
        }
        assert!(install_dir(manifest("4", "").trim_end_matches('}'), 304930).is_none());
        assert!(install_dir(r#""AppState" {"appid" "1" "installdir" "game"}"#, 1).is_none());
    }
}
