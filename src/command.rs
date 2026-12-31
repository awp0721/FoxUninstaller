//! Parse a registered, interactive uninstaller. Never fall back to cmd.exe or PATH search.
use crate::catalog::Entry;
use std::path::{Component, Path, PathBuf, Prefix};
use windows_sys::Win32::System::SystemInformation::GetSystemDirectoryW;

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Plan {
    pub file: PathBuf,
    pub args: String,
}

fn has_control(s: &str) -> bool {
    s.chars().any(|c| {
        (c.is_control() && c != '\t') || matches!(c,'\u{202a}'..='\u{202e}'|'\u{2066}'..='\u{2069}')
    })
}

/// Avoid UNC shares, device paths, NTFS alternate streams and drive-relative names.
pub fn local_path(text: &str) -> Option<PathBuf> {
    let path = Path::new(text);
    if has_control(text)
        || text.contains(['"', '\t', '|', '<', '>', '*', '?'])
        || !path.is_absolute()
        || text.get(2..)?.contains(':')
    {
        return None;
    }
    if !matches!(path.components().next(),Some(Component::Prefix(p)) if matches!(p.kind(), Prefix::Disk(_)))
    {
        return None;
    }
    if path.components().any(|c| matches!(c, Component::ParentDir)) {
        return None;
    }
    Some(path.to_path_buf())
}

pub fn local_drive(path: &Path) -> bool {
    use windows_sys::Win32::Storage::FileSystem::GetDriveTypeW;
    let Some(Component::Prefix(p)) = path.components().next() else {
        return false;
    };
    let Prefix::Disk(letter) = p.kind() else {
        return false;
    };
    let root = [letter as u16, b':' as u16, b'\\' as u16, 0];
    // DRIVE_REMOVABLE, DRIVE_FIXED, DRIVE_CDROM, DRIVE_RAMDISK
    matches!(unsafe { GetDriveTypeW(root.as_ptr()) }, 2 | 3 | 5 | 6)
}

pub(crate) fn valid_id(s: &str) -> bool {
    let bytes = s.as_bytes();
    bytes.len() == 38
        && bytes[0] == b'{'
        && bytes[37] == b'}'
        && bytes[1..37].iter().enumerate().all(|(i, c)| {
            if matches!(i, 8 | 13 | 18 | 23) {
                *c == b'-'
            } else {
                c.is_ascii_hexdigit()
            }
        })
}

fn msi(code: &str) -> Result<Plan, &'static str> {
    if !valid_id(code) {
        return Err("无法确认 Windows Installer 的产品标识。");
    }
    let mut buffer = [0u16; 512];
    let len = unsafe { GetSystemDirectoryW(buffer.as_mut_ptr(), buffer.len() as u32) } as usize;
    if len == 0 || len >= buffer.len() {
        return Err("找不到 Windows 系统目录。");
    }
    let mut file = PathBuf::from(String::from_utf16_lossy(&buffer[..len]));
    file.push("msiexec.exe");
    Ok(Plan {
        file,
        args: format!("/x {code}"),
    })
}

fn msi_argument(s: &str) -> Option<&str> {
    let mut iter = s.split_whitespace();
    let first = iter.next()?;
    for flag in ["/uninstall", "/x", "/i", "-x", "-i"] {
        let Some(prefix) = first.get(..flag.len()) else {
            continue;
        };
        if !prefix.eq_ignore_ascii_case(flag) {
            continue;
        }
        let id = if first.len() == flag.len() {
            iter.next()?
        } else {
            &first[flag.len()..]
        };
        let id = id.trim_matches('"');
        // Deliberately discard installer flags. Never silently remove or reboot.
        return valid_id(id).then_some(id);
    }
    None
}

pub(crate) fn split_command(s: &str) -> Option<(&str, &str)> {
    if let Some(rest) = s.strip_prefix('"') {
        let (exe, args) = rest.split_once('"')?;
        if exe.is_empty() || (!args.is_empty() && !args.starts_with(char::is_whitespace)) {
            return None;
        }
        return Some((exe, args.trim_start()));
    }
    let first = s.split_whitespace().next()?;
    if first.eq_ignore_ascii_case("msiexec") || first.eq_ignore_ascii_case("msiexec.exe") {
        return Some((first, s[first.len()..].trim_start()));
    }
    // No prefix guessing: pass the whole absolute path as lpFile even when unquoted.
    for (pos, _) in s
        .as_bytes()
        .windows(4)
        .enumerate()
        .filter(|(_, v)| v.eq_ignore_ascii_case(b".exe"))
    {
        let (exe, tail) = s.split_at(pos + 4);
        if tail.is_empty() || tail.starts_with(char::is_whitespace) {
            let args = tail.trim_start();
            if !args.starts_with(['-', '/', '"']) && args.to_ascii_lowercase().contains(".exe") {
                return None;
            }
            return Some((exe, args));
        }
    }
    None
}

pub fn plan(entry: &Entry) -> Result<Plan, &'static str> {
    if entry.component {
        return Err("系统组件仅供查看。请通过 Windows 设置管理这些组件。");
    }
    let raw = entry.command.trim();
    if has_control(raw) || raw.encode_utf16().count() > 32_760 {
        return Err("卸载命令包含异常字符或长度超出限制。");
    }
    if entry.installer && valid_id(&entry.source.key) && raw.is_empty() {
        return msi(&entry.source.key);
    }
    if raw.is_empty() {
        return Err("此软件没有登记交互式卸载命令。");
    }
    let (target, args) =
        split_command(raw).ok_or("无法可靠解析卸载命令。请通过 Windows 设置卸载。")?;
    let name = Path::new(target)
        .file_name()
        .and_then(|p| p.to_str())
        .ok_or("无效的卸载程序路径。")?
        .to_ascii_lowercase();
    if matches!(name.as_str(), "msiexec" | "msiexec.exe") {
        let code = msi_argument(args).ok_or("此 Windows Installer 命令没有可确认的产品标识。")?;
        if valid_id(&entry.source.key) && !entry.source.key.eq_ignore_ascii_case(code) {
            return Err("卸载命令和登记的产品标识不一致。");
        }
        return msi(code);
    }
    let file = local_path(target).ok_or("仅支持本地磁盘中的完整卸载程序路径。")?;
    if !name.ends_with(".exe")
        || matches!(
            name.as_str(),
            "cmd.exe"
                | "powershell.exe"
                | "powershell_ise.exe"
                | "pwsh.exe"
                | "wscript.exe"
                | "cscript.exe"
                | "rundll32.exe"
                | "regsvr32.exe"
                | "reg.exe"
                | "mshta.exe"
                | "wmic.exe"
                | "explorer.exe"
                | "conhost.exe"
                | "schtasks.exe"
                | "wsl.exe"
                | "msiexec.com"
                | "bash.exe"
                | "msbuild.exe"
        )
    {
        return Err("此命令需要脚本解释器或系统宿主。请通过 Windows 设置卸载。");
    }
    Ok(Plan {
        file,
        args: args.to_owned(),
    })
}

/// For the list only. The launch path always checks again after confirmation.
pub fn unavailable(entry: &Entry) -> Option<&'static str> {
    match plan(entry) {
        Err(reason) => Some(reason),
        Ok(p) if !local_drive(&p.file) || !p.file.is_file() => Some("找不到本地卸载程序。"),
        Ok(_) => None,
    }
}

pub fn icon_location(value: &str) -> Option<(PathBuf, i32)> {
    let trimmed = value.trim();
    let (path, index) = trimmed
        .rsplit_once(',')
        .and_then(|(p, i)| i.trim().parse::<i32>().ok().map(|i| (p.trim(), i)))
        .unwrap_or((trimmed, 0));
    let path = local_path(path.trim_matches('"'))?;
    if !["exe", "ico", "dll", "icl"].iter().any(|ext| {
        path.extension()
            .is_some_and(|e| e.eq_ignore_ascii_case(ext))
    }) {
        return None;
    }
    Some((path, index))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::catalog::fixture;
    fn from(raw: &str) -> Result<Plan, &'static str> {
        let mut e = fixture("Test", "Test", "", None, false);
        e.command = raw.into();
        plan(&e)
    }
    #[test]
    fn keeps_args_without_tokenizing() {
        let p = from(r#""C:\工具 箱\unins.exe" /remove "A B" /x=7"#).unwrap();
        assert_eq!(p.file, PathBuf::from(r"C:\工具 箱\unins.exe"));
        assert_eq!(p.args, r#"/remove "A B" /x=7"#);
        let p = from(r"C:\Program Files\One\tool.EXE /uninstall").unwrap();
        assert_eq!(p.file, PathBuf::from(r"C:\Program Files\One\tool.EXE"));
        assert_eq!(p.args, "/uninstall");
        assert_eq!(from(r"C:\a.exe.old\remove.exe").unwrap().args, "");
    }
    #[test]
    fn msi_is_interactive_and_uses_system_exe() {
        let code = "{12345678-ABCD-abcd-1234-1234567890AB}";
        for raw in [
            format!("MsiExec.exe /I{code}"),
            format!(r#""C:\Windows\system32\msiexec.exe" /x "{code}" /qn"#),
            format!("msiexec /uninstall {code}"),
        ] {
            let p = from(&raw).unwrap();
            assert_eq!(p.args, format!("/x {code}"));
            assert!(p.file.is_absolute());
            assert!(p.file.ends_with("msiexec.exe"));
        }
        assert!(from("msiexec /x {1234}").is_err());
        assert!(from("msiexec /i file.msi").is_err());
        let mut e = fixture("Test", "Studio", "1", None, false);
        e.installer = true;
        e.source.key = code.into();
        assert_eq!(plan(&e).unwrap().args, format!("/x {code}"));
        e.command = "MsiExec.exe /X{87654321-ABCD-abcd-1234-1234567890AB}".into();
        assert!(plan(&e).is_err());
        e.command.clear();
        e.component = true;
        assert!(plan(&e).is_err());
    }
    #[test]
    fn blocks_unknown_and_ambiguous_launchers() {
        for s in [
            "",
            r"remove.exe",
            r"C:relative.exe",
            r"C:\one\..\other.exe",
            r"\\share\bin\app.exe",
            r"\\?\C:\a.exe",
            r"C:\x.exe:stream.exe",
            r"C:\Windows\system32\cmd.exe /c anything",
            r#" "C:\x.exe"/u"#,
            r"C:\X.exe Folder\Other.exe",
            "C:\\test.exe\nother.exe",
            "C:\\t\u{202e}.exe",
            r"C:\bad.cmd",
            r"uninstall://test",
            r"C:\x.exe\dir\bad.dll",
        ] {
            assert!(from(s).is_err(), "{s}");
        }
    }
    #[test]
    fn display_icon_path_with_spaces_and_comma() {
        let (p, i) = icon_location(r#""C:\A,B\app.dll", -4"#).unwrap();
        assert_eq!(i, -4);
        assert!(p.ends_with("app.dll"));
        assert!(icon_location(r"\\server\bin\app.exe").is_none());
    }
}
