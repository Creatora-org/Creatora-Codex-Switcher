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
        .set("User-Agent", concat!("Creatora-Codex-Switch/", env!("CARGO_PKG_VERSION")))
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
const MANIFEST_LIMIT: u64 = 1024 * 1024;

#[derive(Deserialize)]
struct GitHubRelease {
    tag_name: String,
    draft: bool,
    prerelease: bool,
    assets: Vec<GitHubReleaseAsset>,
}

#[derive(Deserialize)]
struct GitHubReleaseAsset {
    name: String,
    browser_download_url: String,
    state: String,
}

struct VersionedManifest {
    version: String,
    manifest_url: String,
    signature_url: String,
}

// Only interpret the standard GitHub latest-release endpoint this way.
// Custom catalog URLs continue to use their existing manifest + .sig pair.
fn github_repository(endpoint: &str) -> Option<&str> {
    let repository = endpoint
        .strip_prefix("https://github.com/")?
        .strip_suffix("/releases/latest/download/latest.json")?;
    let (owner, name) = repository.split_once('/')?;
    let valid = |part: &str| {
        !part.is_empty()
            && part != "."
            && part != ".."
            && part.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
    };
    (valid(owner) && valid(name)).then_some(repository)
}

fn github_release_urls(repository: &str, raw: &[u8]) -> Result<VersionedManifest> {
    let release: GitHubRelease =
        serde_json::from_slice(raw).map_err(|_| "Invalid GitHub release metadata.")?;
    if release.draft || release.prerelease {
        return Err("GitHub did not return a published stable release.".into());
    }
    let version = release.tag_name.strip_prefix('v').ok_or("Unexpected release tag.")?;
    let semver = semver::Version::parse(version).map_err(|_| "Invalid GitHub release version.")?;
    if !semver.pre.is_empty() || !semver.build.is_empty() || version != semver.to_string() {
        return Err("Unexpected GitHub stable release version.".into());
    }
    let base = format!(
        "https://github.com/{repository}/releases/download/{}",
        release.tag_name
    );
    let find_asset = |name: &str| -> Result<String> {
        let expected = format!("{base}/{name}");
        let mut matches = release.assets.iter().filter(|asset| {
            asset.name == name
                && asset.state == "uploaded"
                && asset.browser_download_url.eq_ignore_ascii_case(&expected)
        });
        let asset = matches.next().ok_or_else(|| format!("GitHub release is missing {name}."))?;
        if matches.next().is_some() {
            return Err(format!("GitHub release has duplicate {name} assets."));
        }
        Ok(asset.browser_download_url.clone())
    };
    Ok(VersionedManifest {
        version: version.to_owned(),
        manifest_url: find_asset("latest.json")?,
        signature_url: find_asset("latest.json.sig")?,
    })
}

fn read_manifest(
    endpoint: &str,
    public_key: &str,
    get: impl Fn(&str, u64) -> Result<Vec<u8>>,
) -> Result<Manifest> {
    let mut discovery_error = None;
    if let Some(repository) = github_repository(endpoint) {
        // Resolve once to a concrete release so both files come from the same
        // tag even if GitHub's "latest" alias changes during the check.
        let api = format!("https://api.github.com/repos/{repository}/releases/latest");
        let resolved = get(&api, MANIFEST_LIMIT)
            .and_then(|raw| github_release_urls(repository, &raw))
            .and_then(|release| {
                let raw = get(&release.manifest_url, MANIFEST_LIMIT)?;
                let signature = get(&release.signature_url, 64)?;
                Ok((release, raw, signature))
            });
        match resolved {
            Ok((release, raw, signature)) => {
                let manifest = verify_manifest(&raw, &signature, public_key)?;
                if manifest.version != release.version {
                    return Err("Signed update version does not match the GitHub release tag.".into());
                }
                return Ok(manifest);
            }
            Err(error) => discovery_error = Some(error),
        }
    }

    // Public GitHub API calls can be rate-limited; retain the legacy alias as
    // a fallback. Fetch both files again, never mix signature and manifest
    // from different sources. An invalid signature is never ignored.
    let pair = (|| {
        let raw = get(endpoint, MANIFEST_LIMIT)?;
        let signature = get(&format!("{endpoint}.sig"), 64)?;
        Ok::<_, String>((raw, signature))
    })();
    let (raw, signature) = pair.map_err(|error| match discovery_error {
        Some(discovery) => format!(
            "Could not resolve GitHub's latest release: {discovery}. Direct update URL also failed: {error}"
        ),
        None => error,
    })?;
    verify_manifest(&raw, &signature, public_key)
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
    let manifest = read_manifest(endpoint, PUBLIC_KEY.unwrap(), fetch)?;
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
    const TEST_REPO: &str = "Creatora-org/Creatora-Codex-Switcher";
    const TEST_ENDPOINT: &str = "https://github.com/Creatora-org/Creatora-Codex-Switcher/releases/latest/download/latest.json";
    const TEST_RAW: &[u8] = br#"{"version":"26.13.3","assets":[]}"#;

    fn release_json() -> Vec<u8> {
        let base = format!("https://github.com/{TEST_REPO}/releases/download/v26.13.3");
        serde_json::to_vec(&serde_json::json!({
            "tag_name": "v26.13.3",
            "draft": false,
            "prerelease": false,
            "assets": [
                {"name":"latest.json","state":"uploaded","browser_download_url":format!("{base}/latest.json")},
                {"name":"latest.json.sig","state":"uploaded","browser_download_url":format!("{base}/latest.json.sig")}
            ]
        })).unwrap()
    }

    #[test]
    fn discovers_concrete_release_even_if_latest_alias_is_missing() {
        let signing = SigningKey::from_bytes(&[7; 32]);
        let key = hex::encode(signing.verifying_key().to_bytes());
        let sig = signing.sign(TEST_RAW).to_bytes();
        let urls = github_release_urls(TEST_REPO, &release_json()).unwrap();
        let manifest = read_manifest(TEST_ENDPOINT, &key, |url, _limit| {
            if url == format!("https://api.github.com/repos/{TEST_REPO}/releases/latest") {
                Ok(release_json())
            } else if url == urls.manifest_url {
                Ok(TEST_RAW.to_vec())
            } else if url == urls.signature_url {
                Ok(sig.to_vec())
            } else {
                Err("HTTP 404".into())
            }
        }).unwrap();
        assert_eq!(manifest.version, "26.13.3");
    }

    #[test]
    fn falls_back_to_original_signed_pair_if_api_is_unavailable() {
        let signing = SigningKey::from_bytes(&[7; 32]);
        let key = hex::encode(signing.verifying_key().to_bytes());
        let sig = signing.sign(TEST_RAW).to_bytes();
        let manifest = read_manifest(TEST_ENDPOINT, &key, |url, _| {
            if url == TEST_ENDPOINT { Ok(TEST_RAW.to_vec()) }
            else if url == format!("{TEST_ENDPOINT}.sig") { Ok(sig.to_vec()) }
            else { Err("HTTP 403".into()) }
        }).unwrap();
        assert_eq!(manifest.version, "26.13.3");
    }

    #[test]
    fn signed_manifest_must_match_discovered_tag() {
        let signing = SigningKey::from_bytes(&[7; 32]);
        let key = hex::encode(signing.verifying_key().to_bytes());
        let wrong_version = br#"{"version":"26.13.2","assets":[]}"#;
        let sig = signing.sign(wrong_version).to_bytes();
        let urls = github_release_urls(TEST_REPO, &release_json()).unwrap();
        let result = read_manifest(TEST_ENDPOINT, &key, |url, _| {
            if url == format!("https://api.github.com/repos/{TEST_REPO}/releases/latest") {
                Ok(release_json())
            } else if url == urls.manifest_url {
                Ok(wrong_version.to_vec())
            } else if url == urls.signature_url {
                Ok(sig.to_vec())
            } else {
                panic!("Must not fall back after a discovered manifest/tag mismatch");
            }
        });
        assert!(result.is_err());
    }

    #[test]
    fn rejects_foreign_asset_urls_and_nonstable_releases() {
        let mut data: serde_json::Value = serde_json::from_slice(&release_json()).unwrap();
        data["assets"][0]["browser_download_url"] = serde_json::json!("https://example.invalid/latest.json");
        assert!(github_release_urls(TEST_REPO, &serde_json::to_vec(&data).unwrap()).is_err());
        let mut data: serde_json::Value = serde_json::from_slice(&release_json()).unwrap();
        data["draft"] = serde_json::json!(true);
        assert!(github_release_urls(TEST_REPO, &serde_json::to_vec(&data).unwrap()).is_err());
        assert_eq!(github_repository(TEST_ENDPOINT), Some(TEST_REPO));
        assert!(github_repository("https://example.invalid/latest.json").is_none());
        assert!(github_repository("https://github.com/x/y/z/releases/latest/download/latest.json").is_none());
    }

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
