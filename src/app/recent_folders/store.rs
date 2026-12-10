use std::{
    fs::{self, File, OpenOptions},
    io::{self, Read, Write},
    path::{Path, PathBuf},
};

use crate::{
    app_data::data_directory,
    repository::{Result, WorktreeLocation},
};

const MAX_ENTRIES: usize = 20;
const MAX_BYTES: usize = 4 * 1024 * 1024;

fn path() -> Result<PathBuf> {
    Ok(data_directory("recent-folders")?.join("folders.json"))
}

pub(super) fn load() -> Result<Vec<WorktreeLocation>> {
    load_from(&path()?)
}

pub(in crate::app) fn remember(location: WorktreeLocation) -> Result<Vec<WorktreeLocation>> {
    update(&path()?, location, true)
}

pub(super) fn remove(location: WorktreeLocation) -> Result<Vec<WorktreeLocation>> {
    update(&path()?, location, false)
}

fn load_from(path: &Path) -> Result<Vec<WorktreeLocation>> {
    let read_error = |error| format!("Could not read recent folders. {error}");
    let file = match File::open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(read_error(error)),
    };
    let mut bytes = Vec::new();
    file.take((MAX_BYTES + 1) as u64)
        .read_to_end(&mut bytes)
        .map_err(read_error)?;
    if bytes.len() > MAX_BYTES {
        return Err("The recent folder list exceeds its storage limit.".into());
    }
    let mut entries: Vec<WorktreeLocation> = serde_json::from_slice(&bytes)
        .map_err(|error| format!("Could not read the saved recent folders. {error}"))?;
    entries.truncate(MAX_ENTRIES);
    Ok(entries)
}

fn update(path: &Path, location: WorktreeLocation, opened: bool) -> Result<Vec<WorktreeLocation>> {
    let save_error = |error| format!("Could not save recent folders. {error}");
    let folder = path.parent().expect("recent folder list has a parent");
    fs::create_dir_all(folder).map_err(save_error)?;
    let lock = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(path.with_extension("lock"))
        .map_err(save_error)?;
    lock.lock().map_err(save_error)?;

    let mut entries = load_from(path)?;
    entries.retain(|entry| entry != &location);
    if opened {
        entries.insert(0, location);
    }
    entries.truncate(MAX_ENTRIES);
    let bytes = serde_json::to_vec(&entries)
        .map_err(|error| format!("Could not encode recent folders. {error}"))?;
    if bytes.len() > MAX_BYTES {
        return Err("The recent folder list exceeds its storage limit.".into());
    }
    let mut file = tempfile::NamedTempFile::new_in(folder).map_err(save_error)?;
    file.write_all(&bytes).map_err(save_error)?;
    file.as_file().sync_all().map_err(save_error)?;
    file.persist(path)
        .map_err(|error| save_error(error.error))?;
    Ok(entries)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn persists_bounded_recency_and_keeps_distro_identity_on_removal() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("folders.json");
        let location = |directory: PathBuf, distro: &str| WorktreeLocation {
            directory,
            distro: Some(distro.into()),
        };
        let root = PathBuf::from("/home/review/project");
        let first = location(root.clone(), "Ubuntu");
        let second = location(root.clone(), "Debian");
        assert!(load_from(&path).unwrap().is_empty());

        update(&path, first.clone(), true).unwrap();
        for index in 0..MAX_ENTRIES {
            let entry = location(root.join(format!("worktree-{index}")), "Ubuntu");
            update(&path, entry, true).unwrap();
        }
        let entries = load_from(&path).unwrap();
        assert_eq!(entries.len(), MAX_ENTRIES);
        assert!(!entries.contains(&first));

        update(&path, first.clone(), true).unwrap();
        update(&path, second.clone(), true).unwrap();
        update(&path, first.clone(), true).unwrap();
        let entries = load_from(&path).unwrap();
        assert_eq!(entries[..2], [first.clone(), second.clone()]);
        assert!(!entries[2..].contains(&first));

        update(&path, first.clone(), false).unwrap();
        let entries = load_from(&path).unwrap();
        assert_eq!(entries[0], second);
        assert!(!entries.contains(&first));
    }
}
