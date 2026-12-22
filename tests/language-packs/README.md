# Language pack navigation fixtures

| Probe | Position | Expected definition |
|---|---|---|
| Rust module call | `rust/src/main.rs`, line 4, `hello` | `rust/src/greeting.rs`, line 1 |
| C# cross-project call | `dotnet/ReviewApp/ReviewMessage.cs`, line 5, `ExternalGreeting` | `dotnet/ReviewLibrary/Greeting.cs`, line 5 |
| Angular external template | `angular/src/external.component.html`, line 1, `externalTitle` | `angular/src/external.component.ts`, line 9 |
| Angular inline template | `angular/src/inline.component.ts`, line 6, `inlineTitle` | `angular/src/inline.component.ts`, line 10 |
| TypeScript alias import | `angular/src/external.component.ts`, line 9, `reviewTitle` call | `angular/src/title.ts`, line 1 |

For Rust, copy `rust/` to a temporary directory, run `git init` there and set
`UNSTAGED_RUST_FIXTURE` to its absolute path. With [rust-analyzer and the packs](../../packs/README.md)
installed, set `UNSTAGED_TEST_LANGUAGE_PACK_DIR` to the generated ZIP directory
and run `cargo test --locked resolves_fixture_rust_module -- --ignored` from the
Unstaged repository. This test reads the profile from the Rust ZIP.

Both Angular template probes put an emoji before the reference to exercise UTF-16 LSP coordinates.

Copy this folder into a temporary directory on the filesystem of the host under test. Restore its `dotnet/Fixture.slnx` with the .NET 10 SDK and run `npm install --ignore-scripts` in its `angular` directory. From the repository root, run `node tests/probe_language_packs.mjs PATH_TO_COPY`. Append `dotnet`, `angular`, or `typescript` to run a single probe. To use the fixture with Unstaged, initialize a separate Git worktree in each project directory, commit the fixture, and append a comment to the caller file so it appears in the diff.

The probe uses installed tools. Set `UNSTAGED_ROSLYN_PATH` to the Roslyn executable and `UNSTAGED_LANGUAGE_NODE_MODULES` to the directory containing the Angular language server, TypeScript, and TypeScript language server to override tool discovery. The defaults are the Roslyn .NET global tool directory and the tools under `%LOCALAPPDATA%/Unstaged/tools/node` on Windows, or the Angular toolchain behind `~/.local/bin/ngserver` on WSL. Set `UNSTAGED_PROBE_TRACE=1` for project-load diagnostics.

Roslyn 5.13.0-1.26514.10 loaded the restored two-project solution with `--stdio --autoLoadProjects --telemetryLevel off` on Windows and WSL. Project initialization occurs in the background and can produce empty definition responses until it finishes. The probe resolves Windows aliases to the full path before sending document URIs. [Roslyn automatic project loading](https://github.com/dotnet/roslyn/blob/main/src/LanguageServer/roslyn-language-server/README.md#automatic-project-loading)

Angular language server 22.2.3 and TypeScript 6.0.3 resolved both templates on Windows and WSL using the workspace's Angular 22.2.6. For the external template, opening the HTML document was sufficient in this configured project. Use `--tsProbeLocations` and `--ngProbeLocations` to point `ngserver` to the host's tool packages. [Angular language service](https://angular.dev/tools/language-service)
