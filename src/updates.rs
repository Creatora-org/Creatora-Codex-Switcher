use crate::Result;
use ed25519_dalek::{Signature, VerifyingKey};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::{
    io::{Read, Write},
    path::{Path, PathBuf},
    time::Duration,
};

const ENDPOINT: Option<&str> = option_env!("CREATORA_UPDATE_URL");
const PUBLIC_KEY: Option<&str> = option_env!("CREATORA_UPDATE_PUBLIC_KEY");
#[derive(Clone, Deserialize)]
pub struct Asset {
    pub platform: String,
    pub filename: String,
    pub url: String,
    pub sha256: String,
    pub size: u64,
}
#[derive(Deserialize)]
struct Manifest {
    version: String,
    assets: Vec<Asset>,
}
#[derive(Clone)]
pub struct Update {
    pub version: String,
    pub asset: Asset,
}
pub fn configured() -> bool {
    ENDPOINT.is_some_and(|s| !s.is_empty()) && PUBLIC_KEY.is_some_and(|s| s.len() == 64)
}
fn agent() -> ureq::Agent {
    ureq::AgentBuilder::new()
        .timeout(Duration::from_secs(30))
        .redirects(5)
        .build()
}
fn fetch(url: &str, max: u64) -> Result<Vec<u8>> {
    if !url.starts_with("https://") {
        return Err("Update URLs must use HTTPS.".into());
    }
    let response = agent()
        .get(url)
        .call()
        .map_err(|e| format!("Update request failed: {e}"))?;
    let mut buffer = Vec::new();
    response
        .into_reader()
        .take(max + 1)
        .read_to_end(&mut buffer)
        .map_err(|e| e.to_string())?;
    if buffer.len() as u64 > max {
        return Err("Update response too large.".into());
    }
    Ok(buffer)
}
fn verify_manifest(raw: &[u8], signature: &[u8], public_key: &str) -> Result<Manifest> {
    let bytes: [u8; 32] = hex::decode(public_key)
        .map_err(|_| "Invalid updater public key")?
        .try_into()
        .map_err(|_| "Invalid updater public key size")?;
    let key = VerifyingKey::from_bytes(&bytes).map_err(|_| "Invalid updater public key")?;
    let sig = Signature::from_slice(signature).map_err(|_| "Invalid update signature format")?;
    key.verify_strict(raw, &sig)
        .map_err(|_| "Update signature verification failed")?;
    serde_json::from_slice(raw).map_err(|_| "Invalid signed manifest".into())
}
fn platform() -> &'static str {
    if cfg!(target_os = "windows") {
        "windows-x64"
    } else if cfg!(target_os = "macos") {
        "macos-arm64"
    } else {
        let os = std::fs::read_to_string("/etc/os-release")
            .unwrap_or_default()
            .to_ascii_lowercase();
        if os.lines().any(|line| {
            line.starts_with("id=") && (line.contains("cachyos") || line.contains("arch"))
        }) {
            "linux-arch-x64"
        } else {
            "linux-deb-x64"
        }
    }
}
pub fn check() -> Result<Option<Update>> {
    if !configured() {
        return Err("Updates are not configured in this build.".into());
    }
    let endpoint = ENDPOINT.unwrap();
    let raw = fetch(endpoint, 1024 * 1024)?;
    let signature = fetch(&format!("{endpoint}.sig"), 64)?;
    let manifest = verify_manifest(&raw, &signature, PUBLIC_KEY.unwrap())?;
    let current = semver::Version::parse(env!("CARGO_PKG_VERSION")).map_err(|e| e.to_string())?;
    let latest = semver::Version::parse(&manifest.version).map_err(|e| e.to_string())?;
    if latest <= current {
        return Ok(None);
    }
    let asset = manifest
        .assets
        .into_iter()
        .find(|asset| asset.platform == platform())
        .ok_or("No installer for this platform.")?;
    Ok(Some(Update {
        version: manifest.version,
        asset,
    }))
}
pub fn download(update: &Update, dir: &Path) -> Result<PathBuf> {
    let asset = &update.asset;
    if !asset.filename.starts_with("Creatora-Codex-Switch-")
        || !asset
            .filename
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "-._".contains(c))
        || asset.size == 0
        || asset.size > 200 * 1024 * 1024
        || !asset.url.starts_with("https://")
    {
        return Err("Invalid signed asset metadata.".into());
    }
    let expected = hex::decode(&asset.sha256).map_err(|_| "Invalid asset digest")?;
    if expected.len() != 32 {
        return Err("Invalid asset digest".into());
    }
    crate::vault::private_dir(dir)?;
    let response = agent().get(&asset.url).call().map_err(|e| e.to_string())?;
    let mut source = response.into_reader().take(asset.size + 1);
    let mut temp = tempfile::NamedTempFile::new_in(dir).map_err(|e| e.to_string())?;
    let mut hash = Sha256::new();
    let mut total = 0;
    let mut buffer = [0; 65536];
    loop {
        let count = source.read(&mut buffer).map_err(|e| e.to_string())?;
        if count == 0 {
            break;
        }
        total += count as u64;
        if total > asset.size {
            return Err("Installer size mismatch.".into());
        }
        hash.update(&buffer[..count]);
        temp.write_all(&buffer[..count])
            .map_err(|e| e.to_string())?;
    }
    if total != asset.size || hash.finalize().as_slice() != expected.as_slice() {
        return Err("Installer hash or size mismatch. Download discarded.".into());
    }
    temp.as_file().sync_all().map_err(|e| e.to_string())?;
    let destination = dir.join(&asset.filename);
    temp.persist(&destination)
        .map_err(|e| e.error.to_string())?;
    Ok(destination)
}
#[cfg(test)]
mod tests {
    use super::*;
    use ed25519_dalek::{Signer, SigningKey};
    #[test]
    fn signed_manifest_rejects_tampering() {
        let signing = SigningKey::from_bytes(&[7; 32]);
        let raw = br#"{"version":"0.3.0","assets":[]}"#;
        let sig = signing.sign(raw);
        let key = hex::encode(signing.verifying_key().to_bytes());
        assert!(verify_manifest(raw, &sig.to_bytes(), &key).is_ok());
        assert!(
            verify_manifest(br#"{"version":"0.4.0","assets":[]}"#, &sig.to_bytes(), &key).is_err()
        );
    }
}
