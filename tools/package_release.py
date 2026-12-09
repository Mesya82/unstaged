#!/usr/bin/env python3
"""Package the Windows binary, corresponding source, and optional language packs."""

import argparse
import hashlib
import json
import shutil
import tomllib
from pathlib import Path
from zipfile import ZIP_DEFLATED, ZipFile

ROOT = Path(__file__).resolve().parents[1]
PACKS = ("unstaged-typescript-wasm.zip", "unstaged-csharp-wasm.zip", "unstaged-angular-wasm.zip")


def third_party_notices(path: Path, project: str) -> str:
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
        raise ValueError("The Windows dependency license report is empty.")
    return "Third-party notices for the Windows x64 build\n\n" + "\n\n".join(sections) + "\n"


def package(inputs: Path, output: Path) -> None:
    project = tomllib.loads((ROOT / "Cargo.toml").read_text(encoding="utf-8"))["package"]
    if not project.get("license"):
        raise ValueError("Declare the project license in Cargo.toml before packaging a release.")
    executable = inputs / "bin" / f"{project['name']}.exe"
    license_path = ROOT / "LICENSE"
    readme = ROOT / "README.md"
    source = inputs / f"{project['name']}-source.tar.gz"
    packs = [inputs / "packs" / name for name in PACKS]
    for path in [executable, license_path, readme, source, *packs]:
        if not path.is_file() or path.stat().st_size == 0:
            raise ValueError(f"Missing or empty release input: {path}")
    notices = third_party_notices(inputs / "licenses.json", project["name"])

    output.mkdir(parents=True)
    archive_path = output / f"{project['name']}-windows-x64.zip"
    with ZipFile(archive_path, "w", compression=ZIP_DEFLATED) as archive:
        for path in (executable, license_path, readme):
            archive.write(path, path.name)
        archive.writestr("THIRD-PARTY-NOTICES.txt", notices)
        archive.writestr("SOURCE.txt", f"Download {source.name} alongside this ZIP for the corresponding source.\n")
    for path in [source, *packs]:
        shutil.copyfile(path, output / path.name)

    checksums = []
    for path in sorted(output.iterdir()):
        with path.open("rb") as asset:
            digest = hashlib.file_digest(asset, "sha256").hexdigest()
        checksums.append(f"{digest}  {path.name}")
    (output / "SHA256SUMS").write_text("\n".join(checksums) + "\n", encoding="utf-8")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("inputs", type=Path, help="directory containing bin/, packs/, licenses.json, and the source archive")
    parser.add_argument("output", type=Path, help="new directory for release assets")
    arguments = parser.parse_args()
    package(arguments.inputs, arguments.output)
