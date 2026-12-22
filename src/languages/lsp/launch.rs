use super::*;

use crate::app_data::windows_npm_roots;

impl CommandSpec {
    pub(super) fn needs_npm_root(&self) -> bool {
        self.args.iter().any(|arg| arg == NPM_ROOT)
    }

    pub(super) fn command(&self, repo: &Repository) -> Result<Command> {
        if repo.distro.is_some()
            || !cfg!(windows) && (self.node_environment || self.needs_npm_root())
        {
            let mut command = repo.command("/usr/bin/env");
            command.args([
                "-u",
                "BASH_ENV",
                "-u",
                "ENV",
                "/bin/bash",
                "--noprofile",
                "--norc",
                "-c",
                r#"
export PATH="$HOME/.local/bin:$HOME/.dotnet/tools:$HOME/.cargo/bin:$PATH"
node_environment=$1
program=$2
shift 2
if [[ $node_environment == 1 ]] && ! command -v node >/dev/null && [[ -f $HOME/.nvm/nvm.sh ]]; then
    . "$HOME/.nvm/nvm.sh" >&2
fi
args=()
npm_root=''
for arg; do
    if [[ $arg == '{npm_root}' ]]; then
        if [[ -z $npm_root ]]; then
            executable=$(command -v -- "$program") || exit 1
            resolved=$(realpath -- "$executable" 2>/dev/null) || resolved=$executable
            if [[ $resolved == */node_modules/* ]]; then
                npm_root=${resolved%%/node_modules/*}/node_modules
            else
                npm_root=$(npm root -g) || exit 1
            fi
        fi
        arg=$npm_root
    fi
    args+=("$arg")
done
exec -- "$program" "${args[@]}"
"#,
                "unstaged-language-server",
                if self.node_environment { "1" } else { "0" },
                &self.program,
            ]);
            command.args(&self.args);
            return Ok(command);
        }

        if !cfg!(windows) {
            let mut command = repo.command(&self.program);
            command.args(&self.args);
            return Ok(command);
        }

        let executable = if let Some(tool) = &self.dotnet_tool {
            windows_program(&self.program).or_else(|_| windows_dotnet_tool(tool))?
        } else {
            windows_program(&self.program)?
        };
        let executable = executable
            .to_str()
            .ok_or("The language server path is not UTF-8.")?;
        let mut command = repo.command(executable);
        let npm_root = if let Some(relative) = &self.npm_entry {
            let entry = windows_npm_roots()
                .find_map(|root| {
                    let entry = root.join(relative);
                    entry.is_file().then_some((root, entry))
                })
                .ok_or_else(|| format!("Install {relative} in the Windows npm tools directory."))?;
            command.arg(entry.1);
            Some(entry.0)
        } else {
            None
        };
        for arg in &self.args {
            if arg == NPM_ROOT {
                command.arg(
                    npm_root
                        .as_ref()
                        .ok_or("The profile must specify an npm entry for {npm_root}.")?,
                );
            } else {
                command.arg(arg);
            }
        }
        Ok(command)
    }
}

fn windows_program(program: &str) -> Result<PathBuf> {
    let path = Path::new(program);
    if path.is_absolute() && path.is_file() {
        return Ok(path.to_path_buf());
    }
    if !program.contains(['/', '\\', ':']) {
        let mut executable = path.to_path_buf();
        if executable.extension().is_none() {
            executable.set_extension("exe");
        }
        if let Some(found) = std::env::var_os("PATH").and_then(|path| {
            std::env::split_paths(&path)
                .filter(|directory| directory.is_absolute())
                .map(|directory| directory.join(&executable))
                .find(|path| path.is_file())
        }) {
            return Ok(found);
        }
    }
    Err(format!("Install {program} or add it to your PATH."))
}

fn windows_dotnet_tool(tool: &str) -> Result<PathBuf> {
    let missing = || format!("Install the Windows .NET tool {tool}.");
    let tools =
        PathBuf::from(std::env::var_os("USERPROFILE").ok_or_else(missing)?).join(".dotnet/tools");
    let executable = tools.join(format!("{tool}.exe"));
    if executable.is_file() {
        return Ok(executable);
    }
    let mut shim = String::new();
    std::fs::File::open(tools.join(format!("{tool}.cmd")))
        .and_then(|file| file.take(4097).read_to_string(&mut shim))
        .map_err(|_| missing())?;
    let relative = shim
        .lines()
        .find_map(|line| line.strip_prefix("\"%~dp0")?.strip_suffix("\" %*"));
    let relative = relative
        .filter(|relative| shim.len() <= 4096 && is_relative_file(Path::new(relative)))
        .ok_or_else(missing)?;
    let executable = tools.join(relative).canonicalize().map_err(|_| missing())?;
    let store = tools
        .join(".store")
        .join(tool)
        .canonicalize()
        .map_err(|_| missing())?;
    if executable.starts_with(store)
        && executable.is_file()
        && executable
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("exe"))
    {
        Ok(executable)
    } else {
        Err(missing())
    }
}

impl Profile {
    pub(super) fn host_command(&self, repo: &Repository) -> Option<&CommandSpec> {
        if repo.distro.is_some() {
            self.commands.wsl.as_ref()
        } else if cfg!(windows) {
            self.commands.windows.as_ref()
        } else {
            self.commands.unix.as_ref()
        }
    }

    pub(super) fn command(&self, repo: &Repository, root: &Path) -> Result<Command> {
        let Some(host) = self.host_command(repo) else {
            return Err(format!(
                "{} has no language server configured for this host.",
                self.name
            ));
        };
        let mut working_repo = repo.clone();
        working_repo.directory = root.to_path_buf();
        host.command(&working_repo)
    }
}
