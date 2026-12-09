use crate::repository;
use anyhow::{Context, Result, bail};
use serde::Deserialize;
use serde_json::Value;

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Profile {
    pub id: String,
    pub name: String,
    pub(super) files: Vec<FileRule>,
    #[serde(default)]
    pub(super) root_hints: Vec<String>,
    #[serde(default)]
    pub(super) require_root: bool,
    pub(super) commands: HostCommands,
    #[serde(default)]
    pub(super) initialization_options: Value,
    #[serde(default)]
    pub(super) settings: Value,
    #[serde(default)]
    pub(super) retry_empty_definition_ms: u64,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct FileRule {
    pub(super) suffix: String,
    pub(super) language_id: String,
    #[serde(default)]
    pub(super) inline_template: bool,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct HostCommands {
    pub(super) windows: Option<CommandSpec>,
    pub(super) wsl: Option<CommandSpec>,
    pub(super) unix: Option<CommandSpec>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct CommandSpec {
    pub(super) program: String,
    #[serde(default)]
    pub(super) args: Vec<String>,
    #[serde(default)]
    pub(super) node_environment: bool,
    pub(super) npm_entry: Option<String>,
    pub(super) dotnet_tool: Option<String>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Syntax {
    pub name: String,
    #[serde(default)]
    pub extensions: Vec<String>,
    #[serde(default)]
    pub(super) suffixes: Vec<String>,
    #[serde(default)]
    pub(super) root_hints: Vec<String>,
    pub wasm: String,
    pub highlights: String,
    pub injections: Option<String>,
    pub locals: Option<String>,
    #[serde(default)]
    pub injection_languages: Vec<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Manifest {
    pub(super) schema: u32,
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub syntaxes: Vec<Syntax>,
    #[serde(default)]
    pub profiles: Vec<Profile>,
    #[serde(default)]
    pub dependencies: Vec<String>,
}

impl Syntax {
    pub fn validate(&self) -> Result<()> {
        let identifier = |value: &str| {
            !value.is_empty()
                && value.len() <= 80
                && value
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
        };
        if !identifier(&self.name)
            || self
                .injection_languages
                .iter()
                .any(|name| !identifier(name))
            || self.extensions.iter().any(|ext| !identifier(ext))
        {
            bail!("invalid syntax name, extension or injection language");
        }
        if self.suffixes.iter().any(|suffix| {
            !suffix.starts_with('.')
                || suffix.len() <= 1
                || suffix.len() > 80
                || !suffix
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.'))
        }) || self.root_hints.iter().any(|hint| {
            hint.len() > 120
                || hint.contains(['\\', ':'])
                || hint
                    .split('/')
                    .any(|part| part.is_empty() || part == "." || part == "..")
        }) {
            bail!("invalid syntax suffix or project root hint");
        }
        for asset in self.assets() {
            if asset.is_empty()
                || asset.len() > 200
                || asset.starts_with('/')
                || asset.contains('\\')
                || asset.contains(':')
                || asset
                    .split('/')
                    .any(|part| part.is_empty() || part == "." || part == "..")
            {
                bail!("invalid syntax asset path: {asset}");
            }
        }
        self.wasm_name()?;
        Ok(())
    }

    pub fn assets(&self) -> impl Iterator<Item = &str> {
        [
            Some(self.wasm.as_str()),
            Some(self.highlights.as_str()),
            self.injections.as_deref(),
            self.locals.as_deref(),
        ]
        .into_iter()
        .flatten()
    }

    pub(crate) fn validate_module(&self, bytes: &[u8]) -> Result<()> {
        super::wasm::validate_wasm(&self.wasm_name()?, bytes)
    }

    pub(super) fn wasm_name(&self) -> Result<String> {
        let filename = self.wasm.rsplit('/').next().unwrap_or_default();
        let stem = filename
            .strip_suffix(".wasm")
            .context("grammar asset must end in .wasm")?;
        let name = stem.strip_prefix("tree-sitter-").unwrap_or(stem);
        if name.is_empty()
            || name.len() > 80
            || !name
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
        {
            bail!("invalid WebAssembly grammar name");
        }
        Ok(name.replace('-', "_"))
    }
}

impl Profile {
    pub fn validate(&self) -> repository::Result<()> {
        if !identifier(&self.id) || !valid_text(&self.name) || self.files.is_empty() {
            return Err(
                "A language profile needs an ID, a name and at least one file rule.".into(),
            );
        }
        for (index, rule) in self.files.iter().enumerate() {
            if !rule.suffix.starts_with('.')
                || !valid_text(&rule.suffix)
                || rule.suffix.len() == 1
                || rule.suffix.contains(['/', '\\'])
                || !identifier(&rule.language_id)
                || self.files[..index]
                    .iter()
                    .any(|other| other.suffix.eq_ignore_ascii_case(&rule.suffix))
            {
                return Err(format!("Invalid or duplicate file rule in {}.", self.name));
            }
        }
        if (self.require_root && self.root_hints.is_empty())
            || self.root_hints.iter().any(|hint| !relative_hint(hint))
        {
            return Err(format!("Invalid worktree root hints in {}.", self.name));
        }
        let commands = [
            ("windows", self.commands.windows.as_ref()),
            ("wsl", self.commands.wsl.as_ref()),
            ("unix", self.commands.unix.as_ref()),
        ];
        if commands.iter().all(|(_, command)| command.is_none()) {
            return Err(format!("{} has no host command.", self.name));
        }
        for (host, command) in commands {
            let Some(command) = command else { continue };
            if !valid_text(&command.program)
                || !(absolute_program(&command.program, host)
                    || !command.program.contains(['/', '\\', ':']))
                || command.args.iter().any(|arg| arg.contains('\0'))
                || command.npm_entry.as_ref().is_some_and(|entry| {
                    host != "windows" || !relative_hint(entry) || entry.starts_with("node_modules/")
                })
                || command.dotnet_tool.as_ref().is_some_and(|tool| {
                    host != "windows" || !identifier(tool) || command.npm_entry.is_some()
                })
                || host == "windows"
                    && command.npm_entry.is_none()
                    && command.args.iter().any(|arg| arg == "{npm_root}")
            {
                return Err(format!("Invalid {host} launch command in {}.", self.name));
            }
        }
        if self.retry_empty_definition_ms > 30_000 {
            return Err(format!(
                "{} has an invalid language startup retry duration.",
                self.name
            ));
        }
        Ok(())
    }
}

fn valid_text(value: &str) -> bool {
    !value.trim().is_empty() && !value.chars().any(char::is_control)
}

fn identifier(value: &str) -> bool {
    !value.is_empty()
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.'))
        && !matches!(value, "." | "..")
}

fn relative_hint(value: &str) -> bool {
    valid_text(value)
        && !value.contains(['\\', ':'])
        && value
            .split('/')
            .all(|part| !matches!(part, "" | "." | ".."))
}

fn absolute_program(value: &str, host: &str) -> bool {
    if host == "windows" {
        value.as_bytes().get(0..3).is_some_and(|prefix| {
            prefix[0].is_ascii_alphabetic()
                && prefix[1] == b':'
                && matches!(prefix[2], b'/' | b'\\')
        })
    } else {
        value.starts_with('/')
    }
}
