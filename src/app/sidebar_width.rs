use std::{
    fs::{self, File},
    io::{Read, Write},
    path::{Path, PathBuf},
};

use gpui_kit::{Context, Pixels, px};
use sha2::{Digest, Sha256};

use super::Review;
use crate::app_data::data_directory;

pub(super) fn layout(
    preferred: Option<Pixels>,
    available: Pixels,
) -> (Pixels, std::ops::Range<Pixels>) {
    let min = px(208.).min(available * 0.4);
    let max = (available * 0.6).min((available - px(392.)).max(min));
    (preferred.unwrap_or(px(272.)).clamp(min, max), min..max)
}

// GPUI reports drag completion even when the divider is already at its limit.
pub(super) fn divider_moved(before: Pixels, after: Pixels, scale: f32) -> bool {
    (before * scale).round() != (after * scale).round()
}

fn path(folder: &Path, key: &str) -> PathBuf {
    folder.join(format!("{:x}.json", Sha256::digest(key)))
}

fn read_width(path: &Path) -> Option<f32> {
    let file = File::open(path).ok()?;
    let width: f32 = serde_json::from_reader(file.take(64)).ok()?;
    (width.is_finite() && width > 0.).then_some(width)
}

pub(super) fn load(key: &str) -> Option<Pixels> {
    let folder = data_directory("sidebar-widths").ok()?;
    read_width(&path(&folder, key)).map(px)
}

fn save(folder: &Path, key: &str, width: f32) -> std::io::Result<()> {
    fs::create_dir_all(folder)?;
    let mut file = tempfile::NamedTempFile::new_in(folder)?;
    write!(file, "{width}")?;
    file.persist(path(folder, key))?;
    Ok(())
}

impl Review {
    pub(super) fn remember_sidebar_width(&mut self, width: Pixels, cx: &mut Context<Self>) {
        let Some(repo) = &self.worktree.repo else {
            return;
        };
        let key = repo.label();
        self.worktree.sidebar_width = Some(width);
        let previous = self.worktree.width_save.take();
        self.worktree.width_save = Some(cx.background_executor().spawn(async move {
            if let Some(previous) = previous {
                previous.await;
            }
            if let Err(error) = data_directory("sidebar-widths").and_then(|folder| {
                save(&folder, &key, width.into()).map_err(|error| error.to_string())
            }) {
                eprintln!("Could not save sidebar width. {error}");
            }
        }));
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn narrow_layout_preserves_the_preference() {
        let preferred = Some(px(500.));
        assert_eq!(layout(None, px(1120.)).0, px(272.));
        let (displayed, range) = layout(preferred, px(700.));
        assert_eq!(displayed, px(308.));
        assert!(!divider_moved(displayed, range.end, 1.));
        assert!(!divider_moved(px(308.1), px(308.), 1.25));
        assert!(divider_moved(displayed, px(280.), 1.));
        assert_eq!(layout(preferred, px(1120.)).0, px(500.));
    }

    #[test]
    fn widths_persist_independently_per_worktree() {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path();
        let a = "WSL · Ubuntu  ·  /project";
        let b = "WSL · Debian  ·  /project";
        save(folder, a, 410.5).unwrap();
        assert_eq!(read_width(&path(folder, b)), None);
        save(folder, b, 325.).unwrap();
        assert_eq!(read_width(&path(folder, a)), Some(410.5));
        assert_eq!(read_width(&path(folder, b)), Some(325.));
        fs::write(path(folder, b), "null").unwrap();
        assert_eq!(read_width(&path(folder, b)), None);
    }
}
