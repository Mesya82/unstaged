use super::{Draft, Result};
use crate::app_data::data_directory;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read as _, Write as _};
use std::path::PathBuf;

const SCHEMA_VERSION: u32 = 1;
const DRAFT_LIMIT: usize = 8 * 1024 * 1024;

#[derive(Serialize, Deserialize)]
struct SavedDraft {
    version: u32,
    draft: Draft,
}

#[derive(Clone, Debug)]
pub struct Store {
    path: PathBuf,
}

impl Store {
    pub fn for_worktree(key: &str) -> Result<Self> {
        if key.is_empty() {
            return Err("The worktree has no review identity.".into());
        }
        let folder = data_directory("reviews")?;
        let digest = Sha256::digest(key);
        Ok(Self {
            path: folder.join(format!("{digest:x}.json")),
        })
    }

    pub fn load(&self) -> Result<Draft> {
        let file = match File::open(&self.path) {
            Ok(file) => file,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Draft::default()),
            Err(error) => return Err(format!("Could not open the review draft. {error}")),
        };
        let mut bytes = Vec::new();
        file.take((DRAFT_LIMIT + 1) as u64)
            .read_to_end(&mut bytes)
            .map_err(|error| format!("Could not read the review draft. {error}"))?;
        if bytes.len() > DRAFT_LIMIT {
            return Err("The saved review draft exceeds its storage limit.".into());
        }
        let saved: SavedDraft = serde_json::from_slice(&bytes)
            .map_err(|error| format!("Could not read the saved review draft. {error}"))?;
        if saved.version != SCHEMA_VERSION {
            return Err("This review draft uses an unsupported format.".into());
        }
        Ok(saved.draft)
    }

    pub fn save(&self, draft: &mut Draft) -> Result<()> {
        let folder = self
            .path
            .parent()
            .expect("review draft has a parent folder");
        let save_error = |error| format!("Could not save the review draft. {error}");
        fs::create_dir_all(folder).map_err(save_error)?;
        let lock = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(self.path.with_extension("lock"))
            .map_err(save_error)?;
        lock.lock().map_err(save_error)?;
        if self.load()?.revision != draft.revision {
            return Err("Another window saved this review. Reopen the worktree to load its latest comments.".into());
        }
        let revision = draft
            .revision
            .checked_add(1)
            .ok_or("No more review revisions are available.")?;
        let saved = SavedDraft {
            version: SCHEMA_VERSION,
            draft: Draft {
                revision,
                ..draft.clone()
            },
        };
        let bytes = serde_json::to_vec(&saved)
            .map_err(|error| format!("Could not encode the review draft. {error}"))?;
        if bytes.len() > DRAFT_LIMIT {
            return Err("The review draft exceeds its storage limit.".into());
        }
        let mut new_file = tempfile::NamedTempFile::new_in(folder).map_err(save_error)?;
        new_file.write_all(&bytes).map_err(save_error)?;
        new_file.as_file().sync_all().map_err(save_error)?;
        new_file
            .persist(&self.path)
            .map_err(|error| save_error(error.error))?;
        draft.revision = revision;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::review_notes::Anchor;

    #[test]
    fn round_trips_edits_and_rejects_a_stale_writer() {
        let temp = tempfile::tempdir().unwrap();
        let store = Store {
            path: temp.path().join("worktree.json"),
        };
        let mut first = store.load().unwrap();
        let mut second = store.load().unwrap();
        let id = first
            .add(
                Anchor::file("original.ts".into(), "a1".into()),
                "Check retry".into(),
            )
            .unwrap();
        store.save(&mut first).unwrap();
        second
            .add(
                Anchor::file("other.ts".into(), "a1".into()),
                "Concurrent edit".into(),
            )
            .unwrap();
        assert!(store.save(&mut second).is_err());
        assert_eq!(store.load().unwrap(), first);

        first.edit(id, "Check timeout".into()).unwrap();
        first
            .reattach(id, Anchor::file("moved.ts".into(), "b2".into()))
            .unwrap();
        store.save(&mut first).unwrap();
        let mut reopened = store.load().unwrap();
        assert_eq!(reopened.notes[0].original.path, "original.ts");
        assert_eq!(reopened.notes[0].anchor.path, "moved.ts");
        assert_eq!(reopened.notes[0].body, "Check timeout");
        reopened.delete(id).unwrap();
        store.save(&mut reopened).unwrap();
        assert!(store.load().unwrap().notes.is_empty());
    }

    #[test]
    fn simultaneous_saves_leave_one_complete_draft() {
        let temp = tempfile::tempdir().unwrap();
        let store = Store {
            path: temp.path().join("worktree.json"),
        };
        let ready = std::sync::Barrier::new(2);
        let save = |path: &str| {
            let mut draft = store.load().unwrap();
            draft
                .add(Anchor::file(path.into(), "a1".into()), "Check retry".into())
                .unwrap();
            ready.wait();
            store.save(&mut draft)
        };
        std::thread::scope(|scope| {
            let first = scope.spawn(|| save("first.ts"));
            let second = save("second.ts");
            assert_ne!(first.join().unwrap().is_ok(), second.is_ok());
        });
        assert_eq!(store.load().unwrap().notes.len(), 1);
    }
}
