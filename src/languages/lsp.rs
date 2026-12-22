use super::manifest::{CommandSpec, FileRule, Profile};
use crate::repository::{FileRevision, Repository, Result};
use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Component, Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::time::{Duration, Instant};
use url::Url;
mod launch;
mod locations;
mod session;
pub(crate) use locations::source_position;
use locations::{file_uri, is_relative_file, target_path};
pub(crate) use session::Session;
const MESSAGE_LIMIT: usize = 5 * 1024 * 1024;
const RESPONSE_TIMEOUT: Duration = Duration::from_secs(15);
const NPM_ROOT: &str = "{npm_root}";
#[derive(Clone, Debug)]
pub struct Project {
    profile: Profile,
    root: PathBuf,
}

impl Project {
    pub fn key(&self) -> (&str, &Path) {
        (&self.profile.id, &self.root)
    }
}

impl Profile {
    #[cfg(test)]
    pub fn typescript() -> Self {
        serde_json::from_value(json!({
            "id": "typescript",
            "name": "TypeScript",
            "files": [
                { "suffix": ".ts", "language_id": "typescript" },
                { "suffix": ".tsx", "language_id": "typescriptreact" },
            ],
            "commands": {
                "windows": {
                    "program": "node.exe",
                    "npm_entry": "typescript-language-server/lib/cli.mjs",
                    "args": ["--stdio"],
                },
                "wsl": {
                    "program": "typescript-language-server",
                    "node_environment": true,
                    "args": ["--stdio"],
                },
                "unix": { "program": "typescript-language-server", "args": ["--stdio"] },
            },
            "initialization_options": {
                "disableAutomaticTypingAcquisition": true,
                "tsserver": { "useSyntaxServer": "never" },
            },
        }))
        .expect("built-in TypeScript profile")
    }

    pub fn potential_match(&self, path: &str) -> bool {
        self.file_rule(path).is_some()
    }

    pub fn supports_repo(&self, repo: &Repository) -> bool {
        self.host_command(repo).is_some()
    }

    #[cfg(test)]
    pub fn resolve(
        &self,
        repo: &Repository,
        path: &str,
        source: Option<&str>,
        origin: Option<&Origin>,
    ) -> Result<Option<Project>> {
        self.resolve_with_source(repo, path, origin, || Ok(source))
    }

    pub fn resolve_at<'a>(
        &self,
        repo: &Repository,
        path: &str,
        origin: Option<&Origin>,
        load_source: impl FnOnce() -> Result<&'a str>,
    ) -> Result<Option<Project>> {
        self.resolve_with_source(repo, path, origin, || load_source().map(Some))
    }

    fn resolve_with_source<'a>(
        &self,
        repo: &Repository,
        path: &str,
        origin: Option<&Origin>,
        load_source: impl FnOnce() -> Result<Option<&'a str>>,
    ) -> Result<Option<Project>> {
        if !self.supports_repo(repo) {
            return Ok(None);
        }
        let Some(rule) = self.file_rule(path) else {
            return Ok(None);
        };
        if rule.inline_template && origin.is_none() {
            return Ok(None);
        }
        let relative = Path::new(path);
        if !is_relative_file(relative) || (repo.distro.is_some() && path.contains('\\')) {
            return Err("The language document is outside the worktree.".into());
        }
        let mut root = PathBuf::new();
        if !self.root_hints.is_empty() {
            let detected = repo.language_root(relative, &self.root_hints);
            match detected {
                Some(ancestor) => root = ancestor,
                None if self.require_root => return Ok(None),
                None => {}
            }
        }
        if rule.inline_template {
            let origin = origin.expect("template click position");
            if !load_source()?.is_some_and(|source| angular_template_at(source, origin)) {
                return Ok(None);
            }
        }
        Ok(Some(Project {
            profile: self.clone(),
            root: repo.directory.join(root),
        }))
    }

    pub(super) fn file_rule(&self, path: &str) -> Option<&FileRule> {
        self.files
            .iter()
            .filter(|rule| {
                path.len()
                    .checked_sub(rule.suffix.len())
                    .and_then(|start| path.get(start..))
                    .is_some_and(|suffix| suffix.eq_ignore_ascii_case(&rule.suffix))
            })
            .max_by_key(|rule| rule.suffix.len())
    }
}

#[derive(Clone)]
pub struct Origin {
    pub path: String,
    pub line: usize,
    pub offset: usize,
    pub text: String,
}

pub struct Definition {
    pub path: String,
    pub line: usize,
}

fn angular_template_at(source: &str, origin: &Origin) -> bool {
    use std::ops::ControlFlow;

    if !source.contains("Component") || !source.contains("template") || origin.line == 0 {
        return false;
    }
    let mut lines = source.split_inclusive('\n');
    let line_start: usize = lines.by_ref().take(origin.line - 1).map(str::len).sum();
    let Some(line) = lines.next() else {
        return false;
    };
    if !line.is_char_boundary(origin.offset) || origin.offset >= line.len() {
        return false;
    }
    let offset = line_start + origin.offset;
    let Ok(mut parser) = super::syntax::parser("typescript") else {
        return false;
    };
    let deadline = Instant::now() + Duration::from_millis(250);
    let mut progress = |_: &tree_sitter::ParseState| {
        if Instant::now() >= deadline {
            ControlFlow::Break(())
        } else {
            ControlFlow::Continue(())
        }
    };
    let options = tree_sitter::ParseOptions::new().progress_callback(&mut progress);
    let Some(tree) = parser.parse_with_options(
        &mut |offset, _| source.as_bytes().get(offset..).unwrap_or_default(),
        None,
        Some(options),
    ) else {
        return false;
    };
    let mut at = tree
        .root_node()
        .descendant_for_byte_range(offset, offset + 1);
    while let Some(node) = at {
        if node.kind() == "template_substitution" {
            return false;
        }
        if matches!(node.kind(), "template_string" | "string")
            && let Some(pair) = node.parent()
            && pair.kind() == "pair"
            && pair.child_by_field_name("value") == Some(node)
            && let Some(key) = pair.child_by_field_name("key")
            && key
                .utf8_text(source.as_bytes())
                .is_ok_and(|key| key.trim_matches(['\'', '"']) == "template")
            && let Some(object) = pair.parent()
            && let Some(arguments) = object.parent()
            && let Some(call) = arguments.parent()
            && let Some(decorator) = call.parent()
            && decorator.kind() == "decorator"
            && let Some(function) = call.child_by_field_name("function")
        {
            // shortcut: recognize the standard Component name and namespace access, add import alias resolution when needed.
            return function.utf8_text(source.as_bytes()).is_ok_and(|name| {
                name.rsplit('.')
                    .next()
                    .is_some_and(|name| name.trim() == "Component")
            });
        }
        at = node.parent();
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn converts_source_byte_offsets_to_utf16_and_rejects_stale_text() {
        let origin = Origin {
            path: "example.ts".into(),
            line: 2,
            offset: "🔁 ".len(),
            text: "🔁 retry".into(),
        };
        assert_eq!(
            source_position("once\r\n🔁 retry\r\n", &origin).unwrap(),
            json!({"line": 1, "character": 3})
        );
        assert!(source_position("once\n🔁 edited\n", &origin).is_err());
    }

    #[test]
    fn profile_selects_longest_suffix_and_checks_install_fields() {
        let mut profile = Profile::typescript();
        profile.validate().unwrap();
        profile.files.push(FileRule {
            suffix: ".test.ts".into(),
            language_id: "javascript".into(),
            inline_template: true,
        });
        assert!(profile.potential_match("src/TEST.TS"));
        assert!(
            profile
                .file_rule("src/tests.test.ts")
                .unwrap()
                .inline_template
        );
        assert!(!profile.file_rule("src/example.ts").unwrap().inline_template);
        profile.commands.windows.as_mut().unwrap().npm_entry = Some("../cli.mjs".into());
        assert!(profile.validate().is_err());
    }

    #[test]
    #[ignore = "requires the TypeScript WebAssembly grammar pack"]
    fn routes_only_component_template_text_to_angular() {
        let repo = fixture("UNSTAGED_TS_FIXTURE");
        install_fixture_grammar(&repo);
        let source = "@Component({template: `{{ message }} ${dynamic}`})\nclass View {}";
        let line = source.lines().next().unwrap();
        assert!(angular_template_at(
            source,
            &Origin {
                path: "view.ts".into(),
                line: 1,
                offset: line.find("message").unwrap(),
                text: line.into(),
            }
        ));
        assert!(!angular_template_at(
            source,
            &Origin {
                path: "view.ts".into(),
                line: 1,
                offset: line.find("dynamic").unwrap(),
                text: line.into(),
            }
        ));
        assert!(!angular_template_at(
            source,
            &Origin {
                path: "view.ts".into(),
                line: 1,
                offset: line.find("Component").unwrap(),
                text: line.into(),
            }
        ));
    }

    fn fixture(variable: &str) -> Repository {
        let path = std::env::var_os(variable).expect("the fixture worktree path");
        Repository::open(path.into(), None).unwrap().0
    }

    fn install_fixture_grammar(repo: &Repository) {
        let directory = std::env::var_os("UNSTAGED_TEST_LANGUAGE_PACK_DIR")
            .expect("the generated grammar pack directory");
        let path = PathBuf::from(directory).join("unstaged-typescript-wasm.zip");
        let pack = crate::languages::packs::Pack::open(&path).unwrap();
        super::super::syntax::language_for("view.ts", repo, &[pack], 0);
    }

    fn fixture_jump(
        session: &mut Session,
        repo: &Repository,
        path: &str,
        line: usize,
        offset: usize,
    ) -> Definition {
        let revision = repo.source_revision(Path::new(path)).unwrap().unwrap();
        let source = session.worktree_document(repo, path, &revision).unwrap();
        let position = source_position(
            source,
            &Origin {
                path: path.into(),
                line,
                offset,
                text: source.lines().nth(line - 1).unwrap().into(),
            },
        )
        .unwrap();
        session
            .definition(repo, position)
            .unwrap()
            .expect("language server definition")
    }

    #[test]
    #[ignore = "requires rust-analyzer and the generated Rust pack"]
    fn resolves_fixture_rust_module() {
        let repo = fixture("UNSTAGED_RUST_FIXTURE");
        let directory = std::env::var_os("UNSTAGED_TEST_LANGUAGE_PACK_DIR").unwrap();
        let path = PathBuf::from(directory).join("unstaged-rust-wasm.zip");
        let pack = crate::languages::packs::Pack::open(&path).unwrap();
        let lockfile = Path::new("Cargo.lock");
        let before = repo.source_revision(lockfile).unwrap();
        let caller = "src/main.rs";
        let project = pack.manifest.profiles[0]
            .resolve(&repo, caller, None, None)
            .unwrap()
            .unwrap();
        let mut session = Session::start(&repo, &project).unwrap();
        let definition = fixture_jump(&mut session, &repo, caller, 4, 16);
        assert_eq!(repo.source_revision(lockfile).unwrap(), before);
        assert_eq!(
            (definition.path.as_str(), definition.line),
            ("src/greeting.rs", 1)
        );
    }

    #[test]
    #[ignore = "requires the C# language server and restored multi-project fixture"]
    fn resolves_fixture_csharp_with_roslyn() {
        let repo = fixture("UNSTAGED_CSHARP_FIXTURE");
        let profile: Profile = serde_json::from_value(json!({
            "id": "csharp",
            "name": "C#",
            "files": [{ "suffix": ".cs", "language_id": "csharp" }],
            "retry_empty_definition_ms": 15000,
            "commands": {
                "windows": {
                    "program": "roslyn-language-server.exe",
                    "dotnet_tool": "roslyn-language-server",
                    "args": ["--stdio", "--autoLoadProjects", "--telemetryLevel", "off", "--daemonKeepAlive", "0"],
                },
                "wsl": {
                    "program": "roslyn-language-server",
                    "args": ["--stdio", "--autoLoadProjects", "--telemetryLevel", "off", "--daemonKeepAlive", "0"],
                },
                "unix": {
                    "program": "roslyn-language-server",
                    "node_environment": true,
                    "args": ["--stdio", "--autoLoadProjects", "--telemetryLevel", "off", "--daemonKeepAlive", "0"],
                },
            },
        }))
        .unwrap();
        profile.validate().unwrap();
        let caller = "ReviewApp/ReviewMessage.cs";
        let project = profile.resolve(&repo, caller, None, None).unwrap().unwrap();
        let mut session = Session::start(&repo, &project).unwrap();
        let definition = fixture_jump(&mut session, &repo, caller, 5, 61);
        assert_eq!(
            (definition.path.as_str(), definition.line),
            ("ReviewLibrary/Greeting.cs", 5)
        );
    }

    #[test]
    #[ignore = "requires Angular, the TypeScript grammar pack and restored fixture"]
    fn resolves_fixture_angular_external_and_inline() {
        let repo = fixture("UNSTAGED_ANGULAR_FIXTURE");
        install_fixture_grammar(&repo);
        let args = json!([
            "--stdio",
            "--ngProbeLocations",
            NPM_ROOT,
            "--tsProbeLocations",
            NPM_ROOT
        ]);
        let profile: Profile = serde_json::from_value(json!({
            "id": "angular", "name": "Angular",
            "files": [
                { "suffix": ".html", "language_id": "html" },
                { "suffix": ".ts", "language_id": "typescript", "inline_template": true },
            ],
            "require_root": true, "root_hints": ["angular.json"],
            "commands": {
                "windows": { "program": "node.exe", "npm_entry": "@angular/language-server/bin/ngserver", "args": args },
                "wsl": { "program": "ngserver", "node_environment": true, "args": args },
                "unix": { "program": "ngserver", "node_environment": true, "args": args },
            },
        })).unwrap();
        profile.validate().unwrap();
        let external = "src/external.component.html";
        let project = profile
            .resolve(&repo, external, None, None)
            .unwrap()
            .unwrap();
        let mut session = Session::start(&repo, &project).unwrap();
        let target = fixture_jump(&mut session, &repo, external, 1, 13);
        assert_eq!(
            (target.path.as_str(), target.line),
            ("src/external.component.ts", 9)
        );

        let inline = "src/inline.component.ts";
        let source = repo.read_source(Path::new(inline)).unwrap();
        let origin = Origin {
            path: inline.into(),
            line: 6,
            offset: 17,
            text: source.lines().nth(5).unwrap().into(),
        };
        let inline_project = profile
            .resolve(&repo, inline, Some(&source), Some(&origin))
            .unwrap()
            .unwrap();
        assert_eq!(inline_project.key(), project.key());
        let target = fixture_jump(&mut session, &repo, inline, 6, 17);
        assert_eq!((target.path.as_str(), target.line), (inline, 10));
    }

    #[test]
    #[ignore = "requires an environment-specific TypeScript server and review fixture"]
    fn resolves_fixture_import_with_a_real_language_server() {
        let path = std::env::var_os("UNSTAGED_TS_FIXTURE").expect("the fixture worktree path");
        let (repo, _) = Repository::open(path.into(), None).unwrap();
        let revision = repo
            .source_revision(Path::new("src/retry.ts"))
            .unwrap()
            .unwrap();
        let origin = Origin {
            path: "src/retry.ts".into(),
            line: 4,
            offset: "export const retries = ".len(),
            text: "export const retries = retryLimit + 1;".into(),
        };
        let project = Profile::typescript()
            .resolve(&repo, &origin.path, None, None)
            .unwrap()
            .unwrap();
        let mut session = Session::start(&repo, &project).unwrap();
        let source = session
            .worktree_document(&repo, &origin.path, &revision)
            .unwrap()
            .to_owned();
        let cached = session
            .worktree_document(&repo, &origin.path, &revision)
            .unwrap();
        assert_eq!(cached, source);
        let position = source_position(cached, &origin).unwrap();
        let definition = session.definition(&repo, position).unwrap().unwrap();
        assert_eq!(
            (definition.path.as_str(), definition.line),
            ("src/policy.ts", 1)
        );
        assert_eq!(session.document.as_ref().unwrap().version, 1);

        let updated = source.replace(
            &origin.text,
            "const localLimit = 7;\nexport const retries = localLimit + 1;",
        );
        let updated_origin = Origin {
            line: 5,
            text: "export const retries = localLimit + 1;".into(),
            ..origin
        };
        let position = source_position(&updated, &updated_origin).unwrap();
        session
            .sync_document(&repo, &updated_origin.path, &updated)
            .unwrap();
        let definition = session.definition(&repo, position).unwrap().unwrap();
        assert_eq!(
            (definition.path.as_str(), definition.line),
            ("src/retry.ts", 4)
        );
        assert_eq!(session.document.as_ref().unwrap().version, 2);

        let policy = repo.read_source(Path::new("src/policy.ts")).unwrap();
        session
            .sync_document(&repo, "src/policy.ts", &policy)
            .unwrap();
        let document = session.document.as_ref().unwrap();
        assert!(document.uri.path().ends_with("/src/policy.ts"));
        assert_eq!(document.version, 1);
    }
}
