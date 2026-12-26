//! A small per-user recovery journal. It is created only when the user isolates an item.
//! Publish and flush the receipt before the move. Deleted or unreadable receipts never
//! authorize a restore or purge. Backups themselves remain on their original volume.
use super::{
    KeyPath, Record, Stamp, Target, files, is_isolated,
    rules::{self, Roots},
};
use std::{
    fs::{self, File},
    io::{self, Read, Write},
    os::windows::fs::OpenOptionsExt,
    path::{Path, PathBuf},
    ptr::{null, null_mut},
};
use windows_sys::Win32::{
    Foundation::{LocalFree, SYSTEMTIME},
    Security::Cryptography::*,
    Storage::FileSystem::FILE_FLAG_OPEN_REPARSE_POINT,
    System::SystemInformation::GetLocalTime,
};

const MAX: u64 = 131072;
fn invalid() -> io::Error {
    io::Error::other("恢复清单无效、已变更或不属于当前用户。")
}

fn protect(mut bytes: Vec<u8>, seal: bool) -> io::Result<Vec<u8>> {
    if bytes.is_empty() || bytes.len() as u64 > MAX {
        return Err(invalid());
    }
    let input = CRYPT_INTEGER_BLOB {
        cbData: bytes.len() as u32,
        pbData: bytes.as_mut_ptr(),
    };
    let mut output = CRYPT_INTEGER_BLOB::default();
    let ok = unsafe {
        if seal {
            CryptProtectData(
                &input,
                null(),
                null(),
                null(),
                null(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut output,
            )
        } else {
            CryptUnprotectData(
                &input,
                null_mut(),
                null(),
                null(),
                null(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut output,
            )
        }
    };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    if output.pbData.is_null() {
        return Err(invalid());
    }
    let result =
        unsafe { std::slice::from_raw_parts(output.pbData, output.cbData as usize).to_vec() };
    unsafe {
        LocalFree(output.pbData.cast());
    }
    if result.is_empty() || result.len() as u64 > MAX {
        return Err(invalid());
    }
    Ok(result)
}
pub fn timestamp() -> String {
    let mut t = SYSTEMTIME::default();
    unsafe { GetLocalTime(&mut t) }
    format!(
        "{:04}-{:02}-{:02} {:02}:{:02}:{:02}",
        t.wYear, t.wMonth, t.wDay, t.wHour, t.wMinute, t.wSecond
    )
}
fn encode(r: &Record) -> io::Result<Vec<u8>> {
    let (kind, user, view, path) = match &r.target {
        Target::Folder(p) => ("folder", false, 0, p.to_str().ok_or_else(invalid)?),
        Target::Key(k) => (
            if k.registration { "uninstall" } else { "key" },
            k.user,
            k.view,
            k.path.as_str(),
        ),
    };
    let raw = format!(
        "FOX/1\n{}\n{}\n{}\n{}\n{}\n{kind}\n{user}\n{view}\n{path}",
        r.id, r.date, r.name, r.stamp.identity, r.stamp.revision
    );
    protect(raw.into_bytes(), true)
}
fn decode(buf: Vec<u8>, id: &str, roots: &Roots) -> io::Result<Record> {
    let raw = String::from_utf8(protect(buf, false)?).map_err(|_| invalid())?;
    let lines: Vec<_> = raw.split('\n').collect();
    let [
        "FOX/1",
        token,
        date,
        name,
        identity,
        rev,
        kind,
        user,
        view,
        path,
    ] = lines.as_slice()
    else {
        return Err(invalid());
    };
    if *token != id
        || !is_isolated(id)
        || !rules::clean_text(name)
        || !rules::clean_text(date)
        || !rules::clean_text(identity)
        || path.contains(['\0', '\r'])
    {
        return Err(invalid());
    }
    let user = user.parse::<bool>().map_err(|_| invalid())?;
    let view = view.parse::<u32>().map_err(|_| invalid())?;
    let target = match *kind {
        "folder"
            if roots.valid_folder(Path::new(path))
                && !user
                && view == 0
                && identity.len() == 40
                && identity.bytes().all(|b| b.is_ascii_hexdigit()) =>
        {
            Target::Folder(PathBuf::from(path))
        }
        "uninstall" | "key" => {
            let k = KeyPath {
                user,
                view,
                path: (*path).to_owned(),
                registration: *kind == "uninstall",
            };
            if !rules::valid_key(&k)
                || !matches!(
                    (k.registration, *identity),
                    (true, "zero" | "absent") | (false, "prefs")
                )
            {
                return Err(invalid());
            }
            Target::Key(k)
        }
        _ => return Err(invalid()),
    };
    Ok(Record {
        id: id.to_owned(),
        name: (*name).to_owned(),
        date: (*date).to_owned(),
        target,
        stamp: Stamp {
            identity: (*identity).to_owned(),
            revision: rev.parse().map_err(|_| invalid())?,
        },
    })
}

pub struct Vault {
    dir: PathBuf,
    _pins: Vec<File>,
}
impl Vault {
    pub fn system(create: bool) -> io::Result<Self> {
        let root = rules::local().ok_or_else(invalid)?;
        Self::open(&root.join("FoxUninstaller").join("Recovery"), create)
    }
    pub fn open(dir: &Path, create: bool) -> io::Result<Self> {
        if create {
            let parent = dir.parent().ok_or_else(invalid)?;
            let _pins = files::parents(parent)?;
            for folder in [parent, dir] {
                let _guard = files::parents(folder)?;
                if let Err(e) = fs::create_dir(folder)
                    && e.kind() != io::ErrorKind::AlreadyExists
                {
                    return Err(e);
                }
            }
        }
        let pins = files::parents(&dir.join("receipt"))?;
        Ok(Self {
            dir: dir.into(),
            _pins: pins,
        })
    }
    fn path(&self, id: &str) -> io::Result<PathBuf> {
        if !is_isolated(id) {
            return Err(invalid());
        }
        Ok(self.dir.join(format!("{id}.undo")))
    }
    pub fn save(&self, r: &Record, roots: &Roots) -> io::Result<()> {
        let path = self.path(&r.id)?;
        let data = encode(r)?;
        // Validate the on-disk representation, including path policy, before any change.
        if decode(data.clone(), &r.id, roots)? != *r {
            return Err(invalid());
        }
        let mut f = File::options()
            .create_new(true)
            .write(true)
            .share_mode(0)
            .open(&path)?;
        if let Err(e) = f.write_all(&data).and_then(|_| f.sync_all()) {
            drop(f);
            let _ = fs::remove_file(path);
            return Err(e);
        }
        Ok(())
    }
    fn read(&self, id: &str, roots: &Roots) -> io::Result<Record> {
        let f = File::options()
            .read(true)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
            .open(self.path(id)?)?;
        let meta = f.metadata()?;
        if !meta.is_file() || meta.len() > MAX {
            return Err(invalid());
        }
        let mut buf = Vec::new();
        f.take(MAX + 1).read_to_end(&mut buf)?;
        decode(buf, id, roots)
    }
    pub fn verify(&self, r: &Record, roots: &Roots) -> io::Result<()> {
        if self.read(&r.id, roots)? != *r {
            return Err(invalid());
        }
        Ok(())
    }
    pub fn forget(&self, r: &Record, roots: &Roots) -> io::Result<()> {
        self.verify(r, roots)?;
        fs::remove_file(self.path(&r.id)?)
    }
    pub fn list(&self, roots: &Roots) -> io::Result<(Vec<Record>, usize)> {
        let mut records = Vec::new();
        let mut skipped = 0;
        for item in fs::read_dir(&self.dir)? {
            let name = item?.file_name();
            let Some(id) = name.to_str().and_then(|s| s.strip_suffix(".undo")) else {
                continue;
            };
            if !is_isolated(id) {
                continue;
            }
            match self.read(id, roots) {
                Ok(r) => records.push(r),
                Err(_) => skipped += 1,
            }
        }
        records.sort_by(|a, b| b.date.cmp(&a.date).then_with(|| a.name.cmp(&b.name)));
        Ok((records, skipped))
    }
}
