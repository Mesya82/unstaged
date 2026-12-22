#!/usr/bin/env python3
"""Build platform-neutral Tree-sitter Wasm packs from pinned Cargo grammar sources."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import re
import subprocess
import tempfile
import zipfile

VERSIONS = {"typescript": "0.23.2", "javascript": "0.23.1", "html": "0.23.2", "css": "0.23.2", "c-sharp": "0.23.5", "angular-html": "1.0.1", "rust": "0.24.2", "toml-ng": "0.7.0"}
COMPONENT_VERSION = "0.13.0"
INLINE = '''
((decorator (call_expression function: (identifier) @_decorator
  arguments: (arguments (object (pair key: (property_identifier) @_property
    value: [(template_string (string_fragment) @injection.content)
            (string (string_fragment) @injection.content)])))))
 (#eq? @_decorator "Component") (#eq? @_property "template")
 (#set! injection.language "angular-html"))
'''
JSX = '''
(jsx_opening_element name: (_) @tag)
(jsx_closing_element name: (_) @tag)
(jsx_self_closing_element name: (_) @tag)
(jsx_attribute (property_identifier) @attribute)
'''


def sources(registry, crate, version):
    matches = list(registry.glob(f"*/{crate}-{version}"))
    if len(matches) != 1:
        raise SystemExit(f"Expected one cached source for {crate} {version}; run cargo fetch with the grammar dependencies first, or pass --registry")
    return matches[0]


def profile(identifier):
    # Profiles configure existing language servers; the ZIP never bundles or installs servers.
    if identifier == "typescript":
        files = [{"suffix": ".ts", "language_id": "typescript"}, {"suffix": ".tsx", "language_id": "typescriptreact"}]
        windows = {"program": "node.exe", "npm_entry": "typescript-language-server/lib/cli.mjs", "args": ["--stdio"]}
        unix = {"program": "typescript-language-server", "args": ["--stdio"]}
        result = {"id": identifier, "name": "TypeScript", "files": files, "root_hints": ["tsconfig.json", "jsconfig.json"], "commands": {"windows": windows, "wsl": dict(unix, node_environment=True), "unix": unix}, "initialization_options": {"disableAutomaticTypingAcquisition": True, "tsserver": {"useSyntaxServer": "never"}}}
    elif identifier == "rust":
        unix = {"program": "rust-analyzer"}
        result = {
            "id": identifier, "name": "Rust",
            "files": [{"suffix": ".rs", "language_id": "rust"}],
            "root_hints": ["Cargo.toml"], "require_root": True,
            "commands": {"windows": {"program": "rust-analyzer.exe"}, "wsl": unix, "unix": unix},
            "retry_empty_definition_ms": 15000,
            "initialization_options": {
                "cargo": {"buildScripts": {"enable": False}, "metadataExtraArgs": ["--locked"]},
                "procMacro": {"enable": False},
                "checkOnSave": False,
            },
        }
    elif identifier == "angular":
        args = ["--stdio", "--ngProbeLocations", "{npm_root}", "--tsProbeLocations", "{npm_root}"]
        unix = {"program": "ngserver", "args": args}
        result = {"id": identifier, "name": "Angular", "files": [{"suffix": ".html", "language_id": "html"}, {"suffix": ".ts", "language_id": "typescript", "inline_template": True}], "root_hints": ["angular.json"], "require_root": True, "commands": {"windows": {"program": "node.exe", "npm_entry": "@angular/language-server/bin/ngserver", "args": args}, "wsl": dict(unix, node_environment=True), "unix": unix}}
    else:
        args = ["--stdio", "--autoLoadProjects", "--telemetryLevel", "off", "--daemonKeepAlive", "0"]
        unix = {"program": "roslyn-language-server", "args": args}
        result = {"id": identifier, "name": "C#", "retry_empty_definition_ms": 15000, "files": [{"suffix": ".cs", "language_id": "csharp"}], "root_hints": ["Directory.Build.props", "global.json"], "commands": {"windows": {"program": "roslyn-language-server.exe", "dotnet_tool": "roslyn-language-server", "args": args}, "wsl": unix, "unix": unix}}
    return result


def build(args):
    if args.fetch:
        with tempfile.TemporaryDirectory(prefix="unstaged-grammar-sources-") as temporary:
            manifest = Path(temporary)
            (manifest / "src").mkdir()
            (manifest / "src/lib.rs").write_text("")
            dependencies = [f'tree-sitter-{name} = "={version}"' for name, version in VERSIONS.items()]
            dependencies.append(f'gpui-component = {{ version = "={COMPONENT_VERSION}", default-features = false }}')
            (manifest / "Cargo.toml").write_text('[package]\nname="unstaged-grammar-sources"\nversion="0.0.0"\nedition="2024"\n[dependencies]\n' + "\n".join(dependencies) + "\n")
            subprocess.run(["cargo", "fetch", "--manifest-path", str(manifest / "Cargo.toml")], check=True)
    registry = args.registry.resolve()
    component = sources(registry, "gpui-component", COMPONENT_VERSION) / "src/highlighter/languages"
    crates = {name: sources(registry, "tree-sitter-" + name, version) for name, version in VERSIONS.items()}
    compiler = args.wasi_sdk.resolve() / "bin" / ("clang.exe" if os.name == "nt" else "clang")
    if not compiler.is_file():
        raise SystemExit("WASI SDK clang not found; pass --wasi-sdk or set WASI_SDK_PATH")
    checker = Path(__file__).resolve().with_name("check_grammar_wasm.mjs")
    args.output.mkdir(parents=True, exist_ok=True)
    groups = {"typescript": [("javascript", "js", "javascript"), ("css", "css", "css"), ("html", "html", "html"), ("typescript", "ts", "typescript"), ("tsx", "tsx", "typescript")], "csharp": [("csharp", "cs", "c-sharp")], "angular": [("angular-html", "html", "angular-html")], "rust": [("rust", "rs", "rust"), ("toml", "toml", "toml-ng")]}
    with tempfile.TemporaryDirectory(prefix="unstaged-grammars-") as temporary:
        work = Path(temporary)
        for identifier, grammars in groups.items():
            assets, syntaxes = {}, []
            for name, extension, crate in grammars:
                root = crates[crate]
                source = root / (name if crate == "typescript" else "") / "src"
                symbol = "tree_sitter_" + ("c_sharp" if name == "csharp" else name.replace("-", "_"))
                wasm_name = ("c_sharp" if name == "csharp" else name) + ".wasm"
                output = work / wasm_name
                files = [source / "parser.c"]
                if (source / "scanner.c").exists(): files.append(source / "scanner.c")
                abi = int(re.search(r"#define LANGUAGE_VERSION (\d+)", files[0].read_text()).group(1))
                assert 13 <= abi <= 15, f"Unexpected grammar ABI: {name}"
                # Relocatable side module: Tree-sitter supplies its memory, table and C stdlib imports.
                command = [str(compiler), "--target=wasm32-wasi", "-shared", "-fPIC", "-nostdlib", "-fvisibility=hidden", "-fno-exceptions", "-Os", "-I", str(source)] + list(map(str, files)) + ["-Wl,--allow-undefined", "-Wl,--no-entry", "-Wl,--export=" + symbol, "-o", str(output)]
                subprocess.run(command, cwd=work, check=True)
                subprocess.run([args.node, str(checker), str(output), symbol], check=True)
                assets[wasm_name] = output.read_bytes()
                if name in ("typescript", "tsx"):
                    highlights = (component / "typescript/highlights.scm").read_text()
                    if name == "tsx": highlights += JSX
                else:
                    highlights = (root / "queries/highlights.scm").read_text()
                syntax = {"name": name, "extensions": [extension] if extension else [], "wasm": wasm_name, "highlights": name + "-highlights.scm"}
                if name == "angular-html":
                    syntax.update(suffixes=[".component.html"], root_hints=["angular.json"])
                assets[syntax["highlights"]] = highlights.encode()
                if name in ("typescript", "tsx", "javascript"):
                    local = crates["typescript"] / "queries/locals.scm" if name != "javascript" else root / "queries/locals.scm"
                    syntax["locals"] = name + "-locals.scm"
                    assets[syntax["locals"]] = local.read_bytes()
                injections = ""
                if name in ("typescript", "javascript"):
                    injections = (component / "javascript/injections.scm").read_text()
                    syntax["injection_languages"] = ["css", "html", "javascript", "typescript"]
                    if name == "typescript":
                        injections += INLINE
                        syntax["injection_languages"].append("angular-html")
                elif name in ("angular-html", "html"):
                    injections = (root / "queries/injections.scm").read_text()
                    syntax["injection_languages"] = ["css", "javascript"]
                if injections:
                    syntax["injections"] = name + "-injections.scm"
                    assets[syntax["injections"]] = injections.encode()
                syntaxes.append(syntax)
                assets[f"licenses/{crate}.txt"] = (root / "LICENSE" if (root / "LICENSE").exists() else Path(__file__).resolve().parents[1] / "packs/licenses" / (crate + ".txt")).read_bytes()
            assets["licenses/gpui-component-APACHE.txt"] = (component.parents[2] / "LICENSE-APACHE").read_bytes()
            manifest = {"schema": 2, "id": identifier, "name": {"typescript": "TypeScript and web syntax", "csharp": "C#", "angular": "Angular", "rust": "Rust"}[identifier], "syntaxes": syntaxes, "profiles": [profile(identifier)], "dependencies": ["typescript"] if identifier == "angular" else []}
            assets["manifest.json"] = (json.dumps(manifest, indent=2) + "\n").encode()
            assert all(Path(name).suffix in (".wasm", ".scm", ".txt", ".json") for name in assets), "Unexpected executable asset in pack"
            assert "target" not in manifest and all("library" not in syntax and "symbol" not in syntax for syntax in syntaxes)
            destination = args.output / f"unstaged-{identifier}-wasm.zip"
            with zipfile.ZipFile(destination.with_suffix(".zip.tmp"), "w", zipfile.ZIP_DEFLATED, compresslevel=9) as archive:
                for name, data in sorted(assets.items()):
                    info = zipfile.ZipInfo(name, (2026, 1, 1, 0, 0, 0))
                    info.compress_type = zipfile.ZIP_DEFLATED
                    info.external_attr = 0o100644 << 16
                    archive.writestr(info, data, compresslevel=9)
            destination.with_suffix(".zip.tmp").replace(destination)
            digest = hashlib.sha256(destination.read_bytes()).hexdigest()
            print(f"{destination}: {destination.stat().st_size:,} bytes sha256 {digest}")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--fetch", action="store_true", help="Fetch pinned grammar C sources through a temporary Cargo manifest")
    parser.add_argument("--registry", type=Path, default=Path.home() / ".cargo/registry/src")
    parser.add_argument("--output", type=Path, default=Path("target/language-packs"))
    parser.add_argument("--wasi-sdk", type=Path, default=Path(os.environ.get("WASI_SDK_PATH", "/opt/wasi-sdk")), help="WASI SDK installation (tested with official SDK 25)")
    parser.add_argument("--node", default="node", help="Node.js executable used to validate Wasm modules")
    build(parser.parse_args())
