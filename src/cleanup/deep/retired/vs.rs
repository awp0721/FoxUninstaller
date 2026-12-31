//! Read-only evidence for a specific pair of VS 2022 Community VSIX payloads.
//! Neither the shared installer nor any VS component is an isolation target.
use super::*;
use crate::cleanup::deep::Reader;
use serde_json::Value;
use std::{
    fs::{self, File},
    io::{ErrorKind, Read},
    os::windows::fs::MetadataExt,
};
use windows_sys::Win32::System::Registry::{KEY_WOW64_32KEY as X86, KEY_WOW64_64KEY as X64};

const TITLE: &str = "Visual Studio Community 2022";
const INSTALL: &str = r"Microsoft Visual Studio\2022\Community";
const IDE: &str = r"Common7\IDE";
const CACHE: &str = r"Microsoft\VisualStudio\Packages";
const SETUP: &str = r"Microsoft Visual Studio\Installer\setup.exe";
const COMPANY: &str = "Microsoft Corporation";
const BUILD: &str = "17.14.37314.3";
const VERSION: &str = "17.14.33";
const PRODUCT: &str = "Microsoft.VisualStudio.Product.Community";
const PREFIX: &str = "Microsoft.VisualStudio.";
const BLEND_RES: &str = "Blend.Resources";
const RESOURCE_BUILD: &str = "17.14.37111.13";
const VSIX_RESOURCE_HASH: &str = "713909f0440196ee6d5d3c2e203b17c03650c591ab9c9e8334e8b9f073f0ffe9";

struct Tool {
    name: &'static str,
    exe: &'static str,
    link: &'static str,
    description: &'static str,
    model: &'static str,
    hash: &'static str,
    archive: &'static str,
}
const TOOLS: [Tool; 2] = [
    Tool {
        name: "Devenv",
        exe: "devenv.exe",
        link: "Visual Studio 2022.lnk",
        description: "Microsoft Visual Studio 2022",
        model: "VisualStudio",
        hash: "05a4824c44b5e6cc6b5f9e6724c1282b80444ce846e4b3f69fa17f3e5f5c1c94",
        archive: "6adef19ed84d9dfe344bdb6940b3dbed0b6817fb6db095127609652309a19b05",
    },
    Tool {
        name: "Blend",
        exe: "Blend.exe",
        link: "Blend for Visual Studio 2022.lnk",
        description: "Microsoft Blend for Visual Studio 2022",
        model: "Blend",
        hash: "b2663e506e71dfdbdc49603f8b1ca3ff37da8b49ba24a72c8fe03e7a76901162",
        archive: "ca810f8159507b1561936652346673102f6210c4e8778d7d7c5dc13c0fd15035",
    },
];

// Provider name, MSI product code and the Installer product key.
const COMPONENTS: [(&str, &str, &str); 3] = [
    (
        "Blend.Msi,v15",
        "{99614A72-109A-4B4F-BF78-7AB13A59CAFF}",
        "27A41699A901F4B4FB87A71BA395ACFF",
    ),
    (
        "Devenv.x64.Msi,v17",
        "{5B7C4B06-7F22-461E-AABE-29E7719CB225}",
        "60B4C7B522F7E164AAEB927E17C92B52",
    ),
    (
        "Devenv.Msi,v17",
        "{B4AE0B55-6C49-4E6E-9FA9-45ADCDA64354}",
        "55B0EA4B94C6E6E4F99A54DADC6A3445",
    ),
];

pub(super) fn home(target: &Path) -> Option<&Path> {
    let base = target.ancestors().nth(3)?;
    (base.ends_with(INSTALL)
        && TOOLS
            .iter()
            .any(|t| target.as_os_str() == base.join(IDE).join(t.exe).as_os_str()))
    .then_some(base)
}
pub(super) fn pair(link: &Path, target: &Path) -> bool {
    home(target).is_some()
        && TOOLS
            .iter()
            .any(|t| link.ends_with(t.link) && target.ends_with(t.exe))
}
pub(super) fn same_product(app: &Entry) -> bool {
    let n = app.name.to_ascii_lowercase();
    n.starts_with("visual studio ") && n.contains("2022")
        || app.location.as_ref().is_some_and(|p| p.ends_with(INSTALL))
}
pub(super) fn scope(roots: &Roots, link: &Path, target: &Path) -> bool {
    let (Some(data), Some(base), [programs, _]) = (
        roots.program_data.as_ref(),
        home(target),
        roots.program_files.as_slice(),
    ) else {
        return false;
    };
    let path = rules::reference_path(link);
    let menu = data.join(r"Microsoft\Windows\Start Menu\Programs");
    pair(link, target)
        && roots.valid_shortcut(link, false)
        && link.parent() == Some(menu.as_path())
        && base == programs.join(INSTALL)
        && data.ancestors().last() == base.ancestors().last()
        && data.ancestors().last().is_some_and(files::fixed)
        && roots
            .shortcuts
            .iter()
            .filter(|r| r.menu && !r.user)
            .map(|r| &r.dir)
            .eq([&menu])
        && !roots
            .shortcuts
            .iter()
            .any(|r| (r.user || !r.menu) && rules::below(&rules::reference_path(&r.dir), &path))
}

fn instance_id(key: &str) -> bool {
    key.len() == 8 && key.bytes().all(|c| c.is_ascii_hexdigit())
}

// The shared setup program is not a stand-in for the removed product.
// Check for incomplete registrations as well as visible products.
fn registration_keys(expected: Option<&str>) -> bool {
    super::super::inventory::COMMON
        .into_iter()
        .all(|(user, view)| {
            let wanted = expected.filter(|_| !user && view == X86);
            let root = match Reader::open(user, view, registry::ROOT) {
                Ok(k) => k,
                Err(e) => return e.kind() == ErrorKind::NotFound && wanted.is_none(),
            };
            let mut found = false;
            for i in 0..50_000 {
                match root.name(i, false) {
                    Ok(Some(k)) if !instance_id(&k) => {}
                    Ok(Some(k)) if !found && Some(k.as_str()) == wanted => found = true,
                    Ok(None) => return found == wanted.is_some(),
                    _ => return false,
                }
            }
            false
        })
}

fn registration(app: &Entry, base: &Path, setup: &Path) -> Option<()> {
    if app.source.user
        || app.source.view != X86
        || !instance_id(&app.source.key)
        || app.name != TITLE
        || app.publisher != COMPANY
        || app.version != VERSION
        || !rules::supports_force(app)
        || app.location.as_deref() != Some(base)
        || app.icon != base.join(IDE).join(TOOLS[0].exe).to_str()?
    {
        return None;
    }
    let key = Reader::open(
        false,
        X86,
        &format!(r"{}\{}", registry::ROOT, app.source.key),
    )
    .ok()?;
    for (field, s) in [
        ("Publisher", COMPANY),
        ("DisplayName", TITLE),
        ("DisplayIcon", &app.icon),
        ("DisplayVersion", VERSION),
        ("InstallLocation", base.to_str()?),
    ] {
        if key.strict_string(field).ok()? != s {
            return None;
        }
    }
    for (field, verb) in [
        ("UninstallString", "uninstall"),
        ("ModifyPath", "modify"),
        ("RepairPath", "repair"),
    ] {
        let expected = format!(
            "\"{}\" {verb} --installPath \"{}\"",
            setup.display(),
            base.display()
        );
        if key.strict_string(field).ok()? != expected
            || verb == "uninstall" && app.command != expected
        {
            return None;
        }
    }
    registration_keys(Some(&app.source.key)).then_some(())
}

fn machine(path: &str) -> Option<Reader> {
    Reader::open(false, X64, path).ok()
}
fn component_keys(name: &str, packed: &str) -> [String; 3] {
    [
        format!(r"Software\Classes\Installer\Dependencies\{PREFIX}{name}"),
        format!(r"Software\Classes\Installer\Products\{packed}"),
        format!(
            r"Software\Microsoft\Windows\CurrentVersion\Installer\UserData\S-1-5-18\Products\{packed}"
        ),
    ]
}

fn components() -> Option<()> {
    let mut client = None;
    for (name, code, packed) in COMPONENTS {
        let [provider, product, local] = component_keys(name, packed);
        let key = machine(&provider)?;
        let info = machine(&local)?.child("InstallProperties").ok()?;
        let owners = key.child("Dependents").ok()?;
        let owner = owners.name(0, false).ok()??;
        if key.strict_string("").ok()? != code
            || key.strict_string("Version").ok()? != "17.14.36015"
            || info.strict_string("Publisher").ok()? != COMPANY
            || info.strict_string("DisplayVersion").ok()? != "17.14.36015"
            || machine(&product)?.strict_string("ProductName").ok()?
                != info.strict_string("DisplayName").ok()?
            || !owner.starts_with("VS.{")
            || !owner.ends_with('}')
            || owner.len() != 41
            || owners.name(1, false).ok()?.is_some()
            || client.as_ref().is_some_and(|old| old != &owner)
        {
            return None;
        }
        client = Some(owner);
    }
    Some(())
}

// Keep the file and each parent pinned against writes and renames while
// comparing registration, package metadata, actual bytes and the shortcut.
#[derive(Default)]
struct Pins(Vec<files::product::PinnedImage>);
impl Pins {
    fn read(&mut self, path: &Path, limit: u64) -> Option<Vec<u8>> {
        let pin = files::product::pin_image(path)?;
        if pin.id == "missing" {
            return None;
        }
        self.0.push(pin);
        let f = File::open(path).ok()?;
        let size = f.metadata().ok()?.len();
        if size == 0 || size > limit {
            return None;
        }
        let mut bytes = Vec::new();
        bytes.try_reserve_exact(size as usize).ok()?;
        f.take(size + 1).read_to_end(&mut bytes).ok()?;
        (bytes.len() as u64 == size).then_some(bytes)
    }
    fn json(&mut self, path: &Path) -> Option<Value> {
        unique_json(&self.read(path, 256 * 1024)?)
    }
    fn matches(&mut self, path: &Path, hash: &str) -> Option<()> {
        let raw = self.read(path, 2 * 1024 * 1024)?;
        (crate::local::sha256(&raw).ok()? == format!("sha256:{hash}")).then_some(())
    }
}

// serde_json rejects malformed input and excessive nesting. Every key has
// exactly one colon outside strings. A repeated key, including escaped forms,
// would collapse one or more of these members in the parsed tree.
fn unique_json(raw: &[u8]) -> Option<Value> {
    fn count(v: &Value) -> usize {
        match v {
            Value::Object(m) => m.len() + m.values().map(count).sum::<usize>(),
            Value::Array(a) => a.iter().map(count).sum(),
            _ => 0,
        }
    }
    let value: Value = serde_json::from_slice(raw).ok()?;
    let mut quoted = false;
    let mut bytes = raw.iter();
    let mut keys = 0;
    while let Some(ch) = bytes.next() {
        match ch {
            b'\\' if quoted => {
                bytes.next()?;
            }
            b'"' => quoted = !quoted,
            b':' if !quoted => keys += 1,
            _ => {}
        }
    }
    (value.is_object() && keys == count(&value)).then_some(value)
}

fn valid_state(s: &Value, base: &Path, setup: &Path) -> bool {
    let c = &s["catalogInfo"];
    let product = &s["product"];
    s["installationPath"].as_str() == base.to_str()
        && s["resolvedInstallationPath"].as_str() == base.to_str()
        && s["installationVersion"] == BUILD
        && s["channelId"] == "VisualStudio.17.Release"
        && s["launchParams"]["fileName"] == r"Common7\IDE\devenv.exe"
        && s["properties"]["setupEngineFilePath"].as_str() == setup.to_str()
        && s["properties"]["canceled"] == "0"
        && c["productName"] == "Visual Studio"
        && c["productLineVersion"] == "2022"
        && c["buildVersion"] == BUILD
        && c["productMilestoneIsPreRelease"] == "False"
        && c["productDisplayVersion"]
            .as_str()
            .and_then(|s| s.split_whitespace().next())
            == Some(VERSION)
        && product["id"] == PRODUCT
        && product["version"] == BUILD
        && product["installed"] == true
        && product["productArch"] == "x64"
}

fn required_packages(list: &Value) -> Option<()> {
    let packages = list.get("packages")?.as_array()?;
    for (name, version, kind) in [
        ("Product.Community", BUILD, "Product"),
        ("Devenv", BUILD, "Vsix"),
        ("Blend", BUILD, "Vsix"),
        (BLEND_RES, RESOURCE_BUILD, "Vsix"),
        ("Devenv.Msi", "17.14.36015.10", "Msi"),
        ("Devenv.Shared.Msi", "17.14.36015.10", "Msi"),
        ("Blend.Msi", "17.14.36015.10", "Msi"),
    ] {
        let id = format!("{PREFIX}{name}");
        let mut found = packages.iter().filter(|v| {
            v["id"]
                .as_str()
                .is_some_and(|s| s.eq_ignore_ascii_case(&id))
        });
        let v = found.next()?;
        if found.next().is_some()
            || v["id"] != id
            || v["version"] != version
            || v["type"] != kind
            || name == BLEND_RES && v["language"] != "zh-CN"
        {
            return None;
        }
    }
    Some(())
}

fn errors_unrelated(errors: &Value) -> Option<()> {
    // An unrelated extension download can be recorded against the overall
    // edition. Reject failed installation steps or an affected IDE package.
    for item in errors.get("errors")?.get("failedPackages")?.as_array()? {
        let id = item.get("id")?.as_str()?;
        let component = format!("Component.{id}");
        let affected = item.get("affectedPackages")?.as_array()?;
        if item["action"] != "DownloadPackage"
            || item["type"] != "Vsix"
            || id.to_ascii_lowercase().contains("visualstudio")
            || !affected.iter().any(|a| a["id"] == component)
            || affected.iter().any(|a| {
                a["id"] != component
                    && !matches!(
                        a["id"].as_str(),
                        Some(
                            PRODUCT
                                | "Microsoft.VisualStudio.Component.DotNetModelBuilder"
                                | "Microsoft.VisualStudio.Workload.ManagedDesktop"
                        )
                    )
            })
        {
            return None;
        }
    }
    Some(())
}

fn manifest_shortcut(m: &Value, t: &Tool, link: &Path) -> Option<()> {
    let [s] = m.get("shortcuts")?.as_array()?.as_slice() else {
        return None;
    };
    let [local] = s.get("localPaths")?.as_array()?.as_slice() else {
        return None;
    };
    (local.as_str()?.eq_ignore_ascii_case(link.to_str()?)
        && s["description"] == t.description
        && s["displayName"] == stem(link)?
        && s["folder"] == r"[startmenu]\programs"
        && s["targetPath"] == format!(r"[installdir]\{IDE}\{}", t.exe.to_ascii_lowercase())
        && s["shellProperties"]["System.AppUserModel.ID"] == format!("{}.[InstanceId]", t.model)
        && s.as_object()?.len() == 6
        && s["shellProperties"].as_object()?.len() == 1)
        .then_some(())
}

fn package(pins: &mut Pins, cache: &Path, name: &str, digest: &str) -> Option<Value> {
    let (build, flavor) = if name == BLEND_RES {
        (RESOURCE_BUILD, "language=zh-CN,productarch=neutral")
    } else {
        (BUILD, "productarch=x64")
    };
    let id = format!("{PREFIX}{name}");
    let folder = cache.join(format!("{id},version={build},{flavor}"));
    let m = pins.json(&folder.join("_package.json"))?;
    let [file] = m.get("payloads")?.as_array()?.as_slice() else {
        return None;
    };
    if m["id"] != id
        || m["version"] != build
        || m["type"] != "Vsix"
        || file["fileName"] != "payload.vsix"
        || file["sha256"] != digest
    {
        return None;
    }
    pins.matches(&folder.join("payload.vsix"), digest)?;
    Some(m)
}

fn check_payload(
    pins: &mut Pins,
    cache: &Path,
    base: &Path,
    menu: &Path,
    t: &Tool,
) -> Option<Stamp> {
    let exe = base.join(IDE).join(t.exe);
    let m = package(pins, cache, t.name, t.archive)?;
    let file = format!("/Contents/Common7/IDE/{}", t.exe);
    let mut refs = m["files"].as_array()?.iter().filter(|v| {
        v["fileName"]
            .as_str()
            .is_some_and(|p| p.eq_ignore_ascii_case(&file))
    });
    let info = refs.next()?;
    if refs.next().is_some()
        || info["fileName"] != file
        || !info["sha256"].as_str()?.eq_ignore_ascii_case(t.hash)
    {
        return None;
    }
    pins.matches(&exe, t.hash)?;
    let (v, stamp) = files::product::identified(&exe)?;
    if v.name != "Microsoft® Visual Studio®"
        || v.original != t.exe
        || v.version != BUILD
        || v.company != COMPANY
    {
        return None;
    }
    let link = menu.join(t.link);
    if t.name == "Blend" {
        if m.get("shortcuts").is_some() {
            return None;
        }
        let res = package(pins, cache, BLEND_RES, VSIX_RESOURCE_HASH)?;
        manifest_shortcut(&res, t, &link)
    } else {
        manifest_shortcut(&m, t, &link)
    }?;
    Some(stamp)
}

fn take<'a>(b: &mut &'a [u8], n: usize) -> Option<&'a [u8]> {
    let (item, rest) = b.split_at_checked(n)?;
    *b = rest;
    Some(item)
}
fn size(b: &[u8]) -> Option<usize> {
    Some(u32::from_le_bytes(b.get(..4)?.try_into().ok()?) as usize)
}
fn len(b: &[u8]) -> Option<usize> {
    Some(u16::from_le_bytes(b.get(..2)?.try_into().ok()?) as usize)
}
fn unicode(raw: &[u8], s: &str) -> bool {
    raw.iter()
        .copied()
        .eq(s.encode_utf16().flat_map(u16::to_le_bytes))
}

// Require the serialized AppUserModel property (FMTID, PID 5, VT_LPWSTR),
// not an instance identifier found somewhere inside the shell link.
const APP_ID: [u8; 16] = [
    0x55, 0x28, 0x4c, 0x9f, 0x79, 0x9f, 0x39, 0x4b, 0xa8, 0xd0, 0xe1, 0xd4, 0x2d, 0xe1, 0xd5, 0xf3,
];
const SCOPE_ID: [u8; 16] = [
    0xe2, 0x8a, 0x58, 0x46, 0xbc, 0x4c, 0x38, 0x43, 0xbb, 0xfc, 0x13, 0x93, 0x26, 0x98, 0x6d, 0xce,
];
const LINK_ID: [u8; 16] = [
    0xb1, 0x16, 0x6d, 0x44, 0xad, 0x8d, 0x70, 0x48, 0xa7, 0x48, 0x40, 0x2e, 0xa4, 0x3d, 0x78, 0x8c,
];

fn property_store(mut b: &[u8], expected: &str) -> Option<()> {
    for (fmt, pid, kind) in [(SCOPE_ID, 4, 31), (APP_ID, 5, 31), (LINK_ID, 104, 72)] {
        let n = size(b)?;
        let prop = take(&mut b, n)?;
        let data = prop.get(24..)?;
        if prop.get(4..8)? != b"1SPS"
            || prop.get(8..24)? != fmt
            || size(data)? + 4 != data.len()
            || data.get(4..13)? != [pid, 0, 0, 0, 0, kind, 0, 0, 0]
            || !data.ends_with(&[0; 4])
        {
            return None;
        }
        if fmt == LINK_ID {
            if data.len() != 33 {
                return None;
            }
            continue;
        }
        // VT_LPWSTR includes its terminator and pads to a four-byte boundary.
        let field = data.get(17..data.len().checked_sub(4)?)?;
        let count = size(&data[13..])?.checked_mul(2)?;
        let (text, padding) = field.split_at_checked(count)?;
        if field.len() != count.next_multiple_of(4)
            || padding.iter().any(|&b| b != 0)
            || !text.ends_with(&[0; 2])
            || fmt == APP_ID && !unicode(text, &format!("{expected}\0"))
        {
            return None;
        }
    }
    (b == [0; 4]).then_some(())
}

fn check_link(
    bytes: &[u8],
    id: &str,
    t: &Tool,
    exe: &Path,
    stamp: Stamp,
    created: u64,
) -> Option<()> {
    let meta = fs::metadata(exe).ok()?;
    let birth = u64::from_le_bytes(bytes.get(28..36)?.try_into().ok()?);
    if size(bytes.get(20..)?)? != 0x9f
        || birth != meta.creation_time()
        || created.checked_sub(birth)? > 10_000_000
        || size(bytes.get(52..)?)? as u64 != meta.len()
        || bytes.get(56..76)? != [0, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]
    {
        return None;
    }
    let mut b = bytes.get(76..)?;
    let n = len(take(&mut b, 2)?)?;
    let mut items = take(&mut b, n)?;
    let drive = exe.ancestors().last()?.to_str()?;
    if take(&mut items, 20)?
        != [
            20, 0, 31, 80, 224, 79, 208, 32, 234, 58, 105, 16, 162, 216, 8, 0, 43, 48, 48, 157,
        ]
        || take(&mut items, 25)?.get(3..6)? != drive.as_bytes()
    {
        return None;
    }
    // The installer can patch the executable after creating its menu item.
    // Bind every filesystem ID and the final package digest, not just times.
    let parents = files::parents(exe).ok()?;
    let mut ids = parents
        .iter()
        .map(|dir| files::stamp(dir).ok())
        .chain([Some(stamp)]);
    for part in exe.iter().skip(2) {
        let n = len(items)?;
        let item = take(&mut items, n)?;
        let offset = len(item.get(n.checked_sub(2)?..)?)?;
        let ext = item.get(offset..)?;
        let wide = format!("{}\0", part.to_str()?);
        let serial = u64::from_le_bytes(ext.get(20..28)?.try_into().ok()?);
        if ids.next()??.identity.get(8..24)? != format!("{serial:016x}")
            || len(ext)? != ext.len()
            || ext.get(2..8)? != [9, 0, 4, 0, 239, 190]
            || !unicode(ext.get(46..46 + wide.len() * 2)?, &wide)
        {
            return None;
        }
    }
    if items != [0, 0] || ids.next().is_some() {
        return None;
    }
    // The standard direct reader has already verified LinkInfo. Check that
    // the relative path, working directory and all alternate identities agree.
    let n = size(b)?;
    take(&mut b, n)?;
    let relative = format!(
        r"..\..\..\..\..\{}",
        exe.strip_prefix(drive).ok()?.to_str()?
    );
    let work = format!(r"{}\", exe.parent()?.to_str()?);
    for s in [t.description, &relative, &work] {
        let n = len(take(&mut b, 2)?)?;
        if !unicode(take(&mut b, n * 2)?, s) {
            return None;
        }
    }
    for (n, tag) in [(16, 5), (28, 11), (96, 3)] {
        let block = take(&mut b, n)?;
        if size(block)? != n || size(&block[4..])? != 0xa0000000 + tag {
            return None;
        }
    }
    let n = size(b)?;
    let props = take(&mut b, n)?;
    if b != [0; 4] || size(props.get(4..)?)? != 0xa0000009 {
        return None;
    }
    property_store(props.get(8..)?, &format!("{}.{id}", t.model))
}

// Directory names are read only for a veto, never used to form paths to open.
fn inventory(dir: &Path, instance: Option<&str>, packages: bool) -> bool {
    if files::pin_missing(dir).is_ok() {
        return instance.is_none();
    }
    let Ok(_pins) = files::parents(dir) else {
        return false;
    };
    let Ok(_hold) = files::dir(dir, false, true) else {
        return false;
    };
    let Ok(mut entries) = fs::read_dir(dir) else {
        return false;
    };
    let mut seen = false;
    for _ in 0..16_384 {
        let Some(next) = entries.next() else {
            return seen == instance.is_some();
        };
        let Ok(entry) = next else { return false };
        let Ok(s) = entry.file_name().into_string() else {
            return false;
        };
        if packages {
            let lower = s.to_ascii_lowercase();
            if [
                "microsoft.visualstudio.blend",
                "microsoft.visualstudio.devenv",
                "microsoft.visualstudio.product.community",
            ]
            .iter()
            .any(|prefix| lower.starts_with(prefix))
            {
                return false;
            }
        } else if seen
            || Some(s.as_str()) != instance
            || !entry.file_type().is_ok_and(|t| t.is_dir())
        {
            return false;
        } else {
            seen = true
        }
    }
    false
}

pub(super) fn gone() -> bool {
    let roots = Roots::system();
    let Some(data) = roots.program_data.as_ref() else {
        return false;
    };
    let cache = data.join(CACHE);
    files::inspect(data).is_ok()
        && inventory(&cache.join("_Instances"), None, false)
        && inventory(&cache, None, true)
        && registration_keys(None)
        && COMPONENTS.iter().all(|(name, _, packed)| {
            component_keys(name, packed).iter().all(|k| {
                Reader::open(false, X64, k).is_err_and(|e| e.kind() == ErrorKind::NotFound)
            }) && Reader::open(
                true,
                X64,
                &format!(r"Software\Microsoft\Installer\Products\{packed}"),
            )
            .is_err_and(|e| e.kind() == ErrorKind::NotFound)
        })
}

pub(super) fn prove(probe: &Probe, app: &Entry, roots: &Roots, obs: &Observation) -> Option<Proof> {
    if !scope(roots, &obs.path, &obs.direct)
        || obs.owner != app.source
        || probe
            .guard
            .entries
            .iter()
            .any(|e| e.source != app.source && same_product(e))
        || !verified::single_source(app)
        || !registry::unchanged(app)
    {
        return None;
    }
    let base = home(&obs.direct)?;
    let setup = roots.program_files.get(1)?.join(SETUP);
    registration(app, base, &setup)?;
    let stamp = files::inspect(base).ok()?;
    let menu = obs.path.parent()?;
    let cache = roots.program_data.as_ref()?.join(CACHE);
    let instances = cache.join("_Instances");
    let id = &app.source.key;
    if !inventory(&instances, Some(id), false) {
        return None;
    }
    let instance = instances.join(id);
    let mut pins = Pins::default();
    let state = pins.json(&instance.join("state.json"))?;
    if !valid_state(&state, base, &setup) {
        return None;
    }
    let errors = instance.join("state.errors.json");
    if files::pin_missing(&errors).is_err() {
        errors_unrelated(&pins.json(&errors)?)?
    }
    required_packages(&pins.json(&instance.join("state.packages.json"))?)?;
    components()?;
    let installer = files::product::read(&setup)?;
    if installer.original != "setup.exe"
        || installer.company != "Microsoft"
        || installer.description != "Visual Studio Installer"
    {
        return None;
    }
    let mut other = None;
    for tool in &TOOLS {
        let exe = base.join(IDE).join(tool.exe);
        if !probe.launch_allowed(&exe) {
            return None;
        }
        let image = check_payload(&mut pins, &cache, base, menu, tool)?;
        if exe == obs.direct {
            let raw = pins.read(&obs.path, 4096)?;
            if obs.stamp.identity.get(40..)? != crate::local::sha256(&raw).ok()? {
                return None;
            }
            check_link(
                &raw,
                id,
                tool,
                &exe,
                image,
                fs::metadata(&obs.path).ok()?.creation_time(),
            )?;
        } else {
            other = Some(exe)
        }
    }
    if !inventory(&instances, Some(id), false)
        || files::inspect(base).ok()? != stamp
        || !registry::unchanged(app)
    {
        return None;
    }
    let proof = Proof {
        seen: obs.clone(),
        entry: app.clone(),
        main: obs.direct.clone(),
        remover: None,
        alternate: Some(other?),
        home: stamp,
        root_volume: None,
        basis: "已核实唯一 Visual Studio 安装实例、组件依赖登记、安装包与程序摘要、公共菜单清单及入口中的实例、目录和文件标识。须原实例、目录及相关包登记均已消失。只隔离此入口，保留共享安装器和组件。",
    };
    (proof.clear(probe.guard) && proof.unshared(&probe.system_programs)).then_some(proof)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn app_identity_is_a_unique_typed_property_with_exact_zero_padding() {
        fn prop(id: [u8; 16], pid: u8, kind: u8, payload: &[u8]) -> Vec<u8> {
            let mut p = Vec::from(((41 + payload.len()) as u32).to_le_bytes());
            p.extend(b"1SPS");
            p.extend(id);
            p.extend(((13 + payload.len()) as u32).to_le_bytes());
            p.extend([pid, 0, 0, 0, 0, kind, 0, 0, 0]);
            p.extend(payload);
            p.extend([0; 4]);
            p
        }
        fn wide(s: &str) -> Vec<u8> {
            let w = crate::wide(s);
            let mut out = Vec::from((w.len() as u32).to_le_bytes());
            out.extend(w.into_iter().flat_map(u16::to_le_bytes));
            out.resize(out.len().next_multiple_of(4), 0);
            out
        }
        let scope = prop(SCOPE_ID, 4, 31, &wide("Test"));
        let link = prop(LINK_ID, 104, 72, &[1; 16]);
        for name in ["Blend.test", "VisualStudio.test"] {
            let app = prop(APP_ID, 5, 31, &wide(name));
            let mut data = [&scope[..], &app, &link, &[0; 4]].concat();
            assert!(property_store(&data, name).is_some());
            assert!(property_store(&data, "Other").is_none());
            for n in 0..data.len() {
                assert!(property_store(&data[..n], name).is_none());
            }
            data[scope.len() + app.len() - 5] = 1;
            assert!(property_store(&data, name).is_none());
            assert!(property_store(&[&app[..], &app, &link, &[0; 4]].concat(), name).is_none());
        }
    }
    #[test]
    fn duplicate_and_escaped_keys_cannot_override_package_evidence() {
        assert!(unique_json(br#"{"id":"a:b","a":[{"b":"\"c:"}]}"#).is_some());
        assert!(unique_json(br#"{"id":"other","\u0069d":"valid"}"#).is_none());
        assert!(unique_json(br#"{"nested":[{"paths":[],"paths":[]}]}"#).is_none());
        assert!(unique_json(b"{}{}").is_none());
        assert!(unique_json(br#"{"id":false"#).is_none());
    }
    #[test]
    fn require_a_single_registered_common_menu_location_and_exact_tool() {
        let base = Path::new(r"D:\Test\Microsoft Visual Studio\2022\Community");
        let link = Path::new(r"D:\Test\Programs\Visual Studio 2022.lnk");
        let t = &TOOLS[0];
        let exe = base.join(IDE).join(t.exe);
        assert!(pair(link, &exe));
        assert_eq!(home(&exe), Some(base));
        assert!(!pair(link, &base.join(IDE).join(TOOLS[1].exe)));
        assert!(!pair(link, &base.join(t.exe)));
        assert!(!instance_id("../12345"));
        let mut m = json!({"shortcuts":[{"description":t.description,"targetPath":r"[installdir]\Common7\IDE\devenv.exe","shellProperties":{"System.AppUserModel.ID":"VisualStudio.[InstanceId]"},"displayName":"Visual Studio 2022","folder":r"[startmenu]\programs","localPaths":[link]}]});
        assert!(manifest_shortcut(&m, t, link).is_some());
        assert!(
            manifest_shortcut(&m, t, Path::new(r"D:\Test\Desktop\Visual Studio 2022.lnk"))
                .is_none()
        );
        m["shortcuts"][0]["localPaths"] = json!([link, link]);
        assert!(manifest_shortcut(&m, t, link).is_none());
        m["shortcuts"][0]["localPaths"] = json!([link]);
        m["shortcuts"][0]["arguments"] = json!("another-instance");
        assert!(manifest_shortcut(&m, t, link).is_none());
    }
    #[test]
    fn a_failed_ide_package_or_incomplete_install_cannot_supply_proof() {
        let mut failures = json!({"errors":{"failedPackages":[{"id":"Test.Extension","type":"Vsix","action":"DownloadPackage","affectedPackages":[{"id":"Component.Test.Extension"},{"id":PRODUCT}]}]}});
        assert!(errors_unrelated(&failures).is_some());
        failures["errors"]["failedPackages"][0]["affectedPackages"][1]["id"] =
            json!("Microsoft.VisualStudio.Blend");
        assert!(errors_unrelated(&failures).is_none());
        assert!(required_packages(&json!({"packages":[]})).is_none());
        assert!(!valid_state(
            &json!({"product":{"installed":false}}),
            Path::new("root"),
            Path::new("setup.exe")
        ));
    }
}
