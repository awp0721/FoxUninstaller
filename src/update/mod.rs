//! GitHub Releases is the sole update source. A history record and the
//! bundled changelog are display-only. Only /latest can yield a download.
mod http;
mod package;
#[cfg(test)]
mod tests;

use serde_json::Value;
use std::path::PathBuf;

pub const CURRENT: &str = concat!("v", env!("CARGO_PKG_VERSION"));
const MAX_EXE: usize = 32 * 1024 * 1024;
const INVALID: &str = "无法识别 GitHub 返回的正式版本信息。";
const NO_ASSET: &str = "缺少可验证的 FoxUninstaller.exe 附件，请稍后重试。";

fn version(tag: &str) -> Option<[u32; 3]> {
    let mut parts = tag.strip_prefix('v').unwrap_or(tag).split('.');
    let mut number = [0; 3];
    for value in &mut number {
        let part = parts.next()?;
        if !part.bytes().all(|b| b.is_ascii_digit()) || (part.len() > 1 && part.starts_with('0')) {
            return None;
        }
        *value = part.parse::<u16>().ok()?.into();
    }
    parts.next().is_none().then_some(number)
}

#[derive(Debug)]
struct Asset {
    size: usize,
    digest: String,
}

#[derive(Debug)]
pub struct Release {
    pub tag: String,
    pub date: String,
    pub summary: String,
    number: [u32; 3],
    asset: Option<Asset>,
}

impl Release {
    pub fn newer(&self) -> bool {
        version(CURRENT).is_some_and(|current| self.number > current)
    }
    pub fn size(&self) -> Option<usize> {
        self.asset.as_ref().filter(|_| self.newer()).map(|a| a.size)
    }

    pub fn download(self, mut progress: impl FnMut(usize)) -> Result<Download, String> {
        let size = self.size().ok_or(NO_ASSET)?;
        let asset = self.asset.ok_or(NO_ASSET)?;
        let bytes = http::download(&self.tag, size, &mut progress)?;
        Ok(Download {
            bytes,
            asset,
            number: self.number,
        })
    }
}

pub struct Download {
    bytes: Vec<u8>,
    asset: Asset,
    number: [u32; 3],
}

impl Download {
    pub fn install(self) -> Result<PathBuf, String> {
        package::install(
            &self.bytes,
            self.asset.size,
            &self.asset.digest,
            self.number,
        )
    }
}

fn asset(data: &Value, tag: &str) -> Option<Asset> {
    let mut candidates = data["assets"]
        .as_array()?
        .iter()
        .filter(|a| a["name"] == "FoxUninstaller.exe");
    let a = candidates.next()?;
    let url = format!(
        "https://github.com/awp0721/FoxUninstaller/releases/download/{tag}/FoxUninstaller.exe"
    );
    if candidates.next().is_some() || a["state"] != "uploaded" || a["browser_download_url"] != url {
        return None;
    }
    let size = usize::try_from(a["size"].as_u64()?).ok()?;
    let digest = a["digest"].as_str()?;
    let hex = digest.strip_prefix("sha256:")?;
    if !(1..=MAX_EXE).contains(&size)
        || hex.len() != 64
        || !hex.bytes().all(|b| b.is_ascii_hexdigit())
    {
        return None;
    }
    Some(Asset {
        size,
        digest: digest.to_owned(),
    })
}

// Feed text goes into a plain read-only Win32 edit. Strip direction controls,
// embedded NULs and common Markdown decoration. No HTML or clickable links.
fn text(raw: &str, limit: usize) -> String {
    let mut out = String::new();
    for line in raw.lines() {
        let clean: String = line
            .chars()
            .filter(|c| {
                (!c.is_control() || *c == '\t')
                    && !matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
            })
            .collect();
        let line = clean.trim();
        if line.starts_with("\x60\x60\x60") {
            continue;
        }
        let line = line.trim_start_matches('#').trim_start();
        if let Some(item) = line.strip_prefix("- ").or_else(|| line.strip_prefix("* ")) {
            out.push_str("•  ");
            out.push_str(item);
        } else {
            out.push_str(line);
        }
        out.push('\n');
        if out.len() >= limit {
            let mut end = limit;
            while !out.is_char_boundary(end) {
                end -= 1;
            }
            out.truncate(end);
            out.push('…');
            break;
        }
    }
    out.trim().replace("**", "").replace('\x60', "")
}

fn parse_release(data: &Value) -> Option<Release> {
    if data["draft"] != false || data["prerelease"] != false {
        return None;
    }
    let tag = data["tag_name"].as_str()?;
    let number = version(tag)?;
    if !tag.starts_with('v') {
        return None;
    }
    let day = data["published_at"].as_str()?.get(..10)?;
    if !day.bytes().enumerate().all(|(i, b)| {
        if matches!(i, 4 | 7) {
            b == b'-'
        } else {
            b.is_ascii_digit()
        }
    }) {
        return None;
    }
    let name = text(data["name"].as_str().unwrap_or(tag), 180).replace('\n', " ");
    let body = text(
        data["body"].as_str().unwrap_or("此版本没有附加说明。"),
        24_000,
    );
    Some(Release {
        tag: tag.to_owned(),
        date: day.to_owned(),
        summary: format!("{name}\n\n{body}"),
        number,
        asset: None,
    })
}

fn latest_from(data: &[u8]) -> Result<Release, String> {
    let json: Value = serde_json::from_slice(data).map_err(|_| INVALID)?;
    let mut release = parse_release(&json).ok_or(INVALID)?;
    release.asset = asset(&json, &release.tag);
    Ok(release)
}

pub fn latest() -> Result<Release, String> {
    latest_from(&http::latest()?)
}

fn records(data: &[u8]) -> Result<Vec<Release>, String> {
    let json: Value = serde_json::from_slice(data).map_err(|_| INVALID)?;
    let releases: Vec<_> = json
        .as_array()
        .ok_or(INVALID)?
        .iter()
        .filter_map(parse_release)
        .take(15)
        .collect();
    if releases.is_empty() {
        return Err(INVALID.into());
    }
    Ok(releases)
}

pub fn history() -> Result<Vec<Release>, String> {
    records(&http::releases()?)
}

pub fn with_local(mut releases: Vec<Release>) -> Vec<Release> {
    let notes = include_str!("../../CHANGELOG.md").replace("\r\n", "\n");
    for entry in notes.split("\n## ").skip(1) {
        let Some((tag, body)) = entry.split_once('\n') else {
            continue;
        };
        if let Some(number) = version(tag) {
            releases.push(Release {
                number,
                tag: tag.into(),
                date: "内置记录".into(),
                summary: text(body, 24_000),
                asset: None,
            });
        }
    }
    // Stable sort keeps GitHub's text in preference to the bundled fallback.
    releases.sort_by_key(|r| std::cmp::Reverse(r.number));
    releases.dedup_by_key(|r| r.number);
    releases
}
