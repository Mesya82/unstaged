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
