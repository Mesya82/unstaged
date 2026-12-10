mod lsp;
mod manifest;
mod packs;
mod syntax;
mod wasm;

use crate::repository::{FileRevision, OUTDATED, Repository, Result};
pub(crate) use lsp::{Definition, Origin, Project, Session, source_position};
pub(crate) use packs::official::{OfficialCatalog, OfficialStatus, discover_packs};
pub(crate) use packs::{Catalog, install, load, remove};
use std::path::Path;

pub(crate) fn language_for(path: &str, repo: &Repository, catalog: &Catalog) -> String {
    syntax::language_for(path, repo, &catalog.packs, catalog.generation)
}

pub(crate) fn has_navigation(catalog: &Catalog, repo: &Repository, path: &str) -> bool {
    catalog
        .packs
        .iter()
        .flat_map(|pack| &pack.manifest.profiles)
        .any(|profile| profile.supports_repo(repo) && profile.potential_match(path))
}

pub(crate) fn find_project(
    catalog: &Catalog,
    repo: &Repository,
    path: &str,
    revision: &FileRevision,
    origin: Option<&Origin>,
) -> Result<Option<Project>> {
    let mut source = None;
    for profile in catalog
        .packs
        .iter()
        .rev()
        .flat_map(|pack| &pack.manifest.profiles)
    {
        if !profile.potential_match(path) {
            continue;
        }
        let cached_source = &mut source;
        let load_source = move || {
            let cached_source = cached_source;
            if cached_source.is_none() {
                let relative = Path::new(path);
                if repo.source_revision(relative)?.as_ref() != Some(revision) {
                    return Err(OUTDATED.into());
                }
                *cached_source = Some(repo.read_source(relative)?);
            }
            Ok(cached_source.as_deref().expect("language document loaded"))
        };
        if let Some(project) = profile.resolve_at(repo, path, origin, load_source)? {
            return Ok(Some(project));
        }
    }
    Ok(None)
}
