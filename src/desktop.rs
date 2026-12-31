//! Desktop restart orchestration. Verified process cleanup and no conversation writes.
use crate::{
    vault::{self, Vault},
    Result,
};
use serde_json::Value;
use std::{
    path::{Path, PathBuf},
    process::{Command, Stdio},
    thread,
    time::{Duration, Instant},
};
use sysinfo::{Pid, Process, System};

#[derive(Debug, Clone, PartialEq, Eq)]
struct Desktop {
    was_open: bool,
    pid: Pid,
    started: u64,
    exe: PathBuf,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct OwnedTarget {
    pid: Pid,
    started: u64,
    exe: PathBuf,
}

impl OwnedTarget {
    fn capture(system: &System, process: &Process) -> Option<Self> {
        if !is_codex_process(process) || !same_user(system, process) {
            return None;
        }
        Some(Self {
            pid: process.pid(),
            started: process.start_time(),
            exe: process.exe()?.to_owned(),
        })
    }

    fn matches(&self, system: &System, process: &Process) -> bool {
        self.pid == process.pid()
            && self.started == process.start_time()
            && process.exe() == Some(self.exe.as_path())
            && is_codex_process(process)
            && same_user(system, process)
    }
}

fn path_is_desktop(path: &Path) -> bool {
    let path = path
        .to_string_lossy()
        .replace('\\', "/")
        .to_ascii_lowercase();
    let name = path.rsplit('/').next().unwrap_or("");
    // Windows Store packages use either Codex.exe or ChatGPT.exe as the app
    // entry point. The bundled resources/codex.exe is a backend, not a root.
    if matches!(name, "codex.exe" | "chatgpt.exe") {
        let package = store_package(path.as_ref()).is_some();
        return (package && path.ends_with(&format!("/app/{name}")))
            || [
                format!("/programs/codex/{name}"),
                format!("/programs/codex/app/{name}"),
                format!("/openai/codex/app/{name}"),
            ]
            .iter()
            .any(|suffix| path.ends_with(suffix));
    }
    // macOS app bundle only, never the resources/codex CLI.
    if matches!(name, "codex" | "chatgpt")
        && path.ends_with(&format!("/codex.app/contents/macos/{name}"))
    {
        return true;
    }
    // Explicit Linux desktop executable, not the standalone Codex CLI.
    name == "codex-desktop" || (name == "codex" && path.ends_with("/codex-desktop/codex"))
}

// The packaged Windows sandbox service can remain running under the service
// manager after Desktop quits. It is not a Codex authentication session and
// must never be stopped, elevated, or treated as a detached app-server.
fn is_sandbox_service(name: &str) -> bool {
    name.eq_ignore_ascii_case("codex-windows-sandbox-service.exe")
        || name.eq_ignore_ascii_case("codex-windows-sandbox-service")
}

fn is_auth_session_name(name: &str) -> bool {
    let name = name.to_ascii_lowercase();
    if is_sandbox_service(&name) {
        return false;
    }
    name == "codex"
        || name == "codex.exe"
        || name == "codex-app-server"
        || name == "codex-app-server.exe"
        || name == "codex-desktop"
        || name.starts_with("codex helper")
        || name.starts_with("codex-") && !name.starts_with("codex-switch")
}

pub(crate) fn is_codex_process(process: &Process) -> bool {
    let name = process.name().to_string_lossy();
    if is_sandbox_service(&name) {
        return false;
    }
    is_auth_session_name(&name)
        || process
            .exe()
            .is_some_and(|path| path_is_desktop(path) || store_component(path))
}

fn is_root(process: &Process) -> bool {
    process.exe().is_some_and(path_is_desktop)
        && !process.cmd().iter().any(|arg| {
            let arg = arg.to_string_lossy();
            arg.starts_with("--type=") || arg == "--type" || arg == "app-server"
        })
}

fn same_user(system: &System, process: &Process) -> bool {
    let Ok(pid) = sysinfo::get_current_pid() else {
        return false;
    };
    let Some(me) = system.process(pid) else {
        return false;
    };
    matches!((me.user_id(), process.user_id()), (Some(a), Some(b)) if a == b)
}

fn descendant(system: &System, mut pid: Pid, root: Pid) -> bool {
    for _ in 0..128 {
        if pid == root {
            return true;
        }
        let Some(parent) = system.process(pid).and_then(Process::parent) else {
            return false;
        };
        if parent == pid {
            return false;
        }
        pid = parent;
    }
    false
}

fn normalized_path(path: &Path) -> String {
    path.to_string_lossy()
        .replace('\\', "/")
        .to_ascii_lowercase()
}

/// The official Store family, not a similarly named directory or unpackaged CLI.
fn store_package(path: &Path) -> Option<String> {
    let path = normalized_path(path);
    let segments: Vec<_> = path.split('/').collect();
    let index = segments.windows(2).position(|pair| {
        pair[0] == "windowsapps"
            && pair[1].starts_with("openai.codex_")
            && pair[1].ends_with("__2p2nqsd0c76g0")
    })?;
    (segments.len() > index + 2).then(|| segments[..=index + 1].join("/"))
}

fn store_component(path: &Path) -> bool {
    let name = normalized_path(path);
    let name = name.rsplit('/').next().unwrap_or("");
    store_package(path).is_some()
        && !is_sandbox_service(name)
        && !matches!(name, "node.exe" | "node")
}

fn same_store_package(root: &Path, process: &Path) -> bool {
    store_component(process)
        && store_package(root)
            .is_some_and(|package| store_package(process).as_ref() == Some(&package))
}

/// A detached daemon is eligible only when its executable is in the exact
/// verified desktop installation and it is an app-server, not an arbitrary CLI.
fn bundled_backend_path(root: &Path, backend: &Path, app_server_argument: bool) -> bool {
    let root = normalized_path(root);
    let backend = normalized_path(backend);
    let Some((directory, _)) = root.rsplit_once('/') else {
        return false;
    };
    let Some((backend_directory, name)) = backend.rsplit_once('/') else {
        return false;
    };
    let resources = if directory.ends_with("/contents/macos") {
        format!("{}/resources", directory.trim_end_matches("/macos"))
    } else {
        format!("{directory}/resources")
    };
    if backend_directory != resources && backend_directory != format!("{resources}/bin") {
        return false;
    }
    matches!(name, "codex-app-server" | "codex-app-server.exe")
        || (matches!(name, "codex" | "codex.exe") && app_server_argument)
}

fn bundled_backend(root: &Path, system: &System, process: &Process) -> bool {
    is_codex_process(process)
        && same_user(system, process)
        && process.exe().is_some_and(|path| {
            same_store_package(root, path) && !is_root(process)
                || bundled_backend_path(
                    root,
                    path,
                    process.cmd().iter().any(|arg| arg == "app-server"),
                )
        })
}

fn belongs_to_desktop(system: &System, process: &Process, root: &Process) -> bool {
    OwnedTarget::capture(system, process).is_some()
        && (descendant(system, process.pid(), root.pid())
            || root.exe().is_some_and(|exe| {
                bundled_backend(exe, system, process)
                    || process
                        .exe()
                        .is_some_and(|path| same_store_package(exe, path))
            }))
}

fn describe_processes<'a>(processes: impl Iterator<Item = &'a Process>) -> String {
    let mut names: Vec<_> = processes
        .map(|p| format!("{} (PID {})", p.name().to_string_lossy(), p.pid().as_u32()))
        .collect();
    names.sort();
    names.truncate(8);
    names.join(", ")
}

fn detect(system: &System) -> Result<Option<Desktop>> {
    let roots: Vec<_> = system
        .processes()
        .values()
        .filter(|p| is_root(p) && same_user(system, p))
        .filter(|p| {
            !p.parent()
                .and_then(|parent| system.process(parent))
                .is_some_and(is_root)
        })
        .collect();
    if roots.is_empty() {
        let running: Vec<_> = system
            .processes()
            .values()
            .filter(|p| is_codex_process(p))
            .collect();
        if running.is_empty() {
            return Ok(None);
        }
        // A closed Store window can leave an entire package backend alive.
        // Drain it even without a root, but only when every remaining auth
        // process is proved to be from the same official package and user.
        let anchor = running[0];
        if let Some(exe) = anchor.exe().filter(|path| store_component(path)) {
            if running.iter().all(|p| {
                same_user(system, p) && p.exe().is_some_and(|path| same_store_package(exe, path))
            }) {
                return Ok(Some(Desktop {
                    was_open: false,
                    pid: anchor.pid(),
                    started: anchor.start_time(),
                    exe: exe.to_owned(),
                }));
            }
        }
        let running = describe_processes(running.into_iter());
        return Err(format!("Codex is running, but no supported current-user desktop root or isolated Store package could be verified. Detected: {running}. Close these sessions before switching."));
    }
    // Electron may expose multiple roots from the same registered package.
    // They are one desktop application for switching purposes. Do not mix
    // unrelated installations or different package versions.
    let root = roots[0];
    if roots.len() != 1 {
        let single_store = root.exe().is_some_and(|exe| {
            roots
                .iter()
                .all(|p| p.exe().is_some_and(|path| same_store_package(exe, path)))
        });
        if !single_store {
            return Err("More than one Codex Desktop installation is running. Close the extra instances before switching.".into());
        }
    }
    #[cfg(windows)]
    let root = roots
        .iter()
        .find(|p| windows_native::has_visible_window(p.pid()))
        .copied()
        .unwrap_or(root);
    if system
        .processes()
        .values()
        .any(|p| is_codex_process(p) && !belongs_to_desktop(system, p, root))
    {
        let running = describe_processes(
            system
                .processes()
                .values()
                .filter(|p| is_codex_process(p) && !belongs_to_desktop(system, p, root)),
        );
        return Err(format!("A separate Codex CLI, IDE extension, server or another user's process is running: {running}. Close that session first; only the verified desktop app can be restarted automatically."));
    }
    Ok(Some(Desktop {
        was_open: true,
        pid: root.pid(),
        started: root.start_time(),
        exe: root
            .exe()
            .ok_or("Desktop executable unavailable")?
            .to_owned(),
    }))
}

pub fn thread_id(input: &str) -> Option<String> {
    let input = input.trim();
    let value = input.strip_prefix("codex://threads/").unwrap_or(input);
    if value.len() != 36 {
        return None;
    }
    for (index, byte) in value.bytes().enumerate() {
        if matches!(index, 8 | 13 | 18 | 23) {
            if byte != b'-' {
                return None;
            }
        } else if !byte.is_ascii_hexdigit() {
            return None;
        }
    }
    Some(value.to_ascii_lowercase())
}

fn last_activity(state: &Value) -> Option<String> {
    // Desktop's local persisted state is version-dependent. Only read the
    // activity map; never log, export or modify the rest of the state.
    let map = state
        .get("electron-persisted-atom-state")
        .and_then(|v| v.get("thread-user-activity-times-v1"))
        .or_else(|| state.get("thread-user-activity-times-v1"))?
        .as_object()?;
    map.iter()
        .filter_map(|(key, value)| {
            let parts: Vec<String> = serde_json::from_str(key).ok()?;
            if parts.len() != 2 || parts[0] != "local" {
                return None;
            }
            let time = value.as_u64().or_else(|| {
                value
                    .as_f64()
                    .filter(|n| n.is_finite() && *n >= 0.0)
                    .map(|n| n as u64)
            })?;
            Some((time, thread_id(&parts[1])?))
        })
        .max_by_key(|(time, _)| *time)
        .map(|(_, id)| id)
}

fn recent_thread(home: &Path) -> Option<String> {
    let bytes =
        vault::read_limited(&home.join(".codex-global-state.json"), 32 * 1024 * 1024).ok()?;
    let state: Value = serde_json::from_slice(&bytes).ok()?;
    last_activity(&state)
}

fn hidden_command(program: &str) -> Command {
    let mut command = Command::new(program);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x08000000);
    }
    command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    command
}

impl Desktop {
    fn still_running(&self, system: &System) -> bool {
        system
            .process(self.pid)
            .is_some_and(|p| p.start_time() == self.started && p.exe() == Some(self.exe.as_path()))
    }

    fn capture_targets(&self, system: &System, targets: &mut Vec<OwnedTarget>) {
        // Refresh identities before every shutdown stage. Retain the original
        // PID/start-time/executable records even after the parent has exited.
        let root_pid = self.still_running(system).then_some(self.pid);
        let live_parents: Vec<_> = targets
            .iter()
            .filter_map(|target| {
                system
                    .process(target.pid)
                    .filter(|process| target.matches(system, process))
                    .map(|_| target.pid)
            })
            .collect();
        for process in system.processes().values() {
            if !is_codex_process(process) {
                continue;
            }
            let eligible = root_pid.is_some_and(|root| descendant(system, process.pid(), root))
                || live_parents
                    .iter()
                    .any(|parent| descendant(system, process.pid(), *parent))
                || bundled_backend(&self.exe, system, process)
                || (root_pid.is_some()
                    && process
                        .exe()
                        .is_some_and(|path| same_store_package(&self.exe, path))
                    && !is_root(process));
            if eligible {
                if let Some(target) = OwnedTarget::capture(system, process) {
                    if !targets.contains(&target) {
                        targets.push(target);
                    }
                }
            }
        }
    }

    fn remaining(&self, targets: &mut Vec<OwnedTarget>, timeout: Duration) -> Result<bool> {
        let deadline = Instant::now() + timeout;
        let mut quiet_since = None;
        loop {
            let system = System::new_all();
            self.capture_targets(&system, targets);
            if !system.processes().values().any(is_codex_process) {
                if quiet_since.get_or_insert_with(Instant::now).elapsed()
                    >= Duration::from_millis(650)
                {
                    return Ok(true);
                }
            } else {
                quiet_since = None;
            }
            let unknown = describe_processes(system.processes().values().filter(|process| {
                is_codex_process(process)
                    && !targets
                        .iter()
                        .any(|target| target.matches(&system, process))
            }));
            if !unknown.is_empty() {
                return Err(format!("Unrelated or unverified Codex process still running: {unknown}. No credentials were changed."));
            }
            if Instant::now() >= deadline {
                return Ok(false);
            }
            thread::sleep(Duration::from_millis(300));
        }
    }

    fn cleanup(&self, targets: &mut Vec<OwnedTarget>, force: bool) -> Result<()> {
        let system = System::new_all();
        self.capture_targets(&system, targets);
        let unknown = describe_processes(system.processes().values().filter(|process| {
            is_codex_process(process)
                && !targets
                    .iter()
                    .any(|target| target.matches(&system, process))
        }));
        if !unknown.is_empty() {
            return Err(format!("Unrelated or unverified Codex process still running: {unknown}. No credentials were changed."));
        }
        // Root first to stop respawning children, then individual captured
        // backends. Never taskkill /IM or /T an unverified process tree.
        targets.sort_by_key(|target| (target.pid != self.pid, target.pid.as_u32()));
        for target in targets.iter() {
            let current = System::new_all();
            let Some(process) = current.process(target.pid) else {
                continue;
            };
            if !target.matches(&current, process) {
                continue;
            }
            #[cfg(windows)]
            {
                if force {
                    windows_native::terminate(target);
                } else {
                    let _ = hidden_command("taskkill.exe")
                        .args(["/PID", &target.pid.as_u32().to_string()])
                        .status();
                }
            }
            #[cfg(unix)]
            {
                let signal = if force {
                    sysinfo::Signal::Kill
                } else {
                    sysinfo::Signal::Term
                };
                let _ = process.kill_with(signal);
            }
        }
        Ok(())
    }

    fn close(&self, allow_force: bool) -> Result<()> {
        let system = System::new_all();
        if self.still_running(&system)
            && !system
                .process(self.pid)
                .is_some_and(|p| same_user(&system, p))
        {
            return Err("Cannot verify ownership of the Codex Desktop process.".into());
        }
        // Capture every relevant desktop-owned process before closing its parent.
        let mut targets = Vec::new();
        self.capture_targets(&system, &mut targets);
        // Initial Store processes are observed before close and can include
        // multiple independent Electron roots owned by this user.
        for process in system.processes().values() {
            if process
                .exe()
                .is_some_and(|path| same_store_package(&self.exe, path))
            {
                if let Some(target) = OwnedTarget::capture(&system, process) {
                    if !targets.contains(&target) {
                        targets.push(target);
                    }
                }
            }
        }
        if self.was_open && self.still_running(&system) {
            #[cfg(windows)]
            {
                for target in &targets {
                    if system
                        .process(target.pid)
                        .is_some_and(|p| target.matches(&system, p) && is_root(p))
                    {
                        windows_native::close_windows(target.pid);
                    }
                }
            }
            #[cfg(target_os = "macos")]
            {
                let _ = hidden_command("osascript")
                    .args(["-e", "tell application \"Codex\" to quit"])
                    .status();
            }
            #[cfg(target_os = "linux")]
            {
                let _ = hidden_command("kill")
                    .args(["-TERM", &self.pid.as_u32().to_string()])
                    .status();
            }
        }
        if self.remaining(&mut targets, Duration::from_secs(3))? {
            return Ok(());
        }

        // Many Windows Electron backends survive CloseMainWindow. Request
        // normal termination of each verified surviving target explicitly.
        // Windows Store switching normally needs explicit termination of
        // windowless Electron helpers. If allowed, do not waste a second
        // graceful-close timeout on them.
        if !cfg!(windows) || !allow_force {
            self.cleanup(&mut targets, false)?;
            if self.remaining(&mut targets, Duration::from_secs(5))? {
                return Ok(());
            }
        }

        if allow_force {
            let deadline = Instant::now() + Duration::from_secs(10);
            while Instant::now() < deadline {
                self.cleanup(&mut targets, true)?;
                if self.remaining(&mut targets, Duration::from_millis(1200))? {
                    return Ok(());
                }
            }
        }
        let system = System::new_all();
        let running =
            describe_processes(system.processes().values().filter(|p| is_codex_process(p)));
        if running.is_empty() {
            return Err("Codex did not remain stopped long enough to switch safely. No credentials were changed.".into());
        }
        let suggestion = if allow_force {
            "The remaining processes resisted termination. Close them manually."
        } else {
            "Enable 'Automatically terminate stalled desktop processes' and retry after saving any active work."
        };
        Err(format!(
            "Codex processes did not exit: {running}. No credentials were changed. {suggestion}"
        ))
    }

    fn wait_reopened(&self) -> bool {
        let deadline = Instant::now() + Duration::from_secs(8);
        loop {
            let system = System::new_all();
            if system.processes().values().any(|process| {
                if !is_root(process) || !same_user(&system, process) {
                    return false;
                }
                #[cfg(windows)]
                if store_package(&self.exe).is_some() {
                    return windows_native::has_visible_window(process.pid());
                }
                true
            }) {
                return true;
            }
            if Instant::now() >= deadline {
                return false;
            }
            thread::sleep(Duration::from_millis(350));
        }
    }

    fn reopen(&self, thread: Option<&str>) -> Result<()> {
        let link = thread.map(|id| format!("codex://threads/{id}"));
        #[cfg(target_os = "macos")]
        {
            let bundle = self
                .exe
                .ancestors()
                .find(|p| p.extension().is_some_and(|x| x == "app"))
                .ok_or("Codex app bundle not found")?;
            let mut command = hidden_command("open");
            command.arg("-a").arg(bundle);
            if let Some(link) = &link {
                command.arg(link);
            }
            let status = command.status().map_err(|e| e.to_string())?;
            if status.success() && self.wait_reopened() {
                return Ok(());
            }
            return Err("macOS could not verify that Codex reopened.".into());
        }
        #[cfg(windows)]
        if store_package(&self.exe).is_some() {
            // Activate the registered MSIX application, never directly run an
            // executable inside WindowsApps (package activation matters).
            let activated = windows_native::activate();
            if activated.is_err() || !self.wait_reopened() {
                // In some Windows builds activation returns success before
                // the window appears, or the package stays suspended.
                hidden_command("explorer.exe")
                    .arg(r"shell:AppsFolder\OpenAI.Codex_2p2nqsd0c76g0!App")
                    .spawn()
                    .map_err(|error| format!("Windows could not activate Codex: {error}"))?;
                if !self.wait_reopened() {
                    let detail = activated
                        .err()
                        .unwrap_or_else(|| "No visible Codex window appeared.".into());
                    return Err(format!("Windows could not verify that Codex reopened: {detail} Open Codex manually."));
                }
            }
            if let Some(link) = &link {
                hidden_command("explorer.exe")
                    .arg(link)
                    .spawn()
                    .map_err(|_| {
                        "Codex was reopened, but the chat link could not be dispatched."
                    })?;
            }
            return Ok(());
        }
        #[cfg(any(windows, target_os = "linux"))]
        {
            let mut command = Command::new(&self.exe);
            command
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null());
            if let Some(parent) = self.exe.parent() {
                command.current_dir(parent);
            }
            if let Some(link) = &link {
                command.arg(link);
            }
            if command.spawn().is_ok() && self.wait_reopened() {
                return Ok(());
            }
            Err("Could not reopen the Codex Desktop executable. Start Codex manually.".into())
        }
    }
}

/// Switch, preserving latest outgoing auth through Vault::switch. An explicit
/// link overrides inferred local activity. Returns a human-readable outcome.
pub fn switch_desktop(
    vault: &mut Vault,
    id: &str,
    preferred: &str,
    allow_force: bool,
) -> Result<String> {
    vault::require_file_store(&vault.home)?;
    vault.preflight_switch(id)?;
    let explicit = if preferred.trim().is_empty() {
        None
    } else {
        Some(
            thread_id(preferred)
                .ok_or("Enter a Codex thread UUID or codex://threads/<UUID> link.")?,
        )
    };
    let system = System::new_all();
    let Some(desktop) = detect(&system)? else {
        vault.switch(id)?;
        return Ok("Login switched. Codex was not running.".into());
    };
    let before = explicit.clone().or_else(|| recent_thread(&vault.home));
    if let Err(error) = desktop.close(allow_force) {
        // If a root quit but an unrelated/lingering backend blocked the switch,
        // restore the desktop with its unchanged login when possible.
        let system = System::new_all();
        if desktop.was_open
            && !desktop.still_running(&system)
            && !system.processes().values().any(is_root)
        {
            let restart = desktop.reopen(before.as_deref());
            return match restart {
                Ok(()) => Err(format!(
                    "{error} Codex was reopened with its unchanged login."
                )),
                Err(restart_error) => {
                    Err(format!("{error} Reopening also failed: {restart_error}"))
                }
            };
        }
        return Err(error);
    }
    // The final window state may be flushed only at normal shutdown.
    let thread = explicit.or_else(|| recent_thread(&vault.home)).or(before);
    let result = vault.switch(id);
    if !desktop.was_open {
        result?;
        return Ok(
            "Login switched. Leftover Codex Desktop processes were stopped; open Codex when ready."
                .into(),
        );
    }
    let restart = desktop.reopen(thread.as_deref());
    match (result, restart) {
        (Ok(()), Ok(())) => Ok(if thread.is_some() {
            "Account switched. Codex reopened; previous chat link requested.".into()
        } else {
            "Account switched. Codex reopened; no recent local chat ID was available.".into()
        }),
        (Ok(()), Err(error)) => Err(format!("Account switched, but reopening failed: {error}")),
        (Err(error), Ok(())) => Err(format!(
            "Switch failed: {error} Codex restart was requested."
        )),
        (Err(error), Err(reopen_error)) => Err(format!(
            "Switch failed: {error} Reopening also failed: {reopen_error}"
        )),
    }
}

#[cfg(windows)]
mod windows_native {
    use super::*;
    use windows::{
        core::{w, PCWSTR},
        Win32::{
            Foundation::{CloseHandle, BOOL, HWND, LPARAM, WPARAM},
            System::{
                Com::{
                    CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_INPROC_SERVER,
                    CLSCTX_LOCAL_SERVER, COINIT_MULTITHREADED,
                },
                Threading::{OpenProcess, TerminateProcess, PROCESS_TERMINATE},
            },
            UI::{
                Shell::{
                    ApplicationActivationManager, IApplicationActivationManager, AO_NOERRORUI,
                },
                WindowsAndMessaging::{
                    EnumWindows, GetWindowThreadProcessId, IsWindowVisible, PostMessageW, WM_CLOSE,
                },
            },
        },
    };

    pub(super) fn close_windows(pid: Pid) {
        unsafe extern "system" fn close(hwnd: HWND, data: LPARAM) -> BOOL {
            let mut pid = 0;
            GetWindowThreadProcessId(hwnd, Some(&mut pid));
            if pid == data.0 as u32 && IsWindowVisible(hwnd).as_bool() {
                let _ = PostMessageW(hwnd, WM_CLOSE, WPARAM(0), LPARAM(0));
            }
            BOOL(1)
        }
        unsafe {
            let _ = EnumWindows(Some(close), LPARAM(pid.as_u32() as isize));
        }
    }

    pub(super) fn has_visible_window(pid: Pid) -> bool {
        struct Search {
            pid: u32,
            found: bool,
        }
        unsafe extern "system" fn inspect(hwnd: HWND, data: LPARAM) -> BOOL {
            let search = &mut *(data.0 as *mut Search);
            let mut pid = 0;
            GetWindowThreadProcessId(hwnd, Some(&mut pid));
            if pid == search.pid && IsWindowVisible(hwnd).as_bool() {
                search.found = true;
                return BOOL(0);
            }
            BOOL(1)
        }
        let mut search = Search {
            pid: pid.as_u32(),
            found: false,
        };
        unsafe {
            let _ = EnumWindows(Some(inspect), LPARAM((&mut search as *mut Search) as isize));
        }
        search.found
    }

    // Hold an OS handle while checking the live PID identity. Terminating
    // this handle cannot accidentally terminate a subsequently recycled PID.
    pub(super) fn terminate(target: &OwnedTarget) {
        unsafe {
            let Ok(handle) = OpenProcess(PROCESS_TERMINATE, false, target.pid.as_u32()) else {
                return;
            };
            let system = System::new_all();
            if system
                .process(target.pid)
                .is_some_and(|p| target.matches(&system, p))
            {
                let _ = TerminateProcess(handle, 1);
            }
            let _ = CloseHandle(handle);
        }
    }

    pub(super) fn activate() -> Result<()> {
        unsafe {
            CoInitializeEx(None, COINIT_MULTITHREADED)
                .ok()
                .map_err(|e| e.to_string())?;
            let result = (|| {
                let manager: IApplicationActivationManager = CoCreateInstance(
                    &ApplicationActivationManager,
                    None,
                    CLSCTX_INPROC_SERVER | CLSCTX_LOCAL_SERVER,
                )
                .map_err(|e| e.to_string())?;
                manager
                    .ActivateApplication(
                        w!("OpenAI.Codex_2p2nqsd0c76g0!App"),
                        PCWSTR::null(),
                        AO_NOERRORUI,
                    )
                    .map(|_| ())
                    .map_err(|e| e.to_string())
            })();
            CoUninitialize();
            result
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_exact_installation_app_servers_can_be_detached_targets() {
        let root = Path::new(
            r"C:\Program Files\WindowsApps\OpenAI.Codex_26.707_x64__example\app\ChatGPT.exe",
        );
        let backend = Path::new(
            r"C:\Program Files\WindowsApps\OpenAI.Codex_26.707_x64__example\app\resources\codex.exe",
        );
        assert!(bundled_backend_path(root, backend, true));
        assert!(!bundled_backend_path(root, backend, false));
        assert!(!bundled_backend_path(
            root,
            Path::new(
                r"C:\Program Files\WindowsApps\OpenAI.Codex_26.707_x64__example\app\resources\codex-windows-sandbox-service.exe"
            ),
            true
        ));
        assert!(!bundled_backend_path(
            root,
            Path::new(r"C:\Users\me\node_modules\codex.exe"),
            true
        ));
        assert!(!bundled_backend_path(
            root,
            Path::new(r"C:\Program Files\WindowsApps\OpenAI.Codex_other\app\resources\codex.exe"),
            true
        ));
    }

    #[test]
    fn sandbox_service_is_not_an_auth_session() {
        assert!(!is_auth_session_name("codex-windows-sandbox-service.exe"));
        assert!(!is_auth_session_name("Codex-Windows-Sandbox-Service.EXE"));
        assert!(!is_auth_session_name("codex-windows-sandbox-service"));
        assert!(is_auth_session_name("codex.exe"));
        assert!(is_auth_session_name("codex-app-server.exe"));
        assert!(is_auth_session_name("codex-command-runner.exe"));
    }

    #[test]
    fn only_desktop_paths_are_eligible() {
        assert!(path_is_desktop(Path::new(
            r"C:\Program Files\WindowsApps\OpenAI.Codex_26.707_x64__2p2nqsd0c76g0\app\ChatGPT.exe"
        )));
        assert!(path_is_desktop(Path::new(
            r"C:\Program Files\WindowsApps\OpenAI.Codex_26.313_x64__2p2nqsd0c76g0\app\Codex.exe"
        )));
        assert!(!path_is_desktop(Path::new(
            r"C:\Program Files\WindowsApps\OpenAI.Codex_26.707_x64__2p2nqsd0c76g0\app\resources\codex.exe"
        )));
        assert!(!path_is_desktop(Path::new(
            r"C:\Program Files\WindowsApps\OpenAI.ChatGPT_1_x64__abc\app\ChatGPT.exe"
        )));
        assert!(path_is_desktop(Path::new(
            "/Applications/Codex.app/Contents/MacOS/Codex"
        )));
        assert!(!path_is_desktop(Path::new("/usr/bin/codex")));
    }
    #[test]
    fn store_identity_and_detached_components() {
        let root = Path::new(
            r"C:\Program Files\WindowsApps\OpenAI.Codex_1.2_x64__2p2nqsd0c76g0\app\Codex.exe",
        );
        let component = Path::new(
            r"C:\Program Files\WindowsApps\OpenAI.Codex_1.2_x64__2p2nqsd0c76g0\app\resources\bin\codex.exe",
        );
        assert!(same_store_package(root, component));
        assert!(store_component(component));
        assert!(!store_component(Path::new(
            r"C:\Program Files\WindowsApps\OpenAI.Codex_1.2_x64__2p2nqsd0c76g0\app\resources\node.exe"
        )));
        assert!(!store_component(Path::new(
            r"C:\Program Files\WindowsApps\OpenAI.Codex_1.2_x64__2p2nqsd0c76g0\app\resources\codex-windows-sandbox-service.exe"
        )));
        assert!(!store_component(Path::new(
            r"C:\Users\me\OpenAI.Codex_1.2_x64__2p2nqsd0c76g0\app\Codex.exe"
        )));
        assert!(!store_component(Path::new(
            r"C:\Program Files\WindowsApps\OpenAI.Codex_1.2_x64__fake\app\Codex.exe"
        )));
        assert!(!same_store_package(
            root,
            Path::new(
                r"C:\Program Files\WindowsApps\OpenAI.Codex_2.0_x64__2p2nqsd0c76g0\app\Codex.exe"
            )
        ));
    }

    #[test]
    fn selects_only_latest_local_activity() {
        let a = "aaaaaaaa-aaaa-aaaa-aaaa-aaaaaaaaaaaa";
        let b = "bbbbbbbb-bbbb-bbbb-bbbb-bbbbbbbbbbbb";
        let state = serde_json::json!({"electron-persisted-atom-state": {"thread-user-activity-times-v1": {
            (format!("[\"local\",\"{a}\"]")): 4,
            (format!("[\"local\",\"{b}\"]")): 8,
            (format!("[\"remote\",\"{a}\"]")): 15
        }}});
        assert_eq!(last_activity(&state).as_deref(), Some(b));
        assert_eq!(
            thread_id(&format!("codex://threads/{a}")).as_deref(),
            Some(a)
        );
        assert!(thread_id("codex://threads/../../bad").is_none());
    }
}
