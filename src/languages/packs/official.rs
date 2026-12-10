mod github;

use std::{
    collections::{BTreeMap, HashSet},
    io::{Read, Write},
    path::PathBuf,
    sync::atomic::{AtomicBool, Ordering::Relaxed},
};

use serde::Deserialize;
use url::Url;

use super::{Catalog, NamedTempFile, Pack, Result, Sha256, ZIP_LIMIT, message, storage, valid_id};
use sha2::Digest;

const CATALOG_ASSET: &str = "pack-catalog-v2.json";
const CATALOG_LIMIT: u64 = 1024 * 1024;
const PACK_COUNT_LIMIT: usize = 256;
const BATCH_LIMIT: u64 = 256 * 1024 * 1024;

pub(crate) struct OfficialCatalog {
    pub(crate) packs: Vec<OfficialPack>,
    pub(crate) directory: PathBuf,
    portable: bool,
}

#[derive(Clone)]
pub(crate) struct OfficialPack {
    pub(crate) id: String,
    pub(crate) name: String,
    pub(crate) size: u64,
    dependencies: Vec<String>,
    digest: [u8; 32],
    url: Url,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum OfficialStatus {
    Available,
    Installed,
    Conflict,
}

impl OfficialPack {
    pub(crate) fn status(&self, installed: &Catalog) -> OfficialStatus {
        if installed
            .packs
            .iter()
            .any(|pack| pack.manifest.id == self.id && pack.digest() == &self.digest)
        {
            OfficialStatus::Installed
        } else if installed.present_ids.contains(&self.id) {
            OfficialStatus::Conflict
        } else {
            OfficialStatus::Available
        }
    }

    fn stage(
        &self,
        mut reader: impl Read,
        mut staging: NamedTempFile,
        cancel: &AtomicBool,
    ) -> Result<(Pack, NamedTempFile)> {
        let mut digest = Sha256::new();
        let mut buffer = [0; 32 * 1024];
        let mut received = 0;
        loop {
            check_cancelled(cancel)?;
            let count = reader.read(&mut buffer).map_err(message)?;
            if count == 0 {
                break;
            }
            received += count as u64;
            if received > self.size {
                return Err("The download is larger than expected.".into());
            }
            let chunk = &buffer[..count];
            staging.write_all(chunk).map_err(message)?;
            digest.update(chunk);
        }
        let actual: [u8; 32] = digest.finalize().into();
        if received != self.size || actual != self.digest {
            return Err("The download does not match GitHub's size or SHA-256 digest.".into());
        }
        let pack = Pack::open_archive(staging.path(), true)?;
        if pack.digest() != &self.digest
            || pack.manifest.schema != 2
            || pack.manifest.id != self.id
            || pack.manifest.name != self.name
            || pack.manifest.dependencies != self.dependencies
        {
            return Err("The ZIP manifest does not match the official pack catalog.".into());
        }
        staging.as_file().sync_all().map_err(message)?;
        Ok((pack, staging))
    }
}

impl OfficialCatalog {
    pub(crate) fn plan(
        &self,
        installed: &Catalog,
        selected: &HashSet<String>,
    ) -> Result<Vec<OfficialPack>> {
        let mut needed = HashSet::new();
        let mut visited = HashSet::new();
        let mut pending = selected.iter().map(String::as_str).collect::<Vec<_>>();
        while let Some(id) = pending.pop() {
            if !visited.insert(id) {
                continue;
            }
            let pack = self
                .packs
                .iter()
                .find(|pack| pack.id == id)
                .ok_or_else(|| format!("{id} is no longer in the official pack catalog."))?;
            match pack.status(installed) {
                OfficialStatus::Conflict => {
                    return Err(format!(
                        "A different copy of {} is present. Remove it before downloading.",
                        pack.name
                    ));
                }
                OfficialStatus::Available => {
                    needed.insert(pack.id.as_str());
                }
                OfficialStatus::Installed => {}
            }
            pending.extend(pack.dependencies.iter().map(String::as_str));
        }
        let plan = self
            .packs
            .iter()
            .filter(|pack| needed.contains(pack.id.as_str()))
            .cloned()
            .collect::<Vec<_>>();
        if plan.iter().map(|pack| pack.size).sum::<u64>() > BATCH_LIMIT {
            return Err("Select up to 256 MiB at a time.".into());
        }
        Ok(plan)
    }

    pub(crate) fn download(
        &self,
        selection: &[OfficialPack],
        cancel: &AtomicBool,
    ) -> Result<Catalog> {
        self.check_destination()?;
        check_cancelled(cancel)?;
        if !self.portable {
            std::fs::create_dir_all(&self.directory)
                .map_err(|error| format!("Could not open {}. {error}", self.directory.display()))?;
        }
        let agent = github::agent();
        let mut staged = BTreeMap::new();
        let selected = selection.iter().map(|pack| pack.id.clone()).collect();
        for pack in selection {
            check_cancelled(cancel)?;
            let staging = NamedTempFile::new_in(&self.directory).map_err(|error| {
                format!("Could not write to {}. {error}", self.directory.display())
            })?;
            let result = github::get(&agent, pack.url.clone(), "application/octet-stream")
                .and_then(|response| {
                    pack.stage(response.into_body().into_reader(), staging, cancel)
                });
            let staged_pack = result.map_err(|error| format!("{} · {error}", pack.name))?;
            staged.insert(pack.id.clone(), staged_pack);
        }
        check_cancelled(cancel)?;
        let _lock = storage::exclusive_lock(&self.directory)?;
        self.check_destination()?;
        let installed = storage::load_at(&self.directory, self.portable)?;
        let staged = self
            .plan(&installed, &selected)?
            .into_iter()
            .map(|pack| {
                let entry = staged
                    .remove(&pack.id)
                    .ok_or("The installed packs changed. Try the download again.")?;
                Ok((pack.id, entry))
            })
            .collect::<Result<_>>()?;
        check_cancelled(cancel)?;
        storage::commit_staged(&self.directory, installed, staged, false)
    }

    fn check_destination(&self) -> Result<()> {
        let (directory, portable) = storage::active_directory()?;
        if directory != self.directory || portable != self.portable {
            return Err("The language pack folder changed. Refresh the download list.".into());
        }
        Ok(())
    }
}

fn check_cancelled(cancel: &AtomicBool) -> Result<()> {
    if cancel.load(Relaxed) {
        return Err("Download cancelled.".into());
    }
    Ok(())
}

pub(crate) fn discover_packs() -> Result<OfficialCatalog> {
    let (directory, portable) = storage::active_directory()?;
    let agent = github::agent();
    let packs = match github::releases(&agent)?
        .into_iter()
        .filter(|release| {
            !release.draft
                && release.published_at.is_some()
                && release
                    .assets
                    .iter()
                    .any(|asset| asset.name == CATALOG_ASSET && asset.state == "uploaded")
        })
        .max_by(|left, right| left.published_at.cmp(&right.published_at))
    {
        Some(release) => {
            let (size, digest) = asset_metadata(&release, CATALOG_ASSET, CATALOG_LIMIT)?;
            let response = github::get(
                &agent,
                github::asset_url(&release.tag_name, CATALOG_ASSET),
                "application/octet-stream",
            )?;
            let bytes = github::read_bounded(response, size)?;
            if bytes.len() as u64 != size || Sha256::digest(&bytes)[..] != digest {
                return Err("The language pack catalog does not match GitHub's digest.".into());
            }
            parse_catalog(&bytes, &release)?
        }
        None => Vec::new(),
    };
    Ok(OfficialCatalog {
        packs,
        directory,
        portable,
    })
}

#[derive(Deserialize)]
struct Index {
    schema: u32,
    packs: Vec<Entry>,
}

#[derive(Deserialize)]
struct Entry {
    id: String,
    name: String,
    asset: String,
    size: u64,
    sha256: String,
    dependencies: Vec<String>,
}

fn parse_catalog(bytes: &[u8], release: &github::Release) -> Result<Vec<OfficialPack>> {
    let index: Index = serde_json::from_slice(bytes)
        .map_err(|error| format!("Invalid language pack catalog. {error}"))?;
    if index.schema != 1 || index.packs.len() > PACK_COUNT_LIMIT {
        return Err("Unsupported language pack catalog format.".into());
    }
    let mut ids = HashSet::new();
    let mut packs = Vec::new();
    for entry in index.packs {
        if !valid_id(&entry.id)
            || !ids.insert(entry.id.clone())
            || entry.name.trim().is_empty()
            || entry.name.len() > 256
            || entry.name.chars().any(char::is_control)
            || entry.asset != format!("unstaged-{}-wasm.zip", entry.id)
            || entry.dependencies.iter().collect::<HashSet<_>>().len() != entry.dependencies.len()
        {
            return Err("The language pack catalog contains invalid or duplicate metadata.".into());
        }
        let (size, digest) = asset_metadata(release, &entry.asset, ZIP_LIMIT)?;
        if entry.size != size || hex_digest(&entry.sha256) != Some(digest) {
            return Err(format!(
                "GitHub's asset metadata differs for {}.",
                entry.name
            ));
        }
        packs.push(OfficialPack {
            id: entry.id,
            name: entry.name,
            size,
            dependencies: entry.dependencies,
            digest,
            url: github::asset_url(&release.tag_name, &entry.asset),
        });
    }
    let mut resolved = HashSet::new();
    while resolved.len() < packs.len() {
        let previous_count = resolved.len();
        for pack in &packs {
            if pack
                .dependencies
                .iter()
                .all(|id| resolved.contains(id.as_str()))
            {
                resolved.insert(pack.id.as_str());
            }
        }
        if resolved.len() == previous_count {
            return Err("The language pack catalog has a missing or circular dependency.".into());
        }
    }
    packs.sort_by(|left, right| left.name.cmp(&right.name));
    Ok(packs)
}

fn asset_metadata(release: &github::Release, name: &str, limit: u64) -> Result<(u64, [u8; 32])> {
    release
        .assets
        .iter()
        .find(|asset| {
            asset.name == name && asset.state == "uploaded" && (1..=limit).contains(&asset.size)
        })
        .and_then(|asset| {
            let digest = hex_digest(asset.digest.as_deref()?.strip_prefix("sha256:")?)?;
            Some((asset.size, digest))
        })
        .ok_or_else(|| format!("GitHub did not provide valid size and digest metadata for {name}."))
}

fn hex_digest(hex: &str) -> Option<[u8; 32]> {
    if hex.len() != 64
        || !hex
            .bytes()
            .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
    {
        return None;
    }
    let mut digest = [0; 32];
    for (index, byte) in digest.iter_mut().enumerate() {
        *byte = u8::from_str_radix(&hex[index * 2..index * 2 + 2], 16).ok()?;
    }
    Some(digest)
}

#[cfg(test)]
mod tests;
