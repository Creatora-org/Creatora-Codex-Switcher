use crate::Result;
use aes_gcm::{
    aead::{rand_core::RngCore, Aead, OsRng},
    Aes256Gcm, KeyInit, Nonce,
};
use argon2::Argon2;
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use fs2::FileExt;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{
    fs,
    io::{Read, Write},
    path::{Path, PathBuf},
};
use zeroize::Zeroizing;

const MAGIC: &[u8] = b"CCSVAULT1";
const MAX_AUTH: u64 = 2 * 1024 * 1024;
const MAX_VAULT: u64 = 64 * 1024 * 1024;
#[derive(Clone, Serialize, Deserialize)]
pub struct Profile {
    pub id: String,
    pub name: String,
    pub email: String,
    auth: Vec<u8>,
}
#[derive(Default, Serialize, Deserialize)]
struct Data {
    profiles: Vec<Profile>,
}
impl Drop for Profile {
    fn drop(&mut self) {
        use zeroize::Zeroize;
        self.auth.zeroize();
    }
}
pub struct Identity {
    pub id: String,
    pub email: String,
}
pub struct Vault {
    pub home: PathBuf,
    path: PathBuf,
    pub root: PathBuf,
    data: Data,
    key: Zeroizing<[u8; 32]>,
    salt: [u8; 16],
    _lock: fs::File,
}
pub fn codex_home() -> Result<PathBuf> {
    if let Some(value) = std::env::var_os("CODEX_HOME").filter(|v| !v.is_empty()) {
        return if Path::new(&value).is_absolute() {
            Ok(value.into())
        } else {
            Err("CODEX_HOME must be absolute.".into())
        };
    }
    let home = std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" })
        .ok_or("Cannot find home directory")?;
    Ok(PathBuf::from(home).join(".codex"))
}
fn err(error: impl std::fmt::Display) -> String {
    error.to_string()
}
pub fn private_dir(path: &Path) -> Result<()> {
    fs::create_dir_all(path).map_err(err)?;
    if fs::symlink_metadata(path)
        .map_err(err)?
        .file_type()
        .is_symlink()
    {
        return Err("Symlink directory refused.".into());
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0o700)).map_err(err)?;
    }
    Ok(())
}
pub fn read_limited(path: &Path, max: u64) -> Result<Vec<u8>> {
    let meta = fs::symlink_metadata(path).map_err(err)?;
    if !meta.is_file() || meta.file_type().is_symlink() || meta.len() > max {
        return Err("Unexpected file type or size.".into());
    }
    let mut buffer = Vec::new();
    fs::File::open(path)
        .map_err(err)?
        .take(max + 1)
        .read_to_end(&mut buffer)
        .map_err(err)?;
    if buffer.len() as u64 > max {
        return Err("File too large.".into());
    }
    Ok(buffer)
}
fn optional_read(path: &Path, max: u64) -> Result<Option<Vec<u8>>> {
    match fs::symlink_metadata(path) {
        Ok(_) => read_limited(path, max).map(Some),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(err(error)),
    }
}
pub fn atomic_write(path: &Path, bytes: &[u8]) -> Result<()> {
    let parent = path.parent().ok_or("Missing parent")?;
    fs::create_dir_all(parent).map_err(err)?;
    if fs::symlink_metadata(path).is_ok_and(|m| !m.is_file() || m.file_type().is_symlink()) {
        return Err("Unsafe destination refused.".into());
    }
    let mut temp = tempfile::NamedTempFile::new_in(parent).map_err(err)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        temp.as_file()
            .set_permissions(fs::Permissions::from_mode(0o600))
            .map_err(err)?;
    }
    temp.write_all(bytes).map_err(err)?;
    temp.as_file().sync_all().map_err(err)?;
    temp.persist(path).map_err(|e| err(e.error))?;
    #[cfg(unix)]
    {
        let _ = fs::File::open(parent).and_then(|f| f.sync_all());
    }
    Ok(())
}
pub fn identity(raw: &[u8]) -> Result<Identity> {
    let auth: Value =
        serde_json::from_slice(raw).map_err(|_| "Invalid Codex authentication JSON")?;
    if let Some(mode) = auth.get("auth_mode").and_then(Value::as_str) {
        if mode != "chatgpt" {
            return Err("Only ChatGPT Codex logins are supported.".into());
        }
    }
    let tokens = auth
        .get("tokens")
        .and_then(Value::as_object)
        .ok_or("No ChatGPT tokens in auth.json")?;
    for field in ["access_token", "refresh_token"] {
        if tokens
            .get(field)
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .is_none()
        {
            return Err("Incomplete Codex tokens. Sign in again.".into());
        }
    }
    let jwt = tokens
        .get("id_token")
        .and_then(Value::as_str)
        .ok_or("Missing identity token")?;
    let payload = jwt.split('.').nth(1).ok_or("Invalid identity token")?;
    let claims: Value = serde_json::from_slice(
        &URL_SAFE_NO_PAD
            .decode(payload)
            .map_err(|_| "Invalid identity token")?,
    )
    .map_err(|_| "Invalid identity claims")?;
    let namespace = claims.get("https://api.openai.com/auth");
    let subject = namespace
        .and_then(|v| v.get("chatgpt_user_id"))
        .and_then(Value::as_str)
        .or_else(|| claims.get("sub").and_then(Value::as_str))
        .filter(|s| !s.is_empty())
        .ok_or("Missing stable user identity")?;
    let workspace = tokens
        .get("account_id")
        .and_then(Value::as_str)
        .or_else(|| {
            namespace
                .and_then(|v| v.get("chatgpt_account_id"))
                .and_then(Value::as_str)
        })
        .filter(|s| !s.is_empty())
        .ok_or("Missing stable workspace identity")?;
    // Claims are used only for local grouping, not to authenticate a user or verify a token.
    let id = hex::encode(Sha256::digest(
        serde_json::to_vec(&(subject, workspace)).map_err(err)?,
    ));
    Ok(Identity {
        id,
        email: claims
            .get("email")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned(),
    })
}
pub fn require_file_store(home: &Path) -> Result<()> {
    if let Some(raw) = optional_read(&home.join("config.toml"), MAX_AUTH)? {
        let config: toml::Value = toml::from_str(std::str::from_utf8(&raw).map_err(err)?)
            .map_err(|_| "Cannot parse Codex config.toml")?;
        if let Some(mode) = config.get("cli_auth_credentials_store") {
            if mode.as_str() != Some("file") {
                return Err("Set cli_auth_credentials_store = \"file\" in Codex config.toml before switching. OS keyring/auto storage is not supported.".into());
            }
        }
    }
    Ok(())
}
pub fn ensure_stopped() -> Result<()> {
    let system = sysinfo::System::new_all();
    let running = system
        .processes()
        .values()
        .any(crate::desktop::is_codex_process);
    if running {
        Err("Close Codex Desktop, terminal sessions, IDE extensions and Codex servers before changing the login.".into())
    } else {
        Ok(())
    }
}
fn validate_name(name: &str) -> Result<String> {
    let name = name.trim();
    if name.is_empty() || name.chars().count() > 80 {
        return Err("Enter a name of 1–80 characters.".into());
    }
    Ok(name.into())
}
impl Vault {
    pub fn exists(home: &Path) -> bool {
        home.join("creatora-switch/vault.bin").exists()
    }
    pub fn unlock(home: PathBuf, passphrase: &str) -> Result<Self> {
        let root = home.join("creatora-switch");
        private_dir(&root)?;
        let lock = fs::OpenOptions::new()
            .create(true)
            .read(true)
            .write(true)
            .truncate(false)
            .open(root.join("vault.lock"))
            .map_err(err)?;
        lock.try_lock_exclusive()
            .map_err(|_| "Another switcher instance is using this vault.".to_owned())?;
        // A crash can leave an isolated login directory. Only remove our own staging directories after taking the lock.
        for entry in fs::read_dir(&root).map_err(err)?.flatten() {
            if entry.file_name().to_string_lossy().starts_with("login-")
                && entry
                    .file_type()
                    .is_ok_and(|kind| kind.is_dir() && !kind.is_symlink())
            {
                let _ = fs::remove_dir_all(entry.path());
            }
        }
        let path = root.join("vault.bin");
        let existing = optional_read(&path, MAX_VAULT)?;
        let mut salt = [0; 16];
        if let Some(ref bytes) = existing {
            if bytes.len() < MAGIC.len() + 16 + 12 + 16 || !bytes.starts_with(MAGIC) {
                return Err("Invalid encrypted vault. Existing file preserved.".into());
            }
            salt.copy_from_slice(&bytes[MAGIC.len()..MAGIC.len() + 16]);
        } else {
            if passphrase.chars().count() < 12 {
                return Err("Use a passphrase of at least 12 characters.".into());
            }
            OsRng.fill_bytes(&mut salt);
        }
        let mut key = Zeroizing::new([0; 32]);
        Argon2::default()
            .hash_password_into(passphrase.as_bytes(), &salt, &mut *key)
            .map_err(|_| "Key derivation failed")?;
        let cipher = Aes256Gcm::new_from_slice(&*key).map_err(|_| "Key initialization failed")?;
        let data = match existing {
            Some(bytes) => {
                let start = MAGIC.len() + 16;
                let clear = Zeroizing::new(
                    cipher
                        .decrypt(
                            Nonce::from_slice(&bytes[start..start + 12]),
                            &bytes[start + 12..],
                        )
                        .map_err(|_| {
                            "Wrong passphrase or damaged vault. Existing file preserved."
                        })?,
                );
                serde_json::from_slice(&clear).map_err(|_| "Invalid vault data")?
            }
            None => Data::default(),
        };
        let vault = Self {
            home,
            path,
            root,
            data,
            key,
            salt,
            _lock: lock,
        };
        if !vault.path.exists() {
            vault.save()?;
        }
        Ok(vault)
    }
    fn save(&self) -> Result<()> {
        let clear = Zeroizing::new(serde_json::to_vec(&self.data).map_err(err)?);
        let cipher = Aes256Gcm::new_from_slice(&*self.key).map_err(|_| "Invalid key")?;
        let mut nonce = [0; 12];
        OsRng.fill_bytes(&mut nonce);
        let encryption = cipher
            .encrypt(Nonce::from_slice(&nonce), clear.as_slice())
            .map_err(|_| "Encryption failed")?;
        let mut bytes = MAGIC.to_vec();
        bytes.extend(self.salt);
        bytes.extend(nonce);
        bytes.extend(encryption);
        if bytes.len() as u64 > MAX_VAULT {
            return Err("Vault limit exceeded.".into());
        }
        atomic_write(&self.path, &bytes)
    }
    pub fn profiles(&self) -> &[Profile] {
        &self.data.profiles
    }
    pub fn live(&self) -> Result<Option<Identity>> {
        optional_read(&self.home.join("auth.json"), MAX_AUTH)?
            .map(|r| identity(&r))
            .transpose()
    }
    #[cfg(feature = "desktop")]
    pub fn usage_credentials(&self) -> Vec<(String, Result<crate::usage::Credentials>)> {
        // Prefer live credentials only if they belong to the exact saved identity.
        // Reading never modifies auth.json or rotates refresh tokens.
        let live = optional_read(&self.home.join("auth.json"), MAX_AUTH)
            .ok().flatten().map(Zeroizing::new);
        let live_id = live.as_ref().and_then(|raw| identity(raw).ok());
        self.data.profiles.iter().map(|profile| {
            let raw = if live_id.as_ref().is_some_and(|id| id.id == profile.id) {
                live.as_ref().map(|raw| raw.as_slice()).unwrap_or(profile.auth.as_slice())
            } else {
                profile.auth.as_slice()
            };
            (profile.id.clone(), crate::usage::Credentials::from_auth(raw))
        }).collect()
    }
    pub fn save_current(&mut self, name: &str) -> Result<()> {
        require_file_store(&self.home)?;
        // Saving snapshots the existing login into the encrypted vault without
        // changing auth.json. Codex only needs to stop before modifying its login.
        let raw = read_limited(&self.home.join("auth.json"), MAX_AUTH)?;
        self.upsert(name, raw)
    }
    pub fn add_login(&mut self, name: &str, raw: Vec<u8>) -> Result<()> {
        self.upsert(name, raw)
    }
    pub fn accept_login(&mut self, name: &str, raw: Vec<u8>) -> Result<()> {
        require_file_store(&self.home)?;
        let new_id = identity(&raw)?.id;
        let path = self.home.join("auth.json");
        let current = optional_read(&path, MAX_AUTH)?;
        let same = current
            .as_ref()
            .and_then(|bytes| identity(bytes).ok())
            .is_some_and(|id| id.id == new_id);
        if same {
            ensure_stopped()?;
        }
        self.upsert(name, raw.clone())?;
        if same {
            ensure_stopped()?;
            if optional_read(&path, MAX_AUTH)? != current {
                return Err(
                    "Renewed login saved, but active login changed. Close Codex before retrying."
                        .into(),
                );
            }
            atomic_write(&path, &raw)?;
        }
        Ok(())
    }
    fn upsert(&mut self, name: &str, raw: Vec<u8>) -> Result<()> {
        let name = validate_name(name)?;
        let known = identity(&raw)?;
        let before = self.data.profiles.clone();
        if let Some(profile) = self.data.profiles.iter_mut().find(|p| p.id == known.id) {
            profile.name = name;
            profile.email = known.email;
            profile.auth = raw;
        } else {
            self.data.profiles.push(Profile {
                id: known.id,
                email: known.email,
                name,
                auth: raw,
            });
        }
        if let Err(error) = self.save() {
            self.data.profiles = before;
            return Err(error);
        }
        Ok(())
    }
    pub fn rename(&mut self, id: &str, name: &str) -> Result<()> {
        let name = validate_name(name)?;
        let before = self.data.profiles.clone();
        self.data
            .profiles
            .iter_mut()
            .find(|p| p.id == id)
            .ok_or("Unknown account")?
            .name = name;
        if let Err(error) = self.save() {
            self.data.profiles = before;
            return Err(error);
        }
        Ok(())
    }
    pub fn remove(&mut self, id: &str) -> Result<()> {
        let before = self.data.profiles.clone();
        self.data.profiles.retain(|p| p.id != id);
        if let Err(error) = self.save() {
            self.data.profiles = before;
            return Err(error);
        }
        Ok(())
    }
    /// Validate the target and current identity before closing any desktop app.
    pub fn preflight_switch(&self, id: &str) -> Result<()> {
        let target = self
            .data
            .profiles
            .iter()
            .find(|p| p.id == id)
            .ok_or("Unknown account")?;
        if identity(&target.auth)?.id != id {
            return Err("Saved identity mismatch".into());
        }
        if let Some(raw) = optional_read(&self.home.join("auth.json"), MAX_AUTH)? {
            let current = identity(&raw)?;
            if current.id != id && !self.data.profiles.iter().any(|p| p.id == current.id) {
                return Err("Current login is unsaved. Save it before switching.".into());
            }
        }
        Ok(())
    }
    pub fn switch(&mut self, id: &str) -> Result<()> {
        require_file_store(&self.home)?;
        ensure_stopped()?;
        self.switch_checked(id, ensure_stopped)
    }
    fn switch_checked(&mut self, id: &str, guard: impl Fn() -> Result<()>) -> Result<()> {
        let path = self.home.join("auth.json");
        let target = self
            .data
            .profiles
            .iter()
            .find(|p| p.id == id)
            .ok_or("Unknown account")?
            .auth
            .clone();
        if identity(&target)?.id != id {
            return Err("Saved identity mismatch".into());
        }
        let live = optional_read(&path, MAX_AUTH)?;
        if let Some(raw) = &live {
            let current = identity(raw)?;
            if current.id == id {
                return Ok(());
            }
            let before = self.data.profiles.clone();
            let outgoing = self
                .data
                .profiles
                .iter_mut()
                .find(|p| p.id == current.id)
                .ok_or("Current login is unsaved. Save it before switching.")?;
            outgoing.auth = raw.clone();
            if let Err(error) = self.save() {
                self.data.profiles = before;
                return Err(error);
            }
        }
        guard()?;
        if optional_read(&path, MAX_AUTH)? != live {
            return Err("Codex login changed during switch. Retry after closing Codex.".into());
        }
        atomic_write(&path, &target)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn auth(subject: &str, workspace: &str, refresh: &str) -> Vec<u8> {
        let claims = serde_json::json!({"sub":subject,"email":"test@example.invalid"});
        let token = format!("fake.{}.fake", URL_SAFE_NO_PAD.encode(claims.to_string()));
        serde_json::to_vec(&serde_json::json!({"auth_mode":"chatgpt","tokens":{"id_token":token,"account_id":workspace,"access_token":"fake","refresh_token":refresh}})).unwrap()
    }
    #[test]
    fn vault_encrypted_and_wrong_password_rejected() {
        let dir = tempfile::tempdir().unwrap();
        let mut vault = Vault::unlock(dir.path().into(), "long-passphrase-123").unwrap();
        vault
            .add_login("Personal", auth("a", "w", "secret-test-token"))
            .unwrap();
        assert!(
            !String::from_utf8_lossy(&fs::read(&vault.path).unwrap()).contains("secret-test-token")
        );
        drop(vault);
        assert!(Vault::unlock(dir.path().into(), "incorrect-password").is_err());
        assert_eq!(
            Vault::unlock(dir.path().into(), "long-passphrase-123")
                .unwrap()
                .profiles()
                .len(),
            1
        );
    }
    #[test]
    fn save_current_preserves_live_auth() {
        let dir = tempfile::tempdir().unwrap();
        let mut vault = Vault::unlock(dir.path().into(), "long-passphrase-123").unwrap();
        let raw = auth("user", "workspace", "latest");
        let path = dir.path().join("auth.json");
        atomic_write(&path, &raw).unwrap();
        vault.save_current("Current").unwrap();
        assert_eq!(vault.profiles().len(), 1);
        assert_eq!(vault.profiles()[0].auth, raw);
        assert_eq!(fs::read(path).unwrap(), raw);
    }
    #[test]
    fn switching_preserves_rotated_auth_and_refuses_unknown() {
        let dir = tempfile::tempdir().unwrap();
        let mut vault = Vault::unlock(dir.path().into(), "long-passphrase-123").unwrap();
        let first = auth("a", "w", "old");
        let second = auth("b", "w", "second");
        let rotated = auth("a", "w", "fresh");
        let id_a = identity(&first).unwrap().id;
        let id_b = identity(&second).unwrap().id;
        assert_ne!(id_a, id_b);
        assert_eq!(id_a, identity(&rotated).unwrap().id);
        vault.add_login("A", first).unwrap();
        vault.add_login("B", second.clone()).unwrap();
        let path = dir.path().join("auth.json");
        atomic_write(&path, &rotated).unwrap();
        vault.switch_checked(&id_b, || Ok(())).unwrap();
        assert_eq!(fs::read(&path).unwrap(), second);
        vault.switch_checked(&id_a, || Ok(())).unwrap();
        assert_eq!(fs::read(&path).unwrap(), rotated);
        let unknown = auth("c", "w", "unknown");
        atomic_write(&path, &unknown).unwrap();
        assert!(vault.switch_checked(&id_b, || Ok(())).is_err());
        assert_eq!(fs::read(&path).unwrap(), unknown);
    }
    #[test]
    fn workspace_differs_and_same_account_is_noop() {
        let a = auth("a", "one", "1");
        let b = auth("a", "two", "2");
        assert_ne!(identity(&a).unwrap().id, identity(&b).unwrap().id);
        let dir = tempfile::tempdir().unwrap();
        let mut vault = Vault::unlock(dir.path().into(), "long-passphrase-123").unwrap();
        vault.add_login("A", a.clone()).unwrap();
        let fresh = auth("a", "one", "3");
        atomic_write(&dir.path().join("auth.json"), &fresh).unwrap();
        vault
            .switch_checked(&identity(&a).unwrap().id, || Ok(()))
            .unwrap();
        assert_eq!(fs::read(dir.path().join("auth.json")).unwrap(), fresh);
    }
}
