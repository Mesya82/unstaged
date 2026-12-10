use super::*;
pub(crate) fn load() -> Result<Catalog> {
    let executable = std::env::current_exe().map_err(message)?;
    if let Some(catalog) = load_portable(&executable)? {
        return Ok(catalog);
    }
    load_from(&data_directory("language-packs")?)
}

pub(crate) fn install(paths: &[PathBuf]) -> Result<Catalog> {
    install_in(&data_directory("language-packs")?, paths)
}

pub(crate) fn remove(id: &str) -> Result<Catalog> {
    remove_from(&data_directory("language-packs")?, id)
}

pub(super) fn active_directory() -> Result<(PathBuf, bool)> {
    let portable = std::env::current_exe()
        .map_err(message)?
        .with_file_name("language-packs");
    if portable.try_exists().map_err(message)? {
        return Ok((portable, true));
    }
    Ok((data_directory("language-packs")?, false))
}

pub(super) fn load_portable(executable: &Path) -> Result<Option<Catalog>> {
    let directory = executable.with_file_name("language-packs");
    match fs::read_dir(directory) {
        Ok(entries) => read_catalog(entries, true).map(Some),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(format!(
            "Could not open the portable language-packs folder. {error}"
        )),
    }
}

pub(super) fn load_from(directory: &Path) -> Result<Catalog> {
    load_at(directory, false)
}

pub(super) fn load_at(directory: &Path, portable: bool) -> Result<Catalog> {
    match fs::read_dir(directory) {
        Ok(entries) => read_catalog(entries, portable),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Catalog {
            portable,
            ..Catalog::default()
        }),
        Err(error) => Err(message(error)),
    }
}

pub(super) fn read_catalog(entries: fs::ReadDir, portable: bool) -> Result<Catalog> {
    let mut catalog = Catalog {
        portable,
        ..Catalog::default()
    };
    let mut candidates = BTreeMap::new();
    for entry in entries {
        let entry = entry.map_err(message)?;
        let path = entry.path();
        if path.extension().is_none_or(|ext| ext != "zip") {
            continue;
        }
        let result = if !entry.file_type().map_err(message)?.is_file() {
            Err("Expected a regular ZIP file.".into())
        } else if portable {
            Pack::open_archive(&path, true)
        } else {
            Pack::open(&path)
        };
        match result {
            Ok(pack)
                if portable
                    || path
                        .file_stem()
                        .is_some_and(|stem| stem == pack.manifest.id.as_str()) =>
            {
                catalog.present_ids.insert(pack.manifest.id.clone());
                match candidates.entry(pack.manifest.id.clone()) {
                    Entry::Vacant(slot) => {
                        slot.insert(Some(pack));
                    }
                    Entry::Occupied(mut slot) => {
                        if slot.insert(None).is_some() {
                            catalog.problems.push(format!(
                                "Multiple ZIPs declare the pack {}. Keep one ZIP for this pack.",
                                slot.key(),
                            ));
                        }
                    }
                }
            }
            Ok(_) => catalog.problems.push(format!(
                "{}: The ZIP filename and manifest ID differ.",
                entry.file_name().to_string_lossy()
            )),
            Err(error) => catalog
                .problems
                .push(format!("{}: {error}", entry.file_name().to_string_lossy())),
        }
    }
    let mut candidates = candidates.into_values().flatten().collect::<Vec<_>>();
    while let Some(index) = candidates.iter().position(|pack| {
        pack.manifest.dependencies.iter().all(|id| {
            catalog
                .packs
                .iter()
                .any(|dependency| &dependency.manifest.id == id)
        })
    }) {
        let pack = candidates.remove(index);
        if let Some(other) = conflicting_pack(&pack, &catalog) {
            catalog.problems.push(format!(
                "{} duplicates a grammar or server profile from {}.",
                pack.manifest.name, other
            ));
        } else {
            catalog.packs.push(pack);
        }
    }
    catalog.problems.extend(candidates.into_iter().map(|pack| {
        format!(
            "{} needs {}.",
            pack.manifest.name,
            pack.manifest.dependencies.join(", ")
        )
    }));
    Ok(catalog)
}

pub(super) fn install_in(directory: &Path, paths: &[PathBuf]) -> Result<Catalog> {
    fs::create_dir_all(directory).map_err(message)?;
    let _lock = exclusive_lock(directory)?;
    let catalog = load_from(directory)?;
    let mut selected = BTreeMap::new();
    for path in paths {
        let (pack, staging) = stage_pack(directory, path).map_err(|error| {
            format!(
                "{} — {error}",
                path.file_name()
                    .unwrap_or(path.as_os_str())
                    .to_string_lossy()
            )
        })?;
        let id = pack.manifest.id.clone();
        if selected.insert(id.clone(), (pack, staging)).is_some() {
            return Err(format!("Choose one ZIP for {id}."));
        }
    }
    commit_staged(directory, catalog, selected, true)
}

pub(super) fn commit_staged(
    directory: &Path,
    mut catalog: Catalog,
    mut selected: BTreeMap<String, (Pack, NamedTempFile)>,
    replace_existing: bool,
) -> Result<Catalog> {
    if !replace_existing
        && let Some(id) = selected.keys().find(|id| catalog.present_ids.contains(*id))
    {
        return Err(format!(
            "A ZIP for {id} is already in the language-packs folder."
        ));
    }
    let portable = catalog.portable;
    let mut graph = catalog
        .packs
        .iter()
        .filter(|pack| !selected.contains_key(&pack.manifest.id))
        .chain(selected.values().map(|(pack, _)| pack))
        .collect::<Vec<_>>();
    let mut available = HashSet::new();
    let mut order = Vec::new();
    while !graph.is_empty() {
        let Some(index) = graph.iter().position(|pack| {
            pack.manifest
                .dependencies
                .iter()
                .all(|id| available.contains(id.as_str()))
        }) else {
            for pack in &graph {
                if let Some(dependency) = pack.manifest.dependencies.iter().find(|id| {
                    !available.contains(id.as_str())
                        && !graph.iter().any(|entry| &entry.manifest.id == *id)
                }) {
                    return Err(format!(
                        "Select {dependency} along with {}.",
                        pack.manifest.name
                    ));
                }
            }
            return Err("The language packs would create a dependency cycle.".into());
        };
        let pack = graph.remove(index);
        let id = &pack.manifest.id;
        available.insert(id.as_str());
        if selected.contains_key(id) {
            order.push(id.clone());
        }
    }

    // Validate the whole selection before writing any ZIP. Each committed prefix
    // remains usable if a later replacement fails.
    let mut commits = Vec::new();
    for id in order {
        let (pack, staging) = selected.remove(&id).expect("planned language pack");
        if let Some(other) = conflicting_pack(&pack, &catalog) {
            return Err(format!(
                "{} duplicates a grammar or server profile from {other}.",
                pack.manifest.name
            ));
        }
        catalog.packs.retain(|entry| entry.manifest.id != id);
        commits.push((
            directory.join(format!("{id}.zip")),
            staging,
            pack.manifest.name.clone(),
        ));
        catalog.packs.push(pack);
    }
    for (destination, staging, name) in commits {
        let result = if replace_existing {
            staging.persist(destination)
        } else {
            staging.persist_noclobber(destination)
        };
        if let Err(error) = result {
            let mut catalog = load_at(directory, portable)?;
            catalog
                .problems
                .push(format!("Could not install {name}. {error}"));
            return Ok(catalog);
        }
    }
    load_at(directory, portable)
}

pub(super) fn stage_pack(directory: &Path, path: &Path) -> Result<(Pack, NamedTempFile)> {
    let mut source = File::open(path).map_err(message)?;
    if !source.metadata().map_err(message)?.is_file() {
        return Err("Choose a language pack ZIP file.".into());
    }
    let mut staging = NamedTempFile::new_in(directory).map_err(message)?;
    if io::copy(&mut (&mut source).take(ZIP_LIMIT + 1), &mut staging).map_err(message)? > ZIP_LIMIT
    {
        return Err("The language pack is larger than 64 MiB.".into());
    }
    drop(source);
    let pack = Pack::open_archive(staging.path(), true)?;
    staging.as_file().sync_all().map_err(message)?;
    Ok((pack, staging))
}

pub(super) fn remove_from(directory: &Path, id: &str) -> Result<Catalog> {
    if !valid_id(id) {
        return Err("Invalid language pack ID.".into());
    }
    let _lock = exclusive_lock(directory)?;
    let catalog = load_from(directory)?;
    if let Some(dependant) = catalog.packs.iter().find(|pack| {
        pack.manifest
            .dependencies
            .iter()
            .any(|dependency| dependency == id)
    }) {
        return Err(format!("Remove {} first.", dependant.manifest.name));
    }
    match fs::remove_file(directory.join(format!("{id}.zip"))) {
        Ok(()) => load_from(directory),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(catalog),
        Err(error) => Err(message(error)),
    }
}

pub(super) fn exclusive_lock(directory: &Path) -> Result<File> {
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(directory.join(".write-lock"))
        .map_err(message)?;
    file.lock().map_err(message)?;
    Ok(file)
}

pub(super) fn conflicting_pack<'a>(pack: &Pack, catalog: &'a Catalog) -> Option<&'a str> {
    catalog
        .packs
        .iter()
        .find(|other| {
            other.manifest.id != pack.manifest.id
                && (pack.manifest.syntaxes.iter().any(|syntax| {
                    other
                        .manifest
                        .syntaxes
                        .iter()
                        .any(|entry| entry.name == syntax.name)
                }) || pack.manifest.profiles.iter().any(|profile| {
                    other
                        .manifest
                        .profiles
                        .iter()
                        .any(|entry| entry.id == profile.id)
                }))
        })
        .map(|other| other.manifest.name.as_str())
}
