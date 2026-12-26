//! Only resolve the selected game. Steam's Windows uninstall registration
//! can retain an old InstallLocation after moving a game to another library.
mod vdf;
use super::*;
use std::io::Read;

fn game(entry: &Entry) -> Option<(u32, PathBuf)> {
    let id: u32 = entry.source.key.strip_prefix("Steam App ")?.parse().ok()?;
    let plan = command::plan(entry).ok()?;
    if id == 0
        || !plan.file.file_name()?.eq_ignore_ascii_case("steam.exe")
        || !plan
            .args
            .eq_ignore_ascii_case(&format!("steam://uninstall/{id}"))
    {
        return None;
    }
    Some((id, plan.file.parent()?.to_owned()))
}

pub fn is_steam_game(entry: &Entry) -> bool {
    game(entry).is_some()
}

// Limit work on untrusted library files. Pin directory components, reject
// links and offline data, and bound the read even if a file grows mid-read.
fn text(path: &Path, limit: u64) -> Option<String> {
    check_drive(path).ok()?;
    let _pins = cleanup::pin_ancestors(path).ok()?;
    let file = File::options()
        .read(true)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)
        .ok()?;
    let meta = file.metadata().ok()?;
    if !meta.is_file()
        || meta.len() > limit
        || meta.file_attributes() & (FILE_ATTRIBUTE_REPARSE_POINT | FILE_ATTRIBUTE_OFFLINE) != 0
    {
        return None;
    }
    let mut data = String::new();
    file.take(limit + 1).read_to_string(&mut data).ok()?;
    (data.len() <= limit as usize).then_some(data)
}

fn installed(library: &Path, id: u32) -> Option<PathBuf> {
    let apps = library.join("steamapps");
    let data = text(&apps.join(format!("appmanifest_{id}.acf")), 1024 * 1024)?;
    let name = vdf::install_dir(&data, id)?;
    // A manifest names exactly one directory under steamapps\common.
    if name.trim().is_empty() || name.ends_with([' ', '.']) || name.contains(['/', '\\', ':']) {
        return None;
    }
    let folder = apps.join("common").join(name);
    checked_directory(&folder).ok()?;
    Some(folder)
}

pub fn steam_install(entry: &Entry) -> Option<PathBuf> {
    let (id, root) = game(entry)?;
    let index = text(&root.join(r"steamapps\libraryfolders.vdf"), 4 * 1024 * 1024)?;
    let libraries = vdf::libraries(&index)?;
    if libraries.len() > 64 {
        return None;
    }
    let mut result: Option<PathBuf> = None;
    for library in libraries {
        let Some(path) = command::local_path(&library) else {
            continue;
        };
        let Some(folder) = installed(&path, id) else {
            continue;
        };
        if let Some(already) = &result
            && !already.as_os_str().eq_ignore_ascii_case(folder.as_os_str())
        {
            // Multiple complete installations cannot be distinguished safely.
            return None;
        }
        result = Some(folder);
    }
    result
}

#[cfg(test)]
mod tests;
