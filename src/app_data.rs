use std::env;
use std::path::PathBuf;

const APP_DIRECTORY: &str = if cfg!(windows) {
    "Unstaged"
} else {
    "unstaged"
};

fn directory(name: &str) -> Option<PathBuf> {
    env::var_os(name)
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
}

pub(crate) fn data_directory(subdirectory: &str) -> Result<PathBuf, String> {
    let base = if cfg!(target_os = "windows") {
        directory("LOCALAPPDATA")
    } else if cfg!(target_os = "macos") {
        directory("HOME").map(|home| home.join("Library/Application Support"))
    } else {
        directory("XDG_DATA_HOME")
            .or_else(|| directory("HOME").map(|home| home.join(".local/share")))
    };
    base.map(|path| path.join(APP_DIRECTORY).join(subdirectory))
        .ok_or_else(|| "Could not locate the local application data folder.".into())
}

pub(crate) fn windows_npm_roots() -> impl Iterator<Item = PathBuf> {
    directory("LOCALAPPDATA")
        .map(|base| base.join(APP_DIRECTORY).join("tools/node/node_modules"))
        .into_iter()
        .chain(directory("APPDATA").map(|base| base.join("npm/node_modules")))
}
