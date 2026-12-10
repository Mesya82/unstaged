use std::collections::{BTreeMap, HashSet, btree_map::Entry};
use std::fs::{self, File, OpenOptions};
use std::io::{self, Cursor, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use sha2::{Digest, Sha256};
use tempfile::NamedTempFile;
use zip::ZipArchive;

use super::manifest::Manifest;
use crate::{app_data::data_directory, repository::Result};

const ZIP_LIMIT: u64 = 64 * 1024 * 1024;
const ASSET_LIMIT: u64 = 24 * 1024 * 1024;
const MANIFEST_LIMIT: u64 = 64 * 1024;
const ENTRY_LIMIT: usize = 96;
const WASM_HEADER: &[u8; 8] = b"\x00asm\x01\x00\x00\x00";

pub struct Pack {
    pub manifest: Manifest,
    digest: [u8; 32],
    path: PathBuf,
    archive: Mutex<Option<ZipArchive<Cursor<Vec<u8>>>>>,
}

#[derive(Default)]
pub struct Catalog {
    pub generation: u64,
    pub(super) packs: Vec<Pack>,
    present_ids: HashSet<String>,
    pub problems: Vec<String>,
    pub portable: bool,
}

impl Catalog {
    pub(crate) fn installed(&self) -> impl ExactSizeIterator<Item = (&str, &str)> {
        self.packs
            .iter()
            .map(|pack| (pack.manifest.id.as_str(), pack.manifest.name.as_str()))
    }

    pub(crate) fn advance_generation(&mut self, previous: &Self) -> bool {
        let changed = !previous
            .packs
            .iter()
            .map(Pack::digest)
            .eq(self.packs.iter().map(Pack::digest));
        self.generation = previous.generation + u64::from(changed);
        changed
    }
}

impl Pack {
    pub(crate) fn open(path: &Path) -> Result<Self> {
        Self::open_archive(path, false)
    }

    fn open_archive(path: &Path, validate_modules: bool) -> Result<Self> {
        let mut file = File::open(path).map_err(message)?;
        if file.metadata().map_err(message)?.len() > ZIP_LIMIT {
            return Err("The language pack is larger than 64 MiB.".into());
        }
        let mut digest = Sha256::new();
        if io::copy(&mut (&mut file).take(ZIP_LIMIT + 1), &mut digest).map_err(message)? > ZIP_LIMIT
        {
            return Err("The language pack is larger than 64 MiB.".into());
        }
        check_directory(&mut file)?;
        file.seek(SeekFrom::Start(0)).map_err(message)?;
        let mut archive = ZipArchive::new(file).map_err(message)?;
        if archive.len() > ENTRY_LIMIT {
            return Err("The language pack has too many ZIP entries.".into());
        }
        let manifest_bytes = read_entry(&mut archive, "manifest.json", MANIFEST_LIMIT)?;
        let format: serde_json::Value = serde_json::from_slice(&manifest_bytes).map_err(message)?;
        if format["schema"].as_u64() == Some(1)
            && (format.get("target").is_some()
                || format["syntaxes"]
                    .as_array()
                    .is_some_and(|syntaxes| !syntaxes.is_empty()))
        {
            return Err("This pack uses a native grammar. Install its Wasm pack instead.".into());
        }
        let manifest: Manifest = serde_json::from_slice(&manifest_bytes).map_err(message)?;
        if !matches!(manifest.schema, 1 | 2)
            || !valid_id(&manifest.id)
            || manifest.name.trim().is_empty()
        {
            return Err("The language pack has an invalid ID, name, or manifest version.".into());
        }
        if manifest.syntaxes.is_empty() && manifest.profiles.is_empty() {
            return Err("The language pack contains no syntax or navigation profiles.".into());
        }
        for dependency in &manifest.dependencies {
            if !valid_id(dependency) || dependency == &manifest.id {
                return Err("The language pack has an invalid dependency.".into());
            }
        }
        let mut syntax_names = HashSet::new();
        let mut assets = HashSet::from(["manifest.json"]);
        for syntax in &manifest.syntaxes {
            syntax.validate().map_err(message)?;
            if !syntax_names.insert(&syntax.name) {
                return Err(format!("Duplicate syntax name {}.", syntax.name));
            }
            for name in syntax.assets() {
                assets.insert(name);
                let entry = archive.by_name(name).map_err(message)?;
                if !entry.is_file() || entry.is_symlink() || entry.size() > ASSET_LIMIT {
                    return Err(format!("Invalid language pack asset {name}."));
                }
            }
            let mut header = [0; WASM_HEADER.len()];
            archive
                .by_name(&syntax.wasm)
                .map_err(message)?
                .read_exact(&mut header)
                .map_err(message)?;
            if &header != WASM_HEADER {
                return Err(format!("{} is not a WebAssembly grammar.", syntax.wasm));
            }
        }
        validate_members(&mut archive, &assets)?;
        if validate_modules {
            for syntax in &manifest.syntaxes {
                let wasm = read_entry(&mut archive, &syntax.wasm, ASSET_LIMIT)?;
                syntax
                    .validate_module(&wasm)
                    .map_err(|error| format!("Invalid grammar {}. {error}", syntax.name))?;
            }
        }
        for profile in &manifest.profiles {
            profile.validate()?;
        }
        let mut profile_ids = HashSet::new();
        if manifest
            .profiles
            .iter()
            .any(|entry| !profile_ids.insert(&entry.id))
        {
            return Err("The language pack has duplicate server profile IDs.".into());
        }
        Ok(Self {
            manifest,
            digest: digest.finalize().into(),
            path: path.to_owned(),
            archive: Mutex::new(None),
        })
    }

    pub fn asset(&self, name: &str) -> Result<Vec<u8>> {
        let mut archive = self.archive.lock().map_err(message)?;
        if archive.is_none() {
            // Windows cannot replace an installed ZIP while another window keeps it open.
            let mut compressed = Vec::new();
            File::open(&self.path)
                .map_err(message)?
                .take(ZIP_LIMIT + 1)
                .read_to_end(&mut compressed)
                .map_err(message)?;
            let digest: [u8; 32] = Sha256::digest(&compressed).into();
            if compressed.len() as u64 > ZIP_LIMIT || digest != self.digest {
                return Err("The language pack changed while Unstaged was open.".into());
            }
            *archive = Some(ZipArchive::new(Cursor::new(compressed)).map_err(message)?);
        }
        read_entry(
            archive.as_mut().expect("language pack archive loaded"),
            name,
            ASSET_LIMIT,
        )
    }

    pub fn digest(&self) -> &[u8; 32] {
        &self.digest
    }
}

fn validate_members(archive: &mut ZipArchive<File>, assets: &HashSet<&str>) -> Result<()> {
    let names = archive.file_names().map(str::to_owned).collect::<Vec<_>>();
    for name in names {
        if assets.contains(name.as_str()) {
            continue;
        }
        if name == "licenses/"
            || (name.ends_with('/') && assets.iter().any(|asset| asset.starts_with(&name)))
        {
            let entry = archive.by_name(&name).map_err(message)?;
            if entry.is_dir() && !entry.is_symlink() {
                continue;
            }
        }
        let notice = matches!(name.as_str(), "LICENSE" | "LICENSE.txt" | "README.md")
            || name.strip_prefix("licenses/").is_some_and(|file| {
                file.ends_with(".txt")
                    && file.bytes().all(|byte| {
                        byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.')
                    })
            });
        if notice && std::str::from_utf8(&read_entry(archive, &name, MANIFEST_LIMIT)?).is_ok() {
            continue;
        }
        return Err(format!(
            "The language pack contains an unsupported file {name}."
        ));
    }
    Ok(())
}

pub(super) mod official;
mod storage;
#[cfg(test)]
use storage::*;
pub(crate) use storage::{install, load, remove};

fn check_directory(file: &mut File) -> Result<()> {
    // Bound the central directory before the ZIP library allocates its entry table.
    let end = file.seek(SeekFrom::End(0)).map_err(message)?;
    let tail_size = end.min(22 + u64::from(u16::MAX));
    file.seek(SeekFrom::Start(end - tail_size))
        .map_err(message)?;
    let mut tail = vec![0; tail_size as usize];
    file.read_exact(&mut tail).map_err(message)?;
    for (offset, record) in tail.windows(22).enumerate().rev() {
        if !record.starts_with(b"PK\x05\x06") {
            continue;
        }
        let short = |at| u16::from_le_bytes([record[at], record[at + 1]]);
        if offset + 22 + usize::from(short(20)) != tail.len() {
            continue;
        }
        let long =
            |at| u32::from_le_bytes([record[at], record[at + 1], record[at + 2], record[at + 3]]);
        let central_end = u64::from(long(16)) + u64::from(long(12));
        if short(4) == 0
            && short(6) == 0
            && short(8) == short(10)
            && usize::from(short(10)) <= ENTRY_LIMIT
            && long(12) <= 128 * 1024
            && central_end == end - tail_size + offset as u64
        {
            return Ok(());
        }
        break;
    }
    Err("Language packs must use a regular ZIP with at most 96 entries.".into())
}

fn read_entry(
    archive: &mut ZipArchive<impl Read + Seek>,
    name: &str,
    limit: u64,
) -> Result<Vec<u8>> {
    let file = archive.by_name(name).map_err(message)?;
    if !file.is_file() || file.is_symlink() || file.size() > limit {
        return Err(format!("Invalid language pack asset {name}."));
    }
    let mut bytes = Vec::new();
    file.take(limit + 1)
        .read_to_end(&mut bytes)
        .map_err(message)?;
    if bytes.len() as u64 > limit {
        return Err(format!("The language pack asset {name} is too large."));
    }
    Ok(bytes)
}

fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 60
        && id.as_bytes()[0].is_ascii_lowercase()
        && id
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-')
        && !matches!(id, "aux" | "con" | "nul" | "prn")
        && !(id.len() == 4
            && (id.starts_with("com") || id.starts_with("lpt"))
            && id.as_bytes()[3].is_ascii_digit())
}

fn message(error: impl std::fmt::Display) -> String {
    error.to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::io::Write;
    use zip::write::SimpleFileOptions;

    fn write_archive(
        directory: &Path,
        id: &str,
        manifest: serde_json::Value,
        assets: &[(&str, &[u8])],
    ) -> PathBuf {
        let path = directory.join(format!("{id}-input.zip"));
        let mut zip = zip::ZipWriter::new(File::create(&path).unwrap());
        zip.start_file("manifest.json", SimpleFileOptions::default())
            .unwrap();
        zip.write_all(&serde_json::to_vec(&manifest).unwrap())
            .unwrap();
        for (name, bytes) in assets {
            zip.start_file(name.to_string(), SimpleFileOptions::default())
                .unwrap();
            zip.write_all(bytes).unwrap();
        }
        zip.finish().unwrap();
        path
    }

    fn archive(directory: &Path, id: &str, dependencies: &[&str]) -> PathBuf {
        write_archive(
            directory,
            id,
            json!({
                "schema": 1,
                "id": id,
                "name": id,
                "dependencies": dependencies,
                "profiles": [{
                    "id": id, "name": id,
                    "files": [{"suffix": ".fixture", "language_id": "fixture"}],
                    "commands": {"unix": {"program": "fixture-lsp", "args": ["--stdio"]}}
                }]
            }),
            &[],
        )
    }

    #[test]
    fn installs_removes_and_keeps_dependencies_consistent() {
        let root = tempfile::tempdir().unwrap();
        let folder = root.path().join("installed");
        let language = archive(root.path(), "language", &[]);
        let framework = archive(root.path(), "framework", &["language"]);
        assert!(install_in(&folder, std::slice::from_ref(&framework)).is_err());
        assert!(load_from(&folder).unwrap().packs.is_empty());
        let old = install_in(&folder, std::slice::from_ref(&language)).unwrap();
        assert_eq!(old.packs.len(), 1);
        assert!(old.packs[0].asset("manifest.json").is_ok());
        assert_eq!(install_in(&folder, &[language]).unwrap().packs.len(), 1);
        let catalog = install_in(&folder, &[framework]).unwrap();
        assert_eq!(catalog.packs[0].manifest.id, "language");
        assert_eq!(catalog.packs[1].manifest.id, "framework");
        let cycle = archive(root.path(), "language", &["framework"]);
        assert!(install_in(&folder, &[cycle]).is_err());
        assert!(remove_from(&folder, "language").is_err());
        assert_eq!(remove_from(&folder, "framework").unwrap().packs.len(), 1);
        assert!(remove_from(&folder, "language").unwrap().packs.is_empty());
        assert!(old.packs[0].asset("manifest.json").is_ok());
    }

    #[test]
    fn installs_a_selection_in_dependency_order() {
        let root = tempfile::tempdir().unwrap();
        let folder = root.path().join("installed");
        let angular = archive(root.path(), "angular", &["typescript"]);
        let csharp = archive(root.path(), "csharp", &[]);
        let typescript = archive(root.path(), "typescript", &[]);

        assert!(install_in(&folder, &[angular.clone(), csharp.clone()]).is_err());
        assert!(load_from(&folder).unwrap().packs.is_empty());
        assert!(install_in(&folder, &[typescript.clone(), typescript.clone()]).is_err());
        assert!(load_from(&folder).unwrap().packs.is_empty());

        let catalog = install_in(&folder, &[angular, csharp, typescript]).unwrap();
        let ids = catalog
            .packs
            .iter()
            .map(|pack| pack.manifest.id.as_str())
            .collect::<Vec<_>>();
        assert_eq!(ids, ["csharp", "typescript", "angular"]);
        assert!(catalog.problems.is_empty());
    }

    #[test]
    fn loads_portable_archives_in_place_and_rejects_duplicate_ids() {
        let root = tempfile::tempdir().unwrap();
        let executable = root.path().join("unstaged.exe");
        assert!(load_portable(&executable).unwrap().is_none());
        let folder = root.path().join("language-packs");
        fs::create_dir(&folder).unwrap();
        assert!(load_portable(&executable).unwrap().unwrap().portable);

        let angular = archive(&folder, "angular", &["typescript"]);
        let missing = load_portable(&executable).unwrap().unwrap();
        assert!(missing.packs.is_empty());
        assert_eq!(missing.problems, ["angular needs typescript."]);

        let typescript = archive(&folder, "typescript", &[]);
        let catalog = load_portable(&executable).unwrap().unwrap();
        assert!(catalog.problems.is_empty());
        assert_eq!(catalog.packs[0].path, typescript);
        assert_eq!(catalog.packs[1].path, angular);
        assert!(catalog.packs[1].asset("manifest.json").is_ok());
        assert_eq!(fs::read_dir(&folder).unwrap().count(), 2);

        fs::copy(typescript, folder.join("typescript-copy.zip")).unwrap();
        let duplicate = load_portable(&executable).unwrap().unwrap();
        assert!(duplicate.packs.is_empty());
        assert_eq!(duplicate.problems.len(), 2);
        assert!(duplicate.problems[0].contains("Multiple ZIPs declare the pack typescript"));
    }

    #[test]
    fn keeps_a_valid_dependency_if_a_later_pack_cannot_be_committed() {
        let root = tempfile::tempdir().unwrap();
        let folder = root.path().join("installed");
        let framework = archive(root.path(), "framework", &["language"]);
        let language = archive(root.path(), "language", &[]);
        fs::create_dir_all(folder.join("framework.zip")).unwrap();

        let result = install_in(&folder, &[framework, language]).unwrap();
        assert_eq!(result.packs.len(), 1);
        assert_eq!(result.packs[0].manifest.id, "language");
        assert!(
            result
                .problems
                .iter()
                .any(|message| message.starts_with("Could not install framework."))
        );
    }

    #[test]
    fn rejects_native_or_undeclared_pack_payloads() {
        let root = tempfile::tempdir().unwrap();
        let old = write_archive(
            root.path(),
            "old",
            json!({
                "schema": 1, "id": "old", "name": "Old", "target": "x86_64-pc-windows-msvc",
                "syntaxes": [{"library": "grammar.dll", "symbol": "tree_sitter_example"}]
            }),
            &[("grammar.dll", b"MZ")],
        );
        assert!(
            Pack::open(&old)
                .err()
                .unwrap()
                .contains("Install its Wasm pack")
        );

        let manifest = json!({
            "schema": 2, "id": "example", "name": "Example",
            "syntaxes": [{"name": "example", "extensions": ["example"], "wasm": "example.wasm", "highlights": "highlights.scm"}]
        });
        let disguised = write_archive(
            root.path(),
            "disguised",
            manifest.clone(),
            &[("example.wasm", b"MZexample"), ("highlights.scm", b"")],
        );
        assert!(
            Pack::open(&disguised)
                .err()
                .unwrap()
                .contains("WebAssembly grammar")
        );

        let extra = write_archive(
            root.path(),
            "extra",
            manifest.clone(),
            &[
                ("example.wasm", WASM_HEADER),
                ("highlights.scm", b""),
                ("run.cmd", b"echo unexpected"),
            ],
        );
        assert!(
            Pack::open(&extra)
                .err()
                .unwrap()
                .contains("unsupported file run.cmd")
        );

        let incomplete = write_archive(
            root.path(),
            "incomplete",
            manifest,
            &[("example.wasm", WASM_HEADER), ("highlights.scm", b"")],
        );
        let folder = root.path().join("installed");
        let error = install_in(&folder, &[incomplete]).err().unwrap();
        assert!(error.contains("Invalid grammar example"));
        assert!(load_from(&folder).unwrap().packs.is_empty());
    }

    #[test]
    fn rejects_pack_ids_that_can_escape_the_install_folder() {
        for id in ["../escape", "something/else", "con", "lpt2", "bad:name", ""] {
            assert!(!valid_id(id));
        }
        assert!(valid_id("typescript-2"));
    }
}
