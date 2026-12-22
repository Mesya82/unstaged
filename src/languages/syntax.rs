use super::{manifest::Syntax, packs::Pack};
use crate::repository::Repository;
use anyhow::{Context, Result, bail};
use gpui_kit::component::highlighter::{GrammarConfig, LanguageRegistry};
use std::{
    collections::{HashMap, HashSet},
    path::Path,
    sync::{Arc, LazyLock, Mutex},
};
use tree_sitter::{Language, Parser, WasmStore, wasmtime};

fn matches_extension(path: &Path, extension: &str) -> bool {
    path.extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case(extension))
        || (extension.eq_ignore_ascii_case("toml")
            && path.file_name().is_some_and(|name| name == "Cargo.lock"))
}

impl Syntax {
    fn matches(&self, path: &str, repo: &Repository) -> bool {
        if self.suffixes.iter().any(|suffix| {
            path.len()
                .checked_sub(suffix.len())
                .and_then(|start| path.get(start..))
                .is_some_and(|tail| tail.eq_ignore_ascii_case(suffix))
        }) {
            return true;
        }
        let path = Path::new(path);
        self.extensions
            .iter()
            .any(|ext| matches_extension(path, ext))
            && (self.root_hints.is_empty() || repo.language_root(path, &self.root_hints).is_some())
    }
}

#[derive(Default)]
struct State {
    digests: Vec<[u8; 32]>,
    generation: u64,
    attempted: HashSet<String>,
    resources: HashMap<([u8; 32], String), GrammarConfig>,
}
static STATE: LazyLock<Mutex<State>> = LazyLock::new(|| Mutex::new(State::default()));
static ENGINE: LazyLock<std::result::Result<wasmtime::Engine, String>> = LazyLock::new(|| {
    let mut config = wasmtime::Config::new();
    config
        .max_wasm_stack(512 * 1024)
        .wasm_memory64(false)
        .wasm_multi_memory(false);
    wasmtime::Engine::new(&config).map_err(|error| error.to_string())
});

fn wasm_store() -> Result<WasmStore> {
    let engine = ENGINE.as_ref().map_err(anyhow::Error::msg)?;
    WasmStore::new(engine).context("start the WebAssembly syntax runtime")
}

fn wasm_parser() -> Result<Parser> {
    let mut parser = Parser::new();
    parser.set_wasm_store(wasm_store()?)?;
    Ok(parser)
}

pub(crate) fn parser(name: &str) -> Result<Parser> {
    let language = LanguageRegistry::singleton()
        .language(name)
        .and_then(|config| config.language)
        .filter(Language::is_wasm)
        .context("no WebAssembly grammar for this language")?;
    let mut parser = wasm_parser()?;
    parser
        .set_language(&language)
        .context("load parser grammar")?;
    Ok(parser)
}

fn register(config: &GrammarConfig) {
    let language = config.language.clone().expect("loaded WebAssembly grammar");
    let registry = LanguageRegistry::singleton();
    registry.register(config.name.as_str(), config);
    registry.register_parser_factory(
        config.name.as_str(),
        Arc::new(move || Ok((wasm_parser()?, language.clone()))),
    );
}

fn load(state: &mut State, syntax: &Syntax, pack: &Pack) -> Result<()> {
    let key = (*pack.digest(), syntax.name.clone());
    if let Some(config) = state.resources.get(&key) {
        register(config);
        return Ok(());
    }
    let wasm = pack.asset(&syntax.wasm).map_err(anyhow::Error::msg)?;
    syntax
        .validate_module(&wasm)
        .context("validate WebAssembly grammar")?;
    let language = wasm_store()?
        .load_language(&syntax.wasm_name()?, &wasm)
        .context("load WebAssembly grammar")?;
    let query = |path: Option<&str>| -> Result<String> {
        path.map(|path| {
            let bytes = pack.asset(path).map_err(anyhow::Error::msg)?;
            if bytes.len() > 256 * 1024 {
                bail!("grammar query is larger than 256 KiB");
            }
            String::from_utf8(bytes).context("query is not UTF-8")
        })
        .transpose()
        .map(Option::unwrap_or_default)
    };
    let highlights = query(Some(&syntax.highlights))?;
    let injections = query(syntax.injections.as_deref())?;
    let locals = query(syntax.locals.as_deref())?;
    for source in [&highlights, &injections, &locals] {
        tree_sitter::Query::new(&language, source).context("invalid grammar query")?;
    }
    let config = GrammarConfig::new(
        syntax.name.clone(),
        language.clone(),
        syntax
            .injection_languages
            .iter()
            .cloned()
            .map(Into::into)
            .collect(),
        &highlights,
        &injections,
        &locals,
    );
    register(&config);
    state.resources.insert(key, config);
    Ok(())
}

fn ensure_language(state: &mut State, name: &str, packs: &[Pack]) {
    if !state.attempted.insert(name.to_owned()) {
        return;
    }
    let Some((pack, syntax)) = packs.iter().find_map(|pack| {
        pack.manifest
            .syntaxes
            .iter()
            .find(|syntax| syntax.name == name)
            .map(|syntax| (pack, syntax))
    }) else {
        return;
    };
    for dependency in &syntax.injection_languages {
        ensure_language(state, dependency, packs);
    }
    if let Err(error) = load(state, syntax, pack) {
        eprintln!("Language pack {} ({name}): {error:#}", pack.manifest.id);
    }
}

pub(super) fn language_for(
    path: &str,
    repo: &Repository,
    packs: &[Pack],
    generation: u64,
) -> String {
    let name = packs
        .iter()
        .rev()
        .flat_map(|pack| &pack.manifest.syntaxes)
        .find(|syntax| syntax.matches(path, repo))
        .map(|syntax| syntax.name.as_str());
    let mut state = STATE.lock().unwrap();
    if !update_catalog(&mut state, packs, generation) {
        return "text".into();
    }
    if let Some(name) = name {
        ensure_language(&mut state, name, packs);
        name.to_owned()
    } else {
        "text".into()
    }
}

fn update_catalog(state: &mut State, packs: &[Pack], generation: u64) -> bool {
    if generation < state.generation {
        return false;
    }
    state.generation = generation;
    let digests: Vec<_> = packs.iter().map(|pack| *pack.digest()).collect();
    if state.digests != digests {
        let registry = LanguageRegistry::singleton();
        for name in state.attempted.drain() {
            registry.register(&name, &GrammarConfig::plain(name.clone()));
            registry.register_parser_factory(
                &name,
                Arc::new(|| anyhow::bail!("language pack removed")),
            );
        }
        // Existing parsers and trees own references to their compiled languages.
        state
            .resources
            .retain(|(digest, _), _| digests.contains(digest));
        state.digests = digests;
    }
    true
}

#[cfg(test)]
mod tests {
    use super::super::wasm::validate_wasm;
    use super::*;

    #[cfg(windows)]
    #[test]
    fn initializes_the_statically_linked_wasm_runtime() {
        assert!(wasm_store().is_ok());
    }

    #[test]
    fn cargo_lock_also_matches_toml_without_losing_lock_rules() {
        for path in [
            "Cargo.toml",
            "rust-toolchain.toml",
            "Cargo.lock",
            "app/Cargo.lock",
        ] {
            assert!(matches_extension(Path::new(path), "toml"));
        }
        assert!(matches_extension(Path::new("app/Cargo.lock"), "lock"));
        for path in ["yarn.lock", "other-Cargo.lock"] {
            assert!(!matches_extension(Path::new(path), "toml"));
            assert!(matches_extension(Path::new(path), "lock"));
        }
    }

    #[test]
    fn validates_wasm_asset_boundaries() {
        let mut syntax: Syntax = serde_json::from_str(r#"{"name":"csharp","extensions":["cs"],"wasm":"grammar/c_sharp.wasm","highlights":"queries/highlights.scm"}"#).unwrap();
        syntax.validate().unwrap();
        assert_eq!(syntax.wasm_name().unwrap(), "c_sharp");
        for path in [
            "../escape.wasm",
            "/tmp/a.wasm",
            "C:/a.wasm",
            "a\\b.wasm",
            "a//b.wasm",
            "./a.wasm",
            "grammar.dll",
        ] {
            syntax.wasm = path.into();
            assert!(syntax.validate().is_err(), "{path}");
        }
    }

    #[test]
    fn rejects_native_data_and_unexpected_wasm_sections() {
        assert!(validate_wasm("typescript", b"MZ").is_err());
        assert!(
            validate_wasm("typescript", b"\x00asm\x01\x00\x00\x00\x08\x01\x00")
                .unwrap_err()
                .to_string()
                .contains("automatic start function")
        );
        assert!(
            validate_wasm("typescript", b"\x00asm\x01\x00\x00\x00\x05\x03\x01\x00\x01")
                .unwrap_err()
                .to_string()
                .contains("defined its own memory")
        );
    }

    #[test]
    #[ignore = "requires generated packs and UNSTAGED_TEST_LANGUAGE_PACK_DIR"]
    fn runtime_packs_highlight_samples() {
        use gpui_kit::component::highlighter::{HighlightTheme, SyntaxHighlighter};
        let directory = std::env::var_os("UNSTAGED_TEST_LANGUAGE_PACK_DIR")
            .expect("set generated pack directory");
        let packs: Vec<_> = ["typescript", "csharp", "angular", "rust"]
            .iter()
            .map(|id| {
                let path = Path::new(&directory).join(format!("unstaged-{id}-wasm.zip"));
                Pack::open(&path).unwrap()
            })
            .collect();
        {
            let mut state = STATE.lock().unwrap();
            assert!(update_catalog(&mut state, &packs, u64::MAX));
            let languages = [
                "typescript",
                "tsx",
                "csharp",
                "angular-html",
                "rust",
                "toml",
            ];
            for name in languages {
                ensure_language(&mut state, name, &packs);
                let language = LanguageRegistry::singleton()
                    .language(name)
                    .unwrap()
                    .language
                    .unwrap();
                assert!(language.is_wasm(), "{name} loaded from WebAssembly");
            }
            let resources = state.resources.len();
            state.attempted.clear();
            for name in languages {
                ensure_language(&mut state, name, &packs);
            }
            assert_eq!(
                state.resources.len(),
                resources,
                "reinstall reuses loaded grammar resources"
            );
        }
        let theme = HighlightTheme::default_dark();
        let samples = [
            (
                "toml",
                "[[package]]\nname = \"review-fixture\"\nversion = 4",
                "review-fixture",
                "4",
            ),
            (
                "rust",
                r#"fn greeting() { println!("Hello"); }"#,
                "fn",
                "Hello",
            ),
            (
                "angular-html",
                "@if (user) { <p>{{ user.name }}</p> }",
                "@if",
                "p>",
            ),
            (
                "typescript",
                "@Component({template: `@if (user) { <p>{{ user.name }}</p> }`})\nclass View {}",
                "@if",
                "p>",
            ),
            (
                "typescript",
                "@Component({template: '@if (user) { <p>{{ user.name }}</p> }'})\nclass View {}",
                "@if",
                "p>",
            ),
            (
                "tsx",
                "const button = <button disabled />;",
                "const",
                "button disabled",
            ),
            (
                "csharp",
                "// greeting\nvar greeting = \"Hello\";",
                "//",
                "Hello",
            ),
        ];
        for (language, source, first, second) in samples {
            let mut highlighter = SyntaxHighlighter::new(language);
            highlighter.update(None, &source.into(), None);
            let styles = highlighter.styles(&(0..source.len()), &*theme);
            let color_at = |offset| {
                styles
                    .iter()
                    .find(|(range, _)| range.contains(&offset))
                    .and_then(|(_, style)| style.color)
            };
            let first_color = color_at(source.find(first).unwrap());
            let second_color = color_at(source.find(second).unwrap());
            assert!(first_color.is_some(), "{language} highlights {first}");
            assert!(second_color.is_some(), "{language} highlights {second}");
            assert_ne!(first_color, second_color, "{language} syntax colors");
        }
    }
}
