use super::{LineCounts, Repository, Result, SOURCE_LIMIT, wsl};
use std::io::{self, Read as _};
use std::path::{Component, Path, PathBuf};
use std::time::SystemTime;

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FileRevision(Revision);

#[derive(Clone, Debug, Eq, PartialEq)]
enum Revision {
    Wsl(Vec<u8>),
    Native {
        size: u64,
        modified: SystemTime,
        created: Option<SystemTime>,
        kind: std::fs::FileType,
        #[cfg(unix)]
        identity: (u64, u64, i64, i64),
    },
}

impl FileRevision {
    fn native(metadata: &std::fs::Metadata) -> Result<Self> {
        #[cfg(unix)]
        use std::os::unix::fs::MetadataExt;
        Ok(Self(Revision::Native {
            size: metadata.len(),
            modified: metadata.modified().map_err(|error| error.to_string())?,
            created: metadata.created().ok(),
            kind: metadata.file_type(),
            #[cfg(unix)]
            identity: (
                metadata.dev(),
                metadata.ino(),
                metadata.ctime(),
                metadata.ctime_nsec(),
            ),
        }))
    }

    fn wsl(reply: wsl::Reply) -> Result<Option<Self>> {
        if reply.code == 44 {
            return Ok(None);
        }
        let revision = reply.checked("check the WSL file revision", &[0])?;
        Ok(Some(Self(Revision::Wsl(revision))))
    }
}

impl Repository {
    pub(super) fn untracked_counts(&self, path: &str) -> Option<LineCounts> {
        let text = if let Some(wsl) = &self.wsl {
            let bytes = wsl
                .run(
                    self,
                    "untracked_source",
                    &[path, &(SOURCE_LIMIT + 1).to_string()],
                )
                .ok()?
                .checked("read the WSL untracked file", &[0])
                .ok()?;
            source_text(bytes).ok()?
        } else {
            let metadata = self.directory.join(path).symlink_metadata().ok()?;
            if metadata.file_type().is_symlink() {
                std::fs::read_link(self.directory.join(path))
                    .ok()?
                    .into_os_string()
                    .into_string()
                    .ok()?
            } else {
                if !metadata.is_file() || metadata.len() > SOURCE_LIMIT as u64 {
                    return None;
                }
                self.read_source(Path::new(path)).ok()?
            }
        };
        if text.as_bytes().contains(&0) {
            return None;
        }
        Some(LineCounts {
            added: text.lines().count(),
            removed: 0,
        })
    }

    pub fn read_source(&self, relative: &Path) -> Result<String> {
        validate_relative(relative)?;
        let bytes = if let Some(wsl) = &self.wsl {
            let path = relative.to_str().ok_or("Invalid WSL source path.")?;
            wsl.run(self, "source", &[path, &(SOURCE_LIMIT + 1).to_string()])?
                .checked("read the WSL source file", &[0])?
        } else {
            let (path, _) = self
                .native_source(relative)?
                .ok_or("The source file is missing.")?;
            let mut bytes = Vec::new();
            std::fs::File::open(path)
                .and_then(|file| file.take((SOURCE_LIMIT + 1) as u64).read_to_end(&mut bytes))
                .map_err(|error| error.to_string())?;
            bytes
        };
        source_text(bytes)
    }

    pub fn read_baseline_source(&self, relative: &Path) -> Result<String> {
        let name = relative.to_str().ok_or("Invalid baseline path.")?;
        let name = if cfg!(windows) && self.distro.is_none() {
            validate_relative(relative)?;
            std::borrow::Cow::Owned(name.replace('\\', "/"))
        } else {
            std::borrow::Cow::Borrowed(name)
        };
        if name.contains('\0') || name.split('/').any(|part| matches!(part, "" | "." | "..")) {
            return Err("The path is outside this worktree.".into());
        }
        let object = format!("{}:{name}", self.baseline());
        source_text(self.run_bounded(&["cat-file", "blob", &object], &[0], SOURCE_LIMIT)?)
    }

    pub fn file_revision(&self, relative: &Path) -> Result<Option<FileRevision>> {
        validate_relative(relative)?;
        if let Some(wsl) = &self.wsl {
            let path = relative.to_str().ok_or("Invalid WSL source path.")?;
            return FileRevision::wsl(wsl.run(self, "revision", &[path])?);
        }

        optional_file(self.directory.join(relative).symlink_metadata())?
            .as_ref()
            .map(FileRevision::native)
            .transpose()
    }

    pub fn source_revision(&self, relative: &Path) -> Result<Option<FileRevision>> {
        validate_relative(relative)?;
        if let Some(wsl) = &self.wsl {
            let path = relative.to_str().ok_or("Invalid WSL source path.")?;
            return FileRevision::wsl(wsl.run(self, "source_revision", &[path])?);
        }

        self.native_source(relative)?
            .map(|(_, metadata)| FileRevision::native(&metadata))
            .transpose()
    }

    pub fn language_root(&self, relative: &Path, markers: &[String]) -> Option<PathBuf> {
        validate_relative(relative).ok()?;
        let parent = relative.parent()?;
        let key = (parent.to_owned(), markers.to_vec());
        let mut roots = self.language_roots.lock().ok()?;
        if let Some(root) = roots.get(&key) {
            return root.clone();
        }
        let root = parent
            .ancestors()
            .find(|ancestor| {
                markers.iter().any(|marker| {
                    self.source_revision(&ancestor.join(marker))
                        .is_ok_and(|value| value.is_some())
                })
            })
            .map(Path::to_owned);
        // Keep marker lookups scoped to one worktree scan and bound large monorepos.
        if roots.len() == 128 {
            roots.clear();
        }
        roots.insert(key, root.clone());
        root
    }

    fn native_source(&self, relative: &Path) -> Result<Option<(PathBuf, std::fs::Metadata)>> {
        let root = self
            .directory
            .canonicalize()
            .map_err(|error| error.to_string())?;
        let Some(path) = optional_file(root.join(relative).canonicalize())? else {
            return Ok(None);
        };
        if !path.starts_with(&root) {
            return Err("The definition is outside this worktree.".into());
        }
        let Some(metadata) = optional_file(path.metadata())? else {
            return Ok(None);
        };
        if !metadata.is_file() {
            return Err("The source is not a regular file.".into());
        }
        Ok(Some((path, metadata)))
    }
}

fn source_text(bytes: Vec<u8>) -> Result<String> {
    if bytes.len() > SOURCE_LIMIT {
        return Err("The source exceeds the preview size limit.".into());
    }
    String::from_utf8(bytes).map_err(|_| "This source is unavailable as UTF-8 text.".into())
}

fn validate_relative(relative: &Path) -> Result<()> {
    if relative.as_os_str().is_empty()
        || relative
            .components()
            .any(|part| !matches!(part, Component::Normal(_)))
    {
        return Err("The path is outside this worktree.".into());
    }
    Ok(())
}

fn optional_file<T>(result: io::Result<T>) -> Result<Option<T>> {
    match result {
        Ok(value) => Ok(Some(value)),
        Err(error)
            if matches!(
                error.kind(),
                io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
            ) =>
        {
            Ok(None)
        }
        Err(error) => Err(error.to_string()),
    }
}
