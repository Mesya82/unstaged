#!/usr/bin/env python3
"""Package Windows and Linux binaries, corresponding source, and optional language packs."""

import argparse
import hashlib
import io
import json
import re
import shutil
import tarfile
import tomllib
import unicodedata
from pathlib import Path
from zipfile import ZIP_DEFLATED, ZipFile

ROOT = Path(__file__).resolve().parents[1]
ZIP_LIMIT = 64 * 1024 * 1024
CATALOG_LIMIT = 1024 * 1024


def valid_id(value: object) -> bool:
    return (
        isinstance(value, str)
        and re.fullmatch(r"[a-z][a-z0-9-]{0,59}", value) is not None
        and value not in {"aux", "con", "nul", "prn"}
        and re.fullmatch(r"(?:com|lpt)[0-9]", value) is None
    )


def pack_catalog(paths: list[Path]) -> bytes:
    if not paths or len(paths) > 256:
        raise ValueError("A release must contain between 1 and 256 language packs.")
    entries = []
    for path in paths:
        size = path.stat().st_size
        if not 0 < size <= ZIP_LIMIT:
            raise ValueError(f"Invalid language pack size: {path}")
        with ZipFile(path) as archive:
            manifests = [entry for entry in archive.infolist() if entry.filename == "manifest.json"]
            if len(manifests) != 1 or manifests[0].file_size > 64 * 1024:
                raise ValueError(f"Invalid language pack manifest: {path}")
            manifest = json.loads(archive.read(manifests[0]))
        if not isinstance(manifest, dict):
            raise ValueError(f"Invalid language pack manifest: {path}")
        pack_id, name = manifest.get("id"), manifest.get("name")
        dependencies = manifest.get("dependencies", [])
        if (
            type(manifest.get("schema")) is not int or manifest["schema"] != 2
            or not valid_id(pack_id) or path.name != f"unstaged-{pack_id}-wasm.zip"
            or not isinstance(name, str) or not name.strip()
            or any(unicodedata.category(char) == "Cc" for char in name)
            or len(name.encode("utf-8")) > 256
            or not isinstance(dependencies, list)
            or any(not valid_id(dep) for dep in dependencies)
            or len(set(dependencies)) != len(dependencies)
        ):
            raise ValueError(f"Invalid language pack metadata: {path}")
        with path.open("rb") as asset:
            digest = hashlib.file_digest(asset, "sha256").hexdigest()
        entries.append(dict(id=pack_id, name=name, asset=path.name, size=size,
                            sha256=digest, dependencies=dependencies))

    ids = {entry["id"] for entry in entries}
    if len(ids) != len(entries):
        raise ValueError("Duplicate language pack IDs.")
    remaining = {entry["id"]: set(entry["dependencies"]) for entry in entries}
    if any(not dependencies <= ids for dependencies in remaining.values()):
        raise ValueError("A language pack dependency is missing.")
    while remaining:
        ready = {pack_id for pack_id, dependencies in remaining.items() if not dependencies}
        if not ready:
            raise ValueError("Language pack dependencies contain a cycle.")
        remaining = {pack_id: dependencies - ready for pack_id, dependencies in remaining.items()
                     if pack_id not in ready}
    result = (json.dumps({"schema": 1, "packs": entries}, ensure_ascii=False, indent=2) + "\n").encode("utf-8")
    if len(result) > CATALOG_LIMIT:
        raise ValueError("The language pack catalog is too large.")
    return result


def third_party_notices(path: Path, project: str, platform: str) -> str:
    report = json.loads(path.read_text(encoding="utf-8"))
    sections = []
    for license_entry in report["licenses"]:
        used_by = []
        for dependency in license_entry["used_by"]:
            crate = dependency["crate"]
            name, version = crate["name"], crate["version"]
            if name != project:
                used_by.append(f"{name} {version} (https://crates.io/crates/{name}/{version})")
        if used_by:
            sections.append("\n".join([license_entry["name"], *used_by, "", license_entry["text"]]))
    if not sections:
        raise ValueError(f"The {platform} dependency license report is empty.")
    return f"Third-party notices for the {platform} x64 build\n\n" + "\n\n".join(sections) + "\n"


def package(inputs: Path, output: Path) -> None:
    project = tomllib.loads((ROOT / "Cargo.toml").read_text(encoding="utf-8"))["package"]
    if not project.get("license"):
        raise ValueError("Declare the project license in Cargo.toml before packaging a release.")
    windows = inputs / "bin" / f"{project['name']}.exe"
    linux = inputs / "bin" / project["name"]
    license_path = ROOT / "LICENSE"
    readme = ROOT / "README.md"
    source = inputs / f"{project['name']}-source.tar.gz"
    packs = sorted((inputs / "packs").glob("unstaged-*-wasm.zip"))
    for path in [windows, linux, license_path, readme, source, *packs]:
        if not path.is_file() or path.stat().st_size == 0:
            raise ValueError(f"Missing or empty release input: {path}")
    catalog = pack_catalog(packs)
    windows_notices = third_party_notices(inputs / "windows.json", project["name"], "Windows")
    linux_notices = third_party_notices(inputs / "linux.json", project["name"], "Linux")
    source_info = f"Download {source.name} alongside this archive for the corresponding source.\n"

    output.mkdir(parents=True)
    archive_path = output / f"{project['name']}-windows-x64.zip"
    with ZipFile(archive_path, "w", compression=ZIP_DEFLATED) as archive:
        for path in (windows, license_path, readme):
            archive.write(path, path.name)
        archive.writestr("THIRD-PARTY-NOTICES.txt", windows_notices)
        archive.writestr("SOURCE.txt", source_info)

    folder = f"{project['name']}-linux-x64"
    with tarfile.open(output / f"{folder}.tar.gz", "w:gz") as archive:
        # GitHub artifact downloads strip executable permissions.
        with linux.open("rb") as binary:
            entry = archive.gettarinfo(fileobj=binary, arcname=f"{folder}/{linux.name}")
            entry.mode = 0o755
            archive.addfile(entry, binary)
        for path in (license_path, readme):
            archive.add(path, f"{folder}/{path.name}")
        for name, content in (("THIRD-PARTY-NOTICES.txt", linux_notices), ("SOURCE.txt", source_info)):
            data = content.encode("utf-8")
            entry = tarfile.TarInfo(f"{folder}/{name}")
            entry.size = len(data)
            archive.addfile(entry, io.BytesIO(data))

    for path in [source, *packs]:
        shutil.copyfile(path, output / path.name)

    (output / "pack-catalog-v2.json").write_bytes(catalog)

    checksums = []
    for path in sorted(output.iterdir()):
        with path.open("rb") as asset:
            digest = hashlib.file_digest(asset, "sha256").hexdigest()
        checksums.append(f"{digest}  {path.name}")
    (output / "SHA256SUMS").write_text("\n".join(checksums) + "\n", encoding="utf-8")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("inputs", type=Path, help="directory containing bin/, packs/, windows.json, linux.json, and the source archive")
    parser.add_argument("output", type=Path, help="new directory for release assets")
    arguments = parser.parse_args()
    package(arguments.inputs, arguments.output)
