use super::{Repository, Result};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

impl Repository {
    pub fn label(&self) -> String {
        format!(
            "{}  ·  {}",
            self.environment_label(),
            self.directory.display()
        )
    }

    pub(crate) fn environment_label(&self) -> String {
        self.distro.as_deref().map_or_else(
            || {
                if cfg!(windows) {
                    "Windows".into()
                } else {
                    "Local Git".into()
                }
            },
            |distro| format!("WSL · {distro}"),
        )
    }

    pub(crate) fn open_terminal(&self) -> Result<()> {
        #[cfg(windows)]
        let mut command = {
            use std::os::windows::process::CommandExt as _;
            const CREATE_NEW_CONSOLE: u32 = 0x0000_0010;
            let mut command = windows_terminal(
                &system_directory()?,
                &self.directory,
                self.distro.as_deref(),
            );
            command.creation_flags(CREATE_NEW_CONSOLE);
            command
        };
        #[cfg(target_os = "macos")]
        let mut command = {
            let mut command = Command::new("/usr/bin/open");
            command.args(["-a", "Terminal"]).arg(&self.directory);
            command
        };
        #[cfg(all(unix, not(target_os = "macos")))]
        let mut command = {
            let mut command = Command::new(if Path::new("/usr/bin/xdg-terminal-exec").is_file() {
                "/usr/bin/xdg-terminal-exec"
            } else {
                "/usr/bin/x-terminal-emulator"
            });
            command.current_dir(&self.directory);
            command
        };
        let mut child = command.spawn().map_err(|error| {
            format!(
                "Could not open {}. {error}",
                command.get_program().to_string_lossy()
            )
        })?;
        std::thread::spawn(move || {
            let _ = child.wait();
        });
        Ok(())
    }

    pub fn command(&self, program: &str) -> Command {
        let mut command = if let Some(distro) = &self.distro {
            let mut command = Command::new("wsl.exe");
            command
                .args(["--distribution", distro, "--cd"])
                .arg(&self.directory)
                .args(["--exec", program]);
            command
        } else {
            let mut command = Command::new(program);
            command.current_dir(&self.directory);
            command
        };
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt as _;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            command.creation_flags(CREATE_NO_WINDOW);
        }
        command
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        command
    }
}

#[cfg(windows)]
fn system_directory() -> Result<PathBuf> {
    std::env::var_os("SystemRoot")
        .map(PathBuf::from)
        .filter(|root| root.is_absolute())
        .map(|root| root.join("System32"))
        .ok_or_else(|| "Could not locate the Windows system directory.".into())
}

#[cfg(any(windows, test))]
fn windows_terminal(system: &Path, directory: &Path, distro: Option<&str>) -> Command {
    if let Some(distro) = distro {
        let mut command = Command::new(system.join("wsl.exe"));
        command
            .args(["--distribution", distro, "--cd"])
            .arg(directory);
        command
    } else {
        let mut command = Command::new(system.join("WindowsPowerShell/v1.0/powershell.exe"));
        // Windows PowerShell treats brackets in its initial directory as wildcards.
        command
            .current_dir(system)
            .env("UNSTAGED_WORKTREE", directory)
            .args([
                "-NoLogo",
                "-NoProfile",
                "-NoExit",
                "-Command",
                "Set-Location -LiteralPath $env:UNSTAGED_WORKTREE",
            ]);
        command
    }
}

pub(super) fn location(directory: &Path) -> Result<(PathBuf, Option<String>)> {
    #[cfg(windows)]
    {
        use std::path::{Component, Prefix};
        let mut components = directory.components();
        if let Some(Component::Prefix(prefix)) = components.next()
            && let Prefix::UNC(server, distro) | Prefix::VerbatimUNC(server, distro) = prefix.kind()
            && (server.eq_ignore_ascii_case("wsl.localhost") || server.eq_ignore_ascii_case("wsl$"))
        {
            let distro = distro.to_str().ok_or("Invalid WSL distribution name.")?;
            let mut linux_path = String::from("/");
            for component in components {
                if matches!(component, Component::RootDir) {
                    continue;
                }
                if linux_path.len() > 1 {
                    linux_path.push('/');
                }
                linux_path.push_str(component.as_os_str().to_str().ok_or("Invalid WSL path.")?);
            }
            return Ok((linux_path.into(), Some(distro.into())));
        }
    }
    Ok((directory.to_path_buf(), None))
}

#[test]
fn terminal_keeps_native_and_wsl_paths_out_of_shell_commands() {
    let system = Path::new(r"C:\Windows\System32");
    let native = Path::new(r"C:\Work trees\Démo & $app [1]");
    let command = windows_terminal(system, native, None);
    assert_eq!(
        command.get_program(),
        system.join("WindowsPowerShell/v1.0/powershell.exe")
    );
    assert_eq!(command.get_current_dir(), Some(system));
    assert!(
        command
            .get_envs()
            .any(|(key, value)| key == "UNSTAGED_WORKTREE" && value == Some(native.as_os_str()))
    );
    assert!(
        command
            .get_args()
            .all(|arg| !arg.to_string_lossy().contains("$app"))
    );

    let linux = "/home/dev/Work trees/Démo & $app [1]; test";
    let command = windows_terminal(system, Path::new(linux), Some("Ubuntu-24.04"));
    assert_eq!(command.get_program(), system.join("wsl.exe"));
    assert_eq!(command.get_current_dir(), None);
    assert!(
        command
            .get_args()
            .eq(["--distribution", "Ubuntu-24.04", "--cd", linux])
    );
}

#[cfg(windows)]
#[test]
fn terminal_starts_in_native_worktree_directory() {
    let temp = tempfile::Builder::new()
        .prefix("native & [work tree] ")
        .tempdir()
        .unwrap();
    std::fs::write(temp.path().join("worktree-probe.txt"), "verified").unwrap();
    let output = windows_terminal(&system_directory().unwrap(), temp.path(), None)
        .arg("; Get-Content worktree-probe.txt; exit")
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    assert_eq!(
        String::from_utf8_lossy(&output.stdout).trim(),
        "verified",
        "{output:?}"
    );
}

#[cfg(windows)]
#[test]
#[ignore = "requires a Windows host with a WSL distro"]
fn terminal_starts_in_wsl_worktree_directory() {
    let distro = std::env::var("UNSTAGED_TEST_WSL_DISTRO").unwrap();
    let temp = tempfile::Builder::new()
        .prefix("wsl & [work tree] ")
        .tempdir_in(format!(r"\\wsl.localhost\{distro}\tmp"))
        .unwrap();
    let (directory, host) = location(temp.path()).unwrap();
    let output = windows_terminal(&system_directory().unwrap(), &directory, host.as_deref())
        .args(["--exec", "pwd"])
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    assert_eq!(
        String::from_utf8(output.stdout).unwrap().trim_end(),
        directory.to_str().unwrap()
    );
}
