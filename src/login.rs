use crate::{vault, Result};
use std::{
    io::{BufRead, BufReader},
    path::Path,
    process::{Child, Command, Stdio},
    sync::mpsc::{self, Receiver},
    thread,
};
use tempfile::TempDir;

pub struct Login {
    child: Child,
    directory: TempDir,
    output: Receiver<String>,
}
impl Login {
    pub fn start(root: &Path, binary: &str, device: bool) -> Result<Self> {
        let directory = tempfile::Builder::new()
            .prefix("login-")
            .tempdir_in(root)
            .map_err(|e| e.to_string())?;
        vault::private_dir(directory.path())?;
        vault::atomic_write(
            &directory.path().join("config.toml"),
            b"cli_auth_credentials_store = \"file\"\n",
        )?;
        let binary = binary.trim();
        let mut command;
        #[cfg(windows)]
        {
            if binary.is_empty() || binary == "codex" {
                // npm installations use codex.cmd. Only a fixed command is passed to the shell.
                command = Command::new("cmd.exe");
                command.args([
                    "/D",
                    "/C",
                    if device {
                        "codex login --device-auth"
                    } else {
                        "codex login"
                    },
                ]);
            } else {
                if !Path::new(binary).is_absolute()
                    || !binary.to_ascii_lowercase().ends_with(".exe")
                {
                    return Err("Supply an absolute path to the native codex.exe, or leave blank for npm Codex.".into());
                }
                command = Command::new(binary);
                command.arg("login");
                if device {
                    command.arg("--device-auth");
                }
            }
            use std::os::windows::process::CommandExt;
            command.creation_flags(0x08000000);
        }
        #[cfg(not(windows))]
        {
            let default =
                if cfg!(target_os = "macos") && Path::new("/opt/homebrew/bin/codex").exists() {
                    "/opt/homebrew/bin/codex"
                } else {
                    "codex"
                };
            if !binary.is_empty() && binary != "codex" && !Path::new(binary).is_absolute() {
                return Err("Supply an absolute path to the Codex CLI.".into());
            }
            command = Command::new(if binary.is_empty() { default } else { binary });
            use std::os::unix::process::CommandExt;
            command.process_group(0);
            command.arg("login");
            if device {
                command.arg("--device-auth");
            }
        }
        command
            .current_dir(directory.path())
            .env("CODEX_HOME", directory.path())
            .env_remove("OPENAI_API_KEY")
            .env_remove("CODEX_ACCESS_TOKEN")
            .env("NO_COLOR", "1")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut child = command
            .spawn()
            .map_err(|e| format!("Cannot launch official Codex CLI: {e}"))?;
        let (sender, output) = mpsc::channel();
        if let Some(stream) = child.stdout.take() {
            let sender = sender.clone();
            thread::spawn(move || {
                for line in BufReader::new(stream)
                    .lines()
                    .map_while(std::result::Result::ok)
                {
                    let _ = sender.send(line);
                }
            });
        }
        if let Some(stream) = child.stderr.take() {
            thread::spawn(move || {
                for line in BufReader::new(stream)
                    .lines()
                    .map_while(std::result::Result::ok)
                {
                    let _ = sender.send(line);
                }
            });
        }
        Ok(Self {
            child,
            directory,
            output,
        })
    }
    pub fn lines(&self) -> impl Iterator<Item = String> + '_ {
        self.output.try_iter()
    }
    pub fn poll(&mut self) -> Result<Option<Vec<u8>>> {
        match self.child.try_wait().map_err(|e| e.to_string())? {
            None => Ok(None),
            Some(status) if status.success() => {
                let raw =
                    vault::read_limited(&self.directory.path().join("auth.json"), 2 * 1024 * 1024)?;
                vault::identity(&raw)?;
                Ok(Some(raw))
            }
            Some(status) => Err(format!("Codex login ended unsuccessfully ({status}).")),
        }
    }
}
impl Drop for Login {
    fn drop(&mut self) {
        if self.child.try_wait().ok().flatten().is_none() {
            #[cfg(windows)]
            {
                use std::os::windows::process::CommandExt;
                let _ = Command::new("taskkill.exe")
                    .args(["/PID", &self.child.id().to_string(), "/T", "/F"])
                    .creation_flags(0x08000000)
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .status();
            }
            #[cfg(unix)]
            {
                // The CLI was started in its own process group; stop only that group.
                unsafe {
                    libc::kill(-(self.child.id() as i32), libc::SIGKILL);
                }
            }
            let _ = self.child.kill();
        }
        let _ = self.child.wait();
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
    use std::{
        fs,
        os::unix::fs::PermissionsExt,
        time::{Duration, Instant},
    };
    #[test]
    fn isolated_login_uses_temporary_home_and_leaves_existing_file() {
        let home = tempfile::tempdir().unwrap();
        let root = home.path().join("vault");
        vault::private_dir(&root).unwrap();
        let live = home.path().join("auth.json");
        fs::write(&live, b"existing live credentials").unwrap();
        let script = home.path().join("fake-codex");
        let claims = URL_SAFE_NO_PAD.encode(br#"{"sub":"fake-user"}"#);
        let auth = format!(
            r#"{{"auth_mode":"chatgpt","tokens":{{"id_token":"fake.{}.fake","account_id":"workspace","access_token":"fake","refresh_token":"fake"}}}}"#,
            claims
        );
        fs::write(&script, format!("#!/bin/sh\n[ \"$1\" = login ] || exit 1\n[ \"$2\" = --device-auth ] || exit 1\nprintf '%s' '{}' > \"$CODEX_HOME/auth.json\"\n", auth)).unwrap();
        fs::set_permissions(&script, fs::Permissions::from_mode(0o700)).unwrap();
        let mut login = Login::start(&root, script.to_str().unwrap(), true).unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        let result = loop {
            if let Some(raw) = login.poll().unwrap() {
                break raw;
            }
            assert!(Instant::now() < deadline);
            thread::sleep(Duration::from_millis(10));
        };
        assert_eq!(result, auth.as_bytes());
        drop(login);
        assert_eq!(fs::read(&live).unwrap(), b"existing live credentials");
        assert_eq!(fs::read_dir(root).unwrap().count(), 0);
    }
}
