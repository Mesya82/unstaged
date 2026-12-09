use super::*;
pub fn source_position(text: &str, origin: &Origin) -> Result<Value> {
    let line = origin
        .line
        .checked_sub(1)
        .ok_or("The diff has no source line here.")?;
    let current = text
        .lines()
        .nth(line)
        .ok_or("The file changed on disk. Reopen the worktree to refresh.")?;
    if current != origin.text {
        return Err("The file changed on disk. Reopen the worktree to refresh.".into());
    }
    let prefix = current
        .get(..origin.offset)
        .ok_or("The click did not land on a source character.")?;
    Ok(json!({ "line": line, "character": prefix.encode_utf16().count() }))
}

pub(super) fn file_uri(repo: &Repository, path: &Path) -> Result<Url> {
    if repo.distro.is_some() {
        // Linux paths arrive inside a Windows PathBuf. Preserve their Unix separators.
        let path = path
            .to_str()
            .ok_or("The WSL source path is not UTF-8.")?
            .replace('\\', "/");
        let mut uri = Url::parse("file:///").expect("literal file URL");
        uri.path_segments_mut()
            .expect("file URL has segments")
            .clear()
            .extend(path.trim_start_matches('/').split('/'));
        Ok(uri)
    } else {
        Url::from_file_path(path)
            .map_err(|_| "Could not make a file URI for the language server.".into())
    }
}

pub(super) fn is_relative_file(path: &Path) -> bool {
    !path.as_os_str().is_empty()
        && path
            .components()
            .all(|part| matches!(part, Component::Normal(_)))
}

pub(super) fn target_path(repo: &Repository, target: &str) -> Result<String> {
    let uri = Url::parse(target).map_err(|_| "The server returned an invalid definition URI.")?;
    let outside = || "The definition is outside this worktree.".to_owned();
    if uri.scheme() != "file" {
        return Err("The server returned a definition that is not a workspace file.".into());
    }
    let path = if repo.distro.is_some() {
        if uri.host().is_some() {
            return Err(outside());
        }
        let decoded = percent_encoding::percent_decode_str(uri.path())
            .decode_utf8()
            .map_err(|_| outside())?;
        if decoded.contains('\\') {
            return Err(outside());
        }
        PathBuf::from(decoded.as_ref())
    } else {
        uri.to_file_path().map_err(|_| outside())?
    };
    path.strip_prefix(&repo.directory)
        .ok()
        .filter(|path| is_relative_file(path))
        .and_then(Path::to_str)
        .filter(|path| !path.contains('\0'))
        .map(|path| path.replace('\\', "/"))
        .ok_or_else(outside)
}
