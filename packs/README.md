Optional language packs
=======================

Unstaged's base executable links no web, C#, or Angular grammar. The TypeScript
pack provides JavaScript, CSS, HTML, TypeScript and TSX; C# and Angular are
separate packs. Angular depends on TypeScript for script/style injections.
Each pack also describes a language server to set up separately, along with its
runtime and project dependencies.

For portable use, create a `language-packs` folder beside the executable and put
the downloaded ZIPs directly in it. Start Unstaged or use **Languages → Reload
packs**. Unstaged reads these ZIPs in place and loads the grammars into memory as
needed. To remove a portable pack, delete its ZIP and reload. An adjacent folder
makes Unstaged use only the packs in that folder, even when it is empty.

With no adjacent folder, use **Languages → Install local ZIPs…** to import one or more
ZIPs into app data, and **Remove** to uninstall them. Include TypeScript when
adding Angular.
The same Wasm ZIP works on Windows and Linux, including Windows Unstaged browsing
a WSL worktree. For Ctrl-click, set up the server in the environment hosting the
worktree.

Open **Languages** to see official packs from GitHub Releases. Select the packs
you want and choose **Download**. Unstaged includes missing dependencies and
reloads the packs after saving them. Use **Refresh** to check for packs added
since you opened the panel. [How downloads work](../docs/language-pack-download-plan.md)

| Pack | Server setup |
| --- | --- |
| TypeScript | Install Node.js, `typescript`, and `typescript-language-server`. On Windows use the npm global location or `%LOCALAPPDATA%\Unstaged\tools\node`. In WSL ensure the server is on `PATH` or in `~/.local/bin`. |
| C# | Install the .NET SDK and the `roslyn-language-server` .NET tool. Restore the solution before opening it. The first definition can take longer while Roslyn opens the projects. |
| Angular | Install Node.js, `@angular/language-server`, and its compatible `typescript` into the same Node installation. Restore the workspace dependencies. On Windows use the npm global location or the Unstaged tools folder. In WSL expose `ngserver` on `PATH` or in `~/.local/bin`. |

The [language fixtures](../tests/language-packs/README.md) record tested versions
and reproduce the definition jumps.

An ordinary stdio server can be registered using a ZIP with only a
`manifest.json`. For example, this profile launches an already installed custom
server for `.example` documents on Linux or WSL:

```json
{
  "schema": 2,
  "id": "example",
  "name": "Example language",
  "profiles": [{
    "id": "example",
    "name": "Example language",
    "files": [{"suffix": ".example", "language_id": "example"}],
    "root_hints": ["example.toml"],
    "commands": {
      "unix": {"program": "example-lsp", "args": ["--stdio"]},
      "wsl": {"program": "example-lsp", "args": ["--stdio"]}
    }
  }]
}
```

A pack can add `syntaxes` entries naming a `.wasm` grammar, highlight queries,
optional injection queries, and the file extensions, suffixes or project root
hints it serves. Schema 2 uses `wasm` in place of native `library`/`symbol`
fields and has no desktop `target`. See `tools/build_language_packs.py` for
working examples.

Build preview ZIPs with Python 3, Cargo, Node.js and the official
[WASI SDK](https://github.com/WebAssembly/wasi-sdk/releases/tag/wasi-sdk-25):

```
cargo fetch
python3 tools/build_language_packs.py --fetch --wasi-sdk /path/to/wasi-sdk
```

The tested compiler is WASI SDK 25 (Clang 19). Its official Linux x86_64 archive
is `wasi-sdk-25.0-x86_64-linux.tar.gz`, SHA-256
`52640dde13599bf127a95499e61d6d640256119456d1af8897ab6725bcf3d89c`.
Download SDK tooling from the official release through your approved development
network. Alternatively set `WASI_SDK_PATH` to an existing SDK installation.

The script compiles pinned grammar C sources as relocatable wasm32 side modules
(`-shared -fPIC -nostdlib`) and exports each Tree-sitter grammar entry point.
Tree-sitter's Wasm runtime supplies memory, the function table and its supported
C stdlib functions. No WASI filesystem, process or network imports are linked.
`tools/check_grammar_wasm.mjs` validates each module, its `dylink.0` metadata,
expected export and allowed imports before packaging. The source grammar ABI is
also checked. Runtime integration tests validate actual parsing/highlighting.

The three ZIPs are generated under `target/language-packs/` as
`unstaged-typescript-wasm.zip`, `unstaged-csharp-wasm.zip`, and
`unstaged-angular-wasm.zip`. They contain only Wasm grammars, SCM queries, license
notices and a schema 2 manifest; no native DLL/shared-library assets are shipped.
They are intentionally excluded from source control. Use `--registry` for another
Cargo registry source directory and `--output` for another destination. `--fetch`
fetches pinned grammar source packages without building them into the application.

Load packs from trusted publishers and follow your organization's Windows
software approval policy. Wasm packs run through Unstaged's Tree-sitter Wasm loader;
they do not require loading pack-provided native libraries or changing endpoint
protection settings. Language servers remain separately installed programs and
need their own approval. An unloaded or removed pack leaves its files readable
as plain text.

Syntax injections preserve Angular external HTML templates and literal inline
``@Component({template: `...`})`` templates, including ordinary quoted strings.
The inline query recognizes a decorator named `Component`; imported aliases and
computed template strings are outside this first version.

The license files here fill omissions in the published Cargo source archives.
They come from the upstream Tree-sitter JavaScript v0.23.1, TypeScript v0.23.2,
HTML v0.23.2 and CSS repositories, respectively, and travel inside generated ZIPs.
