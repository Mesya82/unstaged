#![cfg(target_os = "linux")]

use std::{
    fs, io,
    path::{Path, PathBuf},
    process::{Child, Command},
    thread,
    time::{Duration, Instant},
};

#[derive(serde::Deserialize)]
struct RecentFolder {
    directory: PathBuf,
}

struct Instance(Child);

impl Instance {
    fn launch(worktree: &Path, data: &Path) -> Self {
        Self(
            Command::new(env!("CARGO_BIN_EXE_unstaged"))
                .arg(worktree)
                .env("XDG_DATA_HOME", data)
                .env_remove("DISPLAY")
                .env_remove("WAYLAND_DISPLAY")
                .env_remove("WAYLAND_SOCKET")
                .spawn()
                .unwrap(),
        )
    }

    fn assert_running(&mut self) {
        assert_eq!(self.0.try_wait().unwrap(), None, "Unstaged exited early");
    }
}

impl Drop for Instance {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

#[test]
fn the_same_executable_opens_independent_worktrees() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let data = root.join("app-data");
    let worktrees = [root.join("first"), root.join("second")];
    for path in &worktrees {
        let status = Command::new("git")
            .args(["init", "--quiet", "--template="])
            .arg(path)
            .status()
            .unwrap();
        assert!(status.success());
        fs::write(path.join("change.txt"), "An untracked change\n").unwrap();
    }

    let mut first = Instance::launch(&worktrees[0], &data);
    let mut second = Instance::launch(&worktrees[1], &data);
    let recent_path = data.join("unstaged/recent-folders/folders.json");
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        first.assert_running();
        second.assert_running();
        let recent: Vec<RecentFolder> = match fs::read(&recent_path) {
            Ok(bytes) => serde_json::from_slice(&bytes).unwrap(),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Vec::new(),
            Err(error) => panic!("Could not read recent folders: {error}"),
        };
        if worktrees
            .iter()
            .all(|path| recent.iter().any(|entry| &entry.directory == path))
        {
            break;
        }
        assert!(Instant::now() < deadline, "Both worktrees should open");
        thread::sleep(Duration::from_millis(25));
    }

    drop(first);
    second.assert_running();
}
