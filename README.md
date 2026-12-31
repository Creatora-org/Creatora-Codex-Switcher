# Creatora Codex Switch — native rewrite

Rust + egui/eframe, using the Glow renderer and OS windowing. No Tauri, Node.js, HTML, JavaScript, WebView, browser frontend, written web server or database. The login browser is opened only by the official Codex CLI (or the user for device authentication). This is an independent rewrite of the 0.1.0 source, informed by the account-switching behavior described at https://github.com/Lampese/codex-switcher.

## Build and run

Install Rust through https://rustup.rs/ and install the official Codex CLI separately. The switcher does not embed or redistribute Codex. The application executable, and its normal OS graphics dependencies, are all that the switcher requires at runtime.

**Windows x64:** Visual Studio 2022 Build Tools with Desktop development with C++ and Windows SDK; use the MSVC Rust toolchain.
```powershell
cargo run --locked
cargo build --release --locked
```

**macOS M4:** install Xcode Command Line Tools with `xcode-select --install`.
```bash
rustup target add aarch64-apple-darwin
cargo run --locked
cargo build --release --locked --target aarch64-apple-darwin
# Optional: package from an exact release tag (Python 3.11+).
VERSION="$(python3 packaging/set-release-version.py)"
cargo build --release --locked --target aarch64-apple-darwin
bash packaging/package-macos.sh "$VERSION" target/aarch64-apple-darwin/release/creatora-codex-switch dist
```

**Ubuntu 22.04+:**
```bash
sudo apt install build-essential pkg-config libgl1-mesa-dev libegl1-mesa-dev libxkbcommon-dev libwayland-dev libx11-dev libxcursor-dev libxi-dev libxrandr-dev zstd
cargo run --locked
cargo build --release --locked
# Optional: package from an exact release tag (Python 3.11+).
VERSION="$(python3 packaging/set-release-version.py)"
cargo build --release --locked
bash packaging/package-linux.sh "$VERSION" target/release/creatora-codex-switch dist
sudo apt install "./dist/Creatora-Codex-Switch-$VERSION-ubuntu-x64.deb"
```

**CachyOS / Arch x64:**
```bash
sudo pacman -S --needed base-devel pkgconf libglvnd libxkbcommon wayland libx11 libxcursor libxi libxrandr
cargo run --locked
cargo build --release --locked
```
For the installable CachyOS package, use the GitHub release produced by the Ubuntu runner and install with `sudo pacman -U ./Creatora-Codex-Switch-26.12.1-cachyos-x64.pkg.tar.zst`. The app uses Linux system graphics libraries and does not include them.

## Using the application

1. Close any separate Codex CLI, IDE extensions and app servers before switching. Codex Desktop can remain open. Set `cli_auth_credentials_store = "file"` in your Codex config.toml if necessary. The app respects an absolute CODEX_HOME environment variable; otherwise uses ~/.codex (Windows: %USERPROFILE%\.codex).
2. Open the switcher and create a passphrase-protected vault. Remember the passphrase; it cannot be reset. Press Enter to submit the passphrase (confirmation is required when creating a vault). Click Save current login to save the existing ChatGPT account.
3. Enter a second account name, click Browser login or Device login, and complete official Codex authentication. Device authentication may need to be enabled in account/workspace security settings. If GUI PATH cannot locate Codex, provide the full CLI executable path.
4. Click Switch on a saved account. A verified running Codex Desktop and its authenticated backends are asked to close normally; the latest outgoing tokens are saved, then the new login is applied and the desktop app reopened. The most recently active local chat is requested via a Codex thread link when available. Paste an exact copied thread link in the optional chat field if needed. If switching fails due to an expired or revoked login, sign in again using the same account. The tool does not independently refresh OAuth tokens.
5. Each saved account shows the remaining five-hour and weekly Codex quota when the usage service reports those windows; hover a bar for its reset countdown. Usage is checked automatically on unlock, after account changes, every five minutes while unlocked, and when clicking Refresh. The active account uses its current file-backed access token; inactive accounts use their saved access tokens. Expired tokens may require signing in again. This read-only request goes directly to OpenAI's current Codex usage endpoint (an internal endpoint also used by Codex itself), does not rotate refresh tokens, and never modifies auth.json. Missing windows display a dash instead of a fabricated percentage.
6. The update button is active only in a configured release build.

The official CLI writes file-backed credentials to a temporary isolated CODEX_HOME during sign-in. Adding another account leaves the current account alone. If you reauthenticate the same active identity, its saved and live credentials are renewed. Before switching, the latest outgoing auth.json is copied into the encrypted vault, so rotated refresh tokens are not lost. Unknown live accounts are not overwritten. The helper does not modify Codex configuration, sessions, projects or logs.

## Security / limitations

- Vault uses Argon2id password derivation, a random salt, AES-256-GCM authentication/encryption, and a fresh random nonce per write. Vault is stored at CODEX_HOME/creatora-switch/vault.bin. A file lock excludes other instances. Saved credentials are never sent to any service by the helper. Only authorized personal accounts should be added.
- The active Codex auth.json and temporary official CLI login are necessarily file-backed, not encrypted by the helper. Keep the Codex home private; on Windows verify user-only NTFS permissions. Unix staging directories and temporary files use restrictive permissions. Failed/crashed logins may leave a temporary directory, removed at next vault unlock. Credentials exist in process memory while unlocked. Do not back up or share unencrypted auth.json.
- File-based ChatGPT login only, no API key or OS keychain switching. Explicit non-file auth storage config is refused. Config profiles/managed auth or externally supplied tokens may require manual setup. Running-process detection is conservative and best-effort; do not launch Codex during a switch. The switcher closes only a verified current-user desktop app, leaving unrelated CLI/IDE sessions and the Windows sandbox service untouched. It waits for detected backends to exit before writing credentials. On Windows, automatic termination of stalled desktop processes is enabled by default (uncheck it for graceful-only shutdown). Save active work first. The Store package is identified by its official package family and publisher, and its verified components are repeatedly stopped until the process list stays quiet. Store launches use native Windows application activation, with a registered AppsFolder fallback. Only individually verified desktop-owned processes are terminated; unfamiliar processes block the switch and their names/PIDs are reported. This shutdown/relaunch approach was informed by [Svichka](https://github.com/korsun009/app-svichka); Creatora retains its own Rust UI and encrypted account vault. Desktop chat restoration is a best-effort deep-link request; a specific thread can be selected using its copied link. Remote, archived or account-bound chats may not open. Codex clients might not share the configured home or may cache login state, so restart unsupported clients yourself.
- The old 0.1.0 plaintext profiles are not automatically migrated or deleted. To migrate, sign in through the new helper or manually make each old login active through the old application, close it and Codex, then save current login in the new application. Remove old plaintext copies only after verifying the vault.
- A wrong vault passphrase or corrupt vault is not overwritten. Keep an encrypted backup of vault.bin when the switcher is closed. No auto quota switching, warmups, telemetry, account sharing, or cross-device syncing.

## Signed GitHub release and updates

This project includes a GitHub Actions matrix building Windows x64 NSIS setup.exe, macOS ARM64 DMG, Ubuntu amd64 DEB and CachyOS x86_64 pacman package. It publishes only once all matrix jobs succeed. The workflow derives the version from the Git tag, stamps only the application package entries in Cargo.toml and Cargo.lock, and validates the signing key pair on a hosted Linux runner before reserving build runners. Every platform stamps its own checked-out Cargo manifests from the same validated Git tag and builds with --locked; dependency versions stay unchanged. Builds upload installers directly to a draft GitHub Release instead of GitHub Actions artifact storage. The final job downloads the four named installers from that draft, signs the update manifest over their actual bytes, uploads the manifest and signature, then publishes the release. Failed builds leave a draft that can be reused by a retry; published releases are never overwritten. Do not manually publish a draft before CI finishes. The reusable `select-macos-runner.yml` workflow uses your shared Creatora macOS ARM64 runner when an eligible idle runner is visible, otherwise falls back to GitHub-hosted `macos-latest`. Configure optional Actions secret `MACOS_RUNNER_TOKEN` with organization self-hosted runners read access (and repository runner read access if needed); grant this repository access to your runner group. The Mac runner needs current GitHub Actions runner software supporting Node.js 24 (v2.327.1 or later), Rust tooling, Xcode command-line tools, Python 3.11+ and the GitHub CLI (install with `brew install python gh`). Self-hosted macOS uses the existing Homebrew Python rather than the hosted tool cache. In the runner environment, put the directory `/opt/homebrew/bin` on PATH, not the executable `/opt/homebrew/bin/python3`. The workflow uses the built-in GitHub token with repository contents write permission only in draft creation, upload and publication jobs. No Actions artifact quota is used; GitHub Releases have their own asset limits. Local unsigned builds work without update configuration; there is no hardcoded existing Creatora catalog endpoint.

Create a new repository, commit this tree (including Cargo.lock), and configure:
```bash
openssl genpkey -algorithm ED25519 -out creatora-update-private.pem
openssl pkey -in creatora-update-private.pem -pubout -outform DER | tail -c 32 | od -An -v -tx1 | tr -d ' \n'
```
Store the private PEM contents in GitHub Actions secret `CREATORA_UPDATE_PRIVATE_KEY`. Store the raw hex public key in repository variable `CREATORA_UPDATE_PUBLIC_KEY`. Preserve the same signing key securely for future versions; never commit the private PEM. The workflow pins the public key in each built executable and signs latest.json with the private key in the final release job. The binary verifies the exact manifest bytes before trusting URLs or versions, then checks installer size and SHA-256 before making it available.

Create and push a numeric release tag, for example:

```bash
git tag v26.12.1
git push origin v26.12.1
```

The version `26.12.1` is used in the app, installers, OS package metadata and signed update manifest. No manual version changes or lockfile regeneration are necessary. The committed `0.0.0` version is only a development baseline. To stamp a local checkout before a release build, run `python3 packaging/set-release-version.py` (Python 3.11+, exact Git tag required); the script modifies only the local Cargo version fields. CI never commits the stamped files back to Git. The workflow uses https://github.com/<owner>/<repo>/releases/latest/download/latest.json. The update endpoint must be publicly reachable over HTTPS (private GitHub release authentication is not implemented). For another hosting/catalog endpoint, use build-time CREATORA_UPDATE_URL and CREATORA_UPDATE_PUBLIC_KEY and host the signed manifest plus latest.json.sig. Python and OpenSSL are used solely for release tooling, not at runtime.

The user confirms installer download and opening. Windows opens the installer and exits the switcher; macOS opens the DMG for replacement; Linux opens the download folder for apt/pacman installation. No silent elevated update is attempted. Installer signature verification is separate from Windows Authenticode / Apple Developer ID notarization. Windows setup is not Authenticode-signed; macOS uses ad-hoc signing and is not notarized. Production distribution may require configuring these certificates independently.

## Tests

```bash
cargo test --locked --no-default-features
cargo test --locked
cargo check --locked
```
Tests use fake credentials only. The core suite checks encrypted storage, wrong passphrase rejection, stable identity grouping, workspace separation, safe same-account switching, refresh preservation and unknown-account refusal. The suite also checks a fake CLI isolated login on Unix and signed manifest tamper rejection with desktop enabled. No live OpenAI credentials are used.
