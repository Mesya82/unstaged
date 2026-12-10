use std::io::Cursor;

use serde_json::{Value, json};
use zip::{ZipWriter, write::SimpleFileOptions};

use super::*;

fn zip_bytes(id: &str, dependencies: &[&str]) -> Vec<u8> {
    let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
    zip.start_file("manifest.json", SimpleFileOptions::default())
        .unwrap();
    serde_json::to_writer(
        &mut zip,
        &json!({
            "schema": 2, "id": id, "name": id, "dependencies": dependencies,
            "profiles": [{
                "id": id, "name": id,
                "files": [{"suffix": ".example", "language_id": "example"}],
                "commands": {"unix": {"program": "example-lsp"}}
            }]
        }),
    )
    .unwrap();
    zip.finish().unwrap().into_inner()
}

fn entry(id: &str, dependencies: &[&str], bytes: &[u8]) -> Value {
    json!({
        "id": id, "name": id, "dependencies": dependencies,
        "asset": format!("unstaged-{id}-wasm.zip"),
        "size": bytes.len(), "sha256": format!("{:x}", Sha256::digest(bytes)),
    })
}

fn catalog_data(entries: &[Value]) -> (Vec<u8>, github::Release) {
    let release = github::Release {
        tag_name: "packs-1".into(),
        draft: false,
        published_at: Some("2026-12-10T00:00:00Z".into()),
        assets: entries
            .iter()
            .map(|entry| github::Asset {
                name: entry["asset"].as_str().unwrap().into(),
                size: entry["size"].as_u64().unwrap(),
                digest: Some(format!("sha256:{}", entry["sha256"].as_str().unwrap())),
                state: "uploaded".into(),
            })
            .collect(),
    };
    (
        serde_json::to_vec(&json!({"schema": 1, "packs": entries})).unwrap(),
        release,
    )
}

#[test]
fn plans_new_packs_from_catalog_and_installs_dependencies_in_order() {
    let directory = tempfile::tempdir().unwrap();
    let language = zip_bytes("example", &[]);
    let framework = zip_bytes("dialect", &["example"]);
    let (index, release) = catalog_data(&[
        entry("dialect", &["example"], &framework),
        entry("example", &[], &language),
    ]);
    let catalog = OfficialCatalog {
        packs: parse_catalog(&index, &release).unwrap(),
        directory: directory.path().into(),
        portable: true,
    };
    let selected = HashSet::from(["dialect".into()]);
    let plan = catalog.plan(&Catalog::default(), &selected).unwrap();
    assert_eq!(
        plan.iter().map(|pack| pack.id.as_str()).collect::<Vec<_>>(),
        ["dialect", "example"]
    );
    let stage = |pack: &OfficialPack, bytes: Vec<u8>| {
        pack.stage(
            Cursor::new(bytes),
            NamedTempFile::new_in(directory.path()).unwrap(),
            &AtomicBool::new(false),
        )
        .unwrap()
    };
    let staged = BTreeMap::from([
        ("dialect".into(), stage(&plan[0], framework)),
        ("example".into(), stage(&plan[1], language)),
    ]);
    let installed = storage::load_at(directory.path(), true).unwrap();
    let installed = storage::commit_staged(directory.path(), installed, staged, false).unwrap();
    assert_eq!(
        installed.installed().map(|(id, _)| id).collect::<Vec<_>>(),
        ["example", "dialect"]
    );
    assert!(installed.portable && installed.problems.is_empty());
    assert!(catalog.plan(&installed, &selected).unwrap().is_empty());
}

#[test]
fn rejects_forged_catalog_assets_and_missing_dependencies() {
    let (index, mut release) = catalog_data(&[entry("dialect", &["example"], b"dialect")]);
    assert!(
        parse_catalog(&index, &release)
            .err()
            .unwrap()
            .contains("dependency")
    );
    release.assets[0].digest = Some(format!("sha256:{}", "0".repeat(64)));
    assert!(
        parse_catalog(&index, &release)
            .err()
            .unwrap()
            .contains("differs")
    );
}

#[test]
fn rejects_modified_or_cancelled_downloads_and_preserves_a_portable_copy() {
    let directory = tempfile::tempdir().unwrap();
    let bytes = zip_bytes("example", &[]);
    let (index, release) = catalog_data(&[entry("example", &[], &bytes)]);
    let pack = parse_catalog(&index, &release).unwrap().pop().unwrap();
    let mut tampered = bytes.clone();
    tampered[0] ^= 1;
    for (input, cancelled, error) in [
        (tampered, false, "digest"),
        (bytes.clone(), true, "cancelled"),
    ] {
        let staging = NamedTempFile::new_in(directory.path()).unwrap();
        assert!(
            pack.stage(Cursor::new(input), staging, &AtomicBool::new(cancelled))
                .err()
                .unwrap()
                .contains(error)
        );
        assert!(
            std::fs::read_dir(directory.path())
                .unwrap()
                .next()
                .is_none()
        );
    }
    let existing = directory.path().join("custom-name.zip");
    let custom = zip_bytes("example", &["extra"]);
    std::fs::write(&existing, &custom).unwrap();
    let installed = storage::load_at(directory.path(), true).unwrap();
    assert!(pack.status(&installed) == OfficialStatus::Conflict);
    let staged = pack
        .stage(
            Cursor::new(bytes),
            NamedTempFile::new_in(directory.path()).unwrap(),
            &AtomicBool::new(false),
        )
        .unwrap();
    assert!(
        storage::commit_staged(
            directory.path(),
            installed,
            BTreeMap::from([(pack.id, staged)]),
            false
        )
        .is_err()
    );
    assert_eq!(std::fs::read(existing).unwrap(), custom);
    assert!(!directory.path().join("example.zip").exists());
}
