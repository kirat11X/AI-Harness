use std::collections::HashMap;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, RwLock};

use anyhow::{anyhow, bail, Context, Result};
use argon2::Argon2;
use chacha20poly1305::aead::{Aead, KeyInit};
use chacha20poly1305::{ChaCha20Poly1305, Key, Nonce};
use rand::RngCore;
use secrecy::{ExposeSecret, SecretString};
use serde::{Deserialize, Serialize};
use uuid::Uuid;
use zeroize::{Zeroize, Zeroizing};

const KEYRING_SERVICE_NAME: &str = "com.aiharness.workspace";
const ENCRYPTED_FILE_MAGIC: &[u8; 8] = b"AIHSEC01";
const SALT_LEN: usize = 16;
const NONCE_LEN: usize = 12;
const KEY_LEN: usize = 32;
const AEAD_TAG_LEN: usize = 16;

/// Public, non-sensitive metadata describing a stored secret reference.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SecretMetadata {
    pub ref_id: String,
    pub configured: bool,
    pub masked_hint: Option<String>,
    pub backend: String,
}

/// Produces a non-reversible masked hint (`"...xxxx"` or `"••••"`) for UI display.
/// Returns `None` when `secret` is empty.
pub fn mask_secret_hint(secret: &str) -> Option<String> {
    if secret.is_empty() {
        return None;
    }
    let char_count = secret.chars().count();
    if char_count >= 8 {
        let start_byte = secret
            .char_indices()
            .rev()
            .nth(3)
            .map(|(idx, _)| idx)
            .unwrap_or(0);
        Some(format!("...{}", &secret[start_byte..]))
    } else {
        Some("••••".to_string())
    }
}

/// Trait implemented by all secret storage backends (`MemorySecretStore`,
/// `OsKeyringStore`, `EncryptedFileStore`, and `CompositeSecretStore`).
pub trait SecretStore: Send + Sync {
    fn backend_name(&self) -> &'static str;
    fn set_secret(&self, ref_id: &str, value: &SecretString) -> Result<SecretMetadata>;
    fn get_secret(&self, ref_id: &str) -> Result<Option<SecretString>>;
    fn delete_secret(&self, ref_id: &str) -> Result<()>;
    fn metadata(&self, ref_id: &str) -> Result<SecretMetadata>;
    fn list_active_secrets(&self) -> Vec<(String, SecretString)>;
}

/// Thread-safe in-memory secret store used in test mode and headless fallbacks.
#[derive(Debug, Default)]
pub struct MemorySecretStore {
    secrets: RwLock<HashMap<String, SecretString>>,
}

impl MemorySecretStore {
    pub fn new() -> Self {
        Self {
            secrets: RwLock::new(HashMap::new()),
        }
    }
}

impl SecretStore for MemorySecretStore {
    fn backend_name(&self) -> &'static str {
        "memory"
    }

    fn set_secret(&self, ref_id: &str, value: &SecretString) -> Result<SecretMetadata> {
        let key = validate_ref_id(ref_id)?;
        let exposed = value.expose_secret();
        if exposed.is_empty() {
            self.delete_secret(key)?;
            return Ok(SecretMetadata {
                ref_id: key.to_string(),
                configured: false,
                masked_hint: None,
                backend: self.backend_name().to_string(),
            });
        }
        let hint = mask_secret_hint(exposed);
        let mut guard = self
            .secrets
            .write()
            .map_err(|e| anyhow!("memory secret store lock poisoned: {e}"))?;
        guard.insert(key.to_string(), value.clone());
        Ok(SecretMetadata {
            ref_id: key.to_string(),
            configured: true,
            masked_hint: hint,
            backend: self.backend_name().to_string(),
        })
    }

    fn get_secret(&self, ref_id: &str) -> Result<Option<SecretString>> {
        let key = validate_ref_id(ref_id)?;
        let guard = self
            .secrets
            .read()
            .map_err(|e| anyhow!("memory secret store lock poisoned: {e}"))?;
        Ok(guard.get(key).cloned())
    }

    fn delete_secret(&self, ref_id: &str) -> Result<()> {
        let key = validate_ref_id(ref_id)?;
        let mut guard = self
            .secrets
            .write()
            .map_err(|e| anyhow!("memory secret store lock poisoned: {e}"))?;
        guard.remove(key);
        Ok(())
    }

    fn metadata(&self, ref_id: &str) -> Result<SecretMetadata> {
        let key = validate_ref_id(ref_id)?;
        let guard = self
            .secrets
            .read()
            .map_err(|e| anyhow!("memory secret store lock poisoned: {e}"))?;
        let hint = guard
            .get(key)
            .and_then(|sec| mask_secret_hint(sec.expose_secret()));
        Ok(SecretMetadata {
            ref_id: key.to_string(),
            configured: hint.is_some(),
            masked_hint: hint,
            backend: self.backend_name().to_string(),
        })
    }

    fn list_active_secrets(&self) -> Vec<(String, SecretString)> {
        let Ok(guard) = self.secrets.read() else {
            return Vec::new();
        };
        guard
            .iter()
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect()
    }
}

/// OS-native keyring backend powered by `keyring-core` and platform credential stores.
pub struct OsKeyringStore {
    store: Arc<keyring_core::CredentialStore>,
    cache: RwLock<HashMap<String, SecretString>>,
}

impl std::fmt::Debug for OsKeyringStore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OsKeyringStore")
            .field("service", &KEYRING_SERVICE_NAME)
            .finish_non_exhaustive()
    }
}

impl OsKeyringStore {
    /// Initializes the OS-native keyring store and verifies connectivity.
    /// Blocked unconditionally when `cfg!(test)` or `AI_HARNESS_TEST_MEMORY_SECRETS` is set.
    pub fn new() -> Result<Self> {
        if cfg!(test) || std::env::var_os("AI_HARNESS_TEST_MEMORY_SECRETS").is_some() {
            bail!(
                "Host OS keyring access is blocked during test mode (AI_HARNESS_TEST_MEMORY_SECRETS=1)"
            );
        }

        let store = build_platform_keyring_store()?;
        let probe = keyring_core::Entry::new_in_store(
            &store,
            KEYRING_SERVICE_NAME,
            "__ai_harness_probe__",
        )
        .map_err(|e| anyhow!("Failed to initialize OS keyring probe entry: {e}"))?;

        match probe.get_password() {
            Ok(_) | Err(keyring_core::Error::NoEntry) => {}
            Err(err) => {
                bail!("OS keyring probe failed: {err}");
            }
        }

        Ok(Self {
            store,
            cache: RwLock::new(HashMap::new()),
        })
    }

    fn entry(&self, ref_id: &str) -> Result<keyring_core::Entry> {
        let key = validate_ref_id(ref_id)?;
        keyring_core::Entry::new_in_store(&self.store, KEYRING_SERVICE_NAME, key)
            .map_err(|e| anyhow!("Failed to build OS keyring entry for '{key}': {e}"))
    }
}

#[cfg(target_os = "linux")]
fn build_platform_keyring_store() -> Result<Arc<keyring_core::CredentialStore>> {
    let store = dbus_secret_service_keyring_store::Store::new()
        .map_err(|e| anyhow!("Failed to connect to Linux Secret Service: {e}"))?;
    Ok(store)
}

#[cfg(target_os = "macos")]
fn build_platform_keyring_store() -> Result<Arc<keyring_core::CredentialStore>> {
    let store = apple_native_keyring_store::keychain::Store::new()
        .map_err(|e| anyhow!("Failed to initialize macOS Keychain store: {e}"))?;
    Ok(store)
}

#[cfg(target_os = "windows")]
fn build_platform_keyring_store() -> Result<Arc<keyring_core::CredentialStore>> {
    let store = windows_native_keyring_store::Store::new()
        .map_err(|e| anyhow!("Failed to initialize Windows Credential Manager store: {e}"))?;
    Ok(store)
}

#[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
fn build_platform_keyring_store() -> Result<Arc<keyring_core::CredentialStore>> {
    bail!("OS-native keyring store is not supported on this operating system")
}

impl SecretStore for OsKeyringStore {
    fn backend_name(&self) -> &'static str {
        "os_keyring"
    }

    fn set_secret(&self, ref_id: &str, value: &SecretString) -> Result<SecretMetadata> {
        let key = validate_ref_id(ref_id)?;
        let exposed = value.expose_secret();
        if exposed.is_empty() {
            self.delete_secret(key)?;
            return Ok(SecretMetadata {
                ref_id: key.to_string(),
                configured: false,
                masked_hint: None,
                backend: self.backend_name().to_string(),
            });
        }

        let entry = self.entry(key)?;
        entry
            .set_password(exposed)
            .map_err(|e| anyhow!("Failed to save secret '{key}' to OS keyring: {e}"))?;

        if let Ok(mut guard) = self.cache.write() {
            guard.insert(key.to_string(), value.clone());
        }

        Ok(SecretMetadata {
            ref_id: key.to_string(),
            configured: true,
            masked_hint: mask_secret_hint(exposed),
            backend: self.backend_name().to_string(),
        })
    }

    fn get_secret(&self, ref_id: &str) -> Result<Option<SecretString>> {
        let key = validate_ref_id(ref_id)?;
        let entry = self.entry(key)?;
        match entry.get_password() {
            Ok(mut raw) => {
                let secret = SecretString::from(raw.clone());
                raw.zeroize();
                if let Ok(mut guard) = self.cache.write() {
                    guard.insert(key.to_string(), secret.clone());
                }
                Ok(Some(secret))
            }
            Err(keyring_core::Error::NoEntry) => {
                if let Ok(mut guard) = self.cache.write() {
                    guard.remove(key);
                }
                Ok(None)
            }
            Err(e) => Err(anyhow!("Failed to read secret '{key}' from OS keyring: {e}")),
        }
    }

    fn delete_secret(&self, ref_id: &str) -> Result<()> {
        let key = validate_ref_id(ref_id)?;
        let entry = self.entry(key)?;
        match entry.delete_credential() {
            Ok(()) | Err(keyring_core::Error::NoEntry) => {
                if let Ok(mut guard) = self.cache.write() {
                    guard.remove(key);
                }
                Ok(())
            }
            Err(e) => Err(anyhow!(
                "Failed to delete secret '{key}' from OS keyring: {e}"
            )),
        }
    }

    fn metadata(&self, ref_id: &str) -> Result<SecretMetadata> {
        let key = validate_ref_id(ref_id)?;
        let secret = self.get_secret(key)?;
        let hint = secret
            .as_ref()
            .and_then(|s| mask_secret_hint(s.expose_secret()));
        Ok(SecretMetadata {
            ref_id: key.to_string(),
            configured: hint.is_some(),
            masked_hint: hint,
            backend: self.backend_name().to_string(),
        })
    }

    fn list_active_secrets(&self) -> Vec<(String, SecretString)> {
        let Ok(guard) = self.cache.read() else {
            return Vec::new();
        };
        guard
            .iter()
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect()
    }
}

/// Encrypted file-backed secret store (`~/.harness/secrets.enc`, Unix `0600`)
/// using Argon2id key derivation and ChaCha20-Poly1305 AEAD.
pub struct EncryptedFileStore {
    path: PathBuf,
    keyfile_path: PathBuf,
    io_lock: Mutex<()>,
    cache: RwLock<HashMap<String, SecretString>>,
}

impl std::fmt::Debug for EncryptedFileStore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("EncryptedFileStore")
            .field("path", &self.path)
            .finish_non_exhaustive()
    }
}

impl EncryptedFileStore {
    /// Opens or initializes an `EncryptedFileStore` at `path`.
    /// If `path` already exists on disk, decrypts it immediately to validate integrity.
    pub fn new(path: PathBuf) -> Result<Self> {
        let keyfile_path = path
            .parent()
            .unwrap_or_else(|| Path::new("."))
            .join(".vault.key");

        let store = Self {
            path,
            keyfile_path,
            io_lock: Mutex::new(()),
            cache: RwLock::new(HashMap::new()),
        };

        if store.path.exists() {
            let loaded = store.load_from_disk()?;
            let mut guard = store
                .cache
                .write()
                .map_err(|e| anyhow!("encrypted secret store cache poisoned: {e}"))?;
            *guard = loaded;
        }

        Ok(store)
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn keyfile_path(&self) -> &Path {
        &self.keyfile_path
    }

    fn resolve_master_secret(&self, create_keyfile_if_missing: bool) -> Result<Zeroizing<Vec<u8>>> {
        if let Ok(env_key) = std::env::var("AI_HARNESS_MASTER_KEY") {
            if !env_key.is_empty() {
                return Ok(Zeroizing::new(env_key.into_bytes()));
            }
        }

        if self.keyfile_path.exists() {
            let raw = fs::read(&self.keyfile_path).with_context(|| {
                format!(
                    "Failed to read encrypted vault keyfile '{}'",
                    self.keyfile_path.display()
                )
            })?;
            if raw.is_empty() {
                bail!(
                    "Encrypted vault keyfile '{}' is empty",
                    self.keyfile_path.display()
                );
            }
            return Ok(Zeroizing::new(raw));
        }

        if !create_keyfile_if_missing {
            bail!(
                "Encrypted vault keyfile '{}' not found and AI_HARNESS_MASTER_KEY is unset",
                self.keyfile_path.display()
            );
        }

        let mut key_bytes = Zeroizing::new(vec![0u8; KEY_LEN]);
        rand::rng().fill_bytes(&mut key_bytes);
        write_atomic_private(&self.keyfile_path, &key_bytes)?;
        Ok(key_bytes)
    }

    fn derive_aead_key(master_secret: &[u8], salt: &[u8]) -> Result<Zeroizing<[u8; KEY_LEN]>> {
        let mut derived = Zeroizing::new([0u8; KEY_LEN]);
        Argon2::default()
            .hash_password_into(master_secret, salt, &mut *derived)
            .map_err(|e| anyhow!("Argon2 key derivation failed: {e}"))?;
        Ok(derived)
    }

    fn load_from_disk(&self) -> Result<HashMap<String, SecretString>> {
        let raw = fs::read(&self.path).with_context(|| {
            format!("Failed to read encrypted secret store '{}'", self.path.display())
        })?;
        let min_len = ENCRYPTED_FILE_MAGIC.len() + SALT_LEN + NONCE_LEN + AEAD_TAG_LEN;
        if raw.len() < min_len || &raw[..ENCRYPTED_FILE_MAGIC.len()] != ENCRYPTED_FILE_MAGIC {
            bail!(
                "Invalid encrypted secret store header in '{}'",
                self.path.display()
            );
        }

        let salt_start = ENCRYPTED_FILE_MAGIC.len();
        let nonce_start = salt_start + SALT_LEN;
        let ct_start = nonce_start + NONCE_LEN;

        let salt = &raw[salt_start..nonce_start];
        let nonce_bytes = &raw[nonce_start..ct_start];
        let ciphertext = &raw[ct_start..];

        let master = self.resolve_master_secret(false)?;
        let derived_key = Self::derive_aead_key(&master, salt)?;
        let key = Key::try_from(derived_key.as_slice())
            .map_err(|_| anyhow!("Invalid derived ChaCha20Poly1305 key length"))?;
        let nonce = Nonce::try_from(nonce_bytes)
            .map_err(|_| anyhow!("Invalid ChaCha20Poly1305 nonce length"))?;

        let cipher = ChaCha20Poly1305::new(&key);
        let plaintext = Zeroizing::new(
            cipher
                .decrypt(&nonce, ciphertext)
                .map_err(|_| anyhow!("Failed to decrypt secret store (authentication failed)"))?,
        );

        let mut parsed: HashMap<String, String> = serde_json::from_slice(&plaintext)
            .context("Failed to parse decrypted secret store JSON")?;
        let mut out = HashMap::with_capacity(parsed.len());
        for (k, mut v) in parsed.drain() {
            out.insert(k, SecretString::from(v.clone()));
            v.zeroize();
        }
        Ok(out)
    }

    fn save_to_disk(&self, map: &HashMap<String, SecretString>) -> Result<()> {
        let plain_ref_map: HashMap<&str, &str> = map
            .iter()
            .map(|(k, v)| (k.as_str(), v.expose_secret()))
            .collect();
        let plaintext_json = Zeroizing::new(
            serde_json::to_vec(&plain_ref_map)
                .context("Failed to serialize encrypted secret store")?,
        );

        let master = self.resolve_master_secret(true)?;
        let mut salt = [0u8; SALT_LEN];
        let mut nonce_bytes = [0u8; NONCE_LEN];
        rand::rng().fill_bytes(&mut salt);
        rand::rng().fill_bytes(&mut nonce_bytes);

        let derived_key = Self::derive_aead_key(&master, &salt)?;
        let key = Key::try_from(derived_key.as_slice())
            .map_err(|_| anyhow!("Invalid derived ChaCha20Poly1305 key length"))?;
        let nonce = Nonce::try_from(nonce_bytes.as_slice())
            .map_err(|_| anyhow!("Invalid ChaCha20Poly1305 nonce length"))?;

        let cipher = ChaCha20Poly1305::new(&key);
        let ciphertext = cipher
            .encrypt(&nonce, plaintext_json.as_slice())
            .map_err(|_| anyhow!("Failed to encrypt secret store"))?;

        let mut payload = Vec::with_capacity(
            ENCRYPTED_FILE_MAGIC.len() + SALT_LEN + NONCE_LEN + ciphertext.len(),
        );
        payload.extend_from_slice(ENCRYPTED_FILE_MAGIC);
        payload.extend_from_slice(&salt);
        payload.extend_from_slice(&nonce_bytes);
        payload.extend_from_slice(&ciphertext);

        write_atomic_private(&self.path, &payload)
    }
}

impl SecretStore for EncryptedFileStore {
    fn backend_name(&self) -> &'static str {
        "encrypted_file"
    }

    fn set_secret(&self, ref_id: &str, value: &SecretString) -> Result<SecretMetadata> {
        let key = validate_ref_id(ref_id)?;
        let exposed = value.expose_secret();
        if exposed.is_empty() {
            self.delete_secret(key)?;
            return Ok(SecretMetadata {
                ref_id: key.to_string(),
                configured: false,
                masked_hint: None,
                backend: self.backend_name().to_string(),
            });
        }

        let _io_guard = self
            .io_lock
            .lock()
            .map_err(|e| anyhow!("encrypted secret store io lock poisoned: {e}"))?;

        let mut next_map = if self.path.exists() {
            self.load_from_disk()?
        } else {
            self.cache
                .read()
                .map_err(|e| anyhow!("encrypted secret store cache poisoned: {e}"))?
                .clone()
        };
        next_map.insert(key.to_string(), value.clone());
        self.save_to_disk(&next_map)?;

        {
            let mut cache_guard = self
                .cache
                .write()
                .map_err(|e| anyhow!("encrypted secret store cache poisoned: {e}"))?;
            *cache_guard = next_map;
        }

        Ok(SecretMetadata {
            ref_id: key.to_string(),
            configured: true,
            masked_hint: mask_secret_hint(exposed),
            backend: self.backend_name().to_string(),
        })
    }

    fn get_secret(&self, ref_id: &str) -> Result<Option<SecretString>> {
        let key = validate_ref_id(ref_id)?;
        let guard = self
            .cache
            .read()
            .map_err(|e| anyhow!("encrypted secret store cache poisoned: {e}"))?;
        Ok(guard.get(key).cloned())
    }

    fn delete_secret(&self, ref_id: &str) -> Result<()> {
        let key = validate_ref_id(ref_id)?;
        let _io_guard = self
            .io_lock
            .lock()
            .map_err(|e| anyhow!("encrypted secret store io lock poisoned: {e}"))?;

        let mut next_map = if self.path.exists() {
            self.load_from_disk()?
        } else {
            self.cache
                .read()
                .map_err(|e| anyhow!("encrypted secret store cache poisoned: {e}"))?
                .clone()
        };
        let existed = next_map.remove(key).is_some();
        if existed || self.path.exists() {
            self.save_to_disk(&next_map)?;
        }

        {
            let mut cache_guard = self
                .cache
                .write()
                .map_err(|e| anyhow!("encrypted secret store cache poisoned: {e}"))?;
            *cache_guard = next_map;
        }
        Ok(())
    }

    fn metadata(&self, ref_id: &str) -> Result<SecretMetadata> {
        let key = validate_ref_id(ref_id)?;
        let secret = self.get_secret(key)?;
        let hint = secret
            .as_ref()
            .and_then(|s| mask_secret_hint(s.expose_secret()));
        Ok(SecretMetadata {
            ref_id: key.to_string(),
            configured: hint.is_some(),
            masked_hint: hint,
            backend: self.backend_name().to_string(),
        })
    }

    fn list_active_secrets(&self) -> Vec<(String, SecretString)> {
        let Ok(guard) = self.cache.read() else {
            return Vec::new();
        };
        guard
            .iter()
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect()
    }
}

/// Caching facade over a concrete [`SecretStore`] backend so `list_active_secrets()`
/// runs in-memory without hitting D-Bus or disk on every streamed PTY chunk.
pub struct CompositeSecretStore {
    inner: Arc<dyn SecretStore>,
    cache: RwLock<HashMap<String, SecretString>>,
}

impl std::fmt::Debug for CompositeSecretStore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CompositeSecretStore")
            .field("backend", &self.inner.backend_name())
            .finish_non_exhaustive()
    }
}

impl CompositeSecretStore {
    pub fn new(inner: Arc<dyn SecretStore>) -> Self {
        let initial: HashMap<String, SecretString> =
            inner.list_active_secrets().into_iter().collect();
        Self {
            inner,
            cache: RwLock::new(initial),
        }
    }

    /// Preloads secrets for known `ref_id`s from the underlying backend into memory.
    pub fn warm_refs(&self, ref_ids: &[String]) {
        for ref_id in ref_ids {
            let trimmed = ref_id.trim();
            if trimmed.is_empty() {
                continue;
            }
            let already_cached = self
                .cache
                .read()
                .map(|g| g.contains_key(trimmed))
                .unwrap_or(false);
            if !already_cached {
                let _ = self.get_secret(trimmed);
            }
        }
    }
}

impl SecretStore for CompositeSecretStore {
    fn backend_name(&self) -> &'static str {
        self.inner.backend_name()
    }

    fn set_secret(&self, ref_id: &str, value: &SecretString) -> Result<SecretMetadata> {
        let meta = self.inner.set_secret(ref_id, value)?;
        if let Ok(mut guard) = self.cache.write() {
            if value.expose_secret().is_empty() {
                guard.remove(ref_id.trim());
            } else {
                guard.insert(ref_id.trim().to_string(), value.clone());
            }
        }
        Ok(meta)
    }

    fn get_secret(&self, ref_id: &str) -> Result<Option<SecretString>> {
        let key = validate_ref_id(ref_id)?;
        if let Ok(guard) = self.cache.read() {
            if let Some(cached) = guard.get(key) {
                return Ok(Some(cached.clone()));
            }
        }
        let fetched = self.inner.get_secret(key)?;
        if let Some(ref sec) = fetched {
            if let Ok(mut guard) = self.cache.write() {
                guard.insert(key.to_string(), sec.clone());
            }
        }
        Ok(fetched)
    }

    fn delete_secret(&self, ref_id: &str) -> Result<()> {
        let key = validate_ref_id(ref_id)?;
        self.inner.delete_secret(key)?;
        if let Ok(mut guard) = self.cache.write() {
            guard.remove(key);
        }
        Ok(())
    }

    fn metadata(&self, ref_id: &str) -> Result<SecretMetadata> {
        let key = validate_ref_id(ref_id)?;
        if let Ok(guard) = self.cache.read() {
            if let Some(sec) = guard.get(key) {
                let hint = mask_secret_hint(sec.expose_secret());
                return Ok(SecretMetadata {
                    ref_id: key.to_string(),
                    configured: hint.is_some(),
                    masked_hint: hint,
                    backend: self.backend_name().to_string(),
                });
            }
        }
        let meta = self.inner.metadata(key)?;
        if meta.configured {
            let _ = self.get_secret(key);
        }
        Ok(meta)
    }

    fn list_active_secrets(&self) -> Vec<(String, SecretString)> {
        let mut combined: HashMap<String, SecretString> = self
            .inner
            .list_active_secrets()
            .into_iter()
            .collect();
        if let Ok(guard) = self.cache.read() {
            for (k, v) in guard.iter() {
                combined.insert(k.clone(), v.clone());
            }
        }
        combined.into_iter().collect()
    }
}

/// Selects the default [`SecretStore`] for the current environment:
/// - In `cfg!(test)` or when `AI_HARNESS_TEST_MEMORY_SECRETS` is set: `MemorySecretStore`.
/// - Otherwise tries `OsKeyringStore::new()`, falling back transparently to
///   `EncryptedFileStore` (`<harness_home>/secrets.enc`) when no desktop keyring is available.
pub fn default_secret_store(harness_home: &Path) -> Arc<dyn SecretStore> {
    if cfg!(test) || std::env::var_os("AI_HARNESS_TEST_MEMORY_SECRETS").is_some() {
        return Arc::new(CompositeSecretStore::new(Arc::new(
            MemorySecretStore::new(),
        )));
    }

    if let Ok(os_store) = OsKeyringStore::new() {
        return Arc::new(CompositeSecretStore::new(Arc::new(os_store)));
    }

    let enc_path = harness_home.join("secrets.enc");
    if let Ok(file_store) = EncryptedFileStore::new(enc_path) {
        return Arc::new(CompositeSecretStore::new(Arc::new(file_store)));
    }

    Arc::new(CompositeSecretStore::new(Arc::new(
        MemorySecretStore::new(),
    )))
}

fn validate_ref_id(ref_id: &str) -> Result<&str> {
    let trimmed = ref_id.trim();
    if trimmed.is_empty() {
        bail!("Secret ref_id cannot be empty");
    }
    Ok(trimmed)
}

fn write_atomic_private(path: &Path, data: &[u8]) -> Result<()> {
    let parent = path.parent().unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent).with_context(|| {
        format!(
            "Failed to create secret store directory '{}'",
            parent.display()
        )
    })?;

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(parent, fs::Permissions::from_mode(0o700));
    }

    let file_name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("secrets");
    let tmp_path = parent.join(format!(".{file_name}.{}.tmp", Uuid::new_v4()));

    let write_res = (|| -> std::io::Result<()> {
        let mut file = {
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                fs::OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .mode(0o600)
                    .open(&tmp_path)?
            }
            #[cfg(not(unix))]
            {
                fs::OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .open(&tmp_path)?
            }
        };
        file.write_all(data)?;
        file.sync_all()?;
        Ok(())
    })();

    if let Err(err) = write_res {
        let _ = fs::remove_file(&tmp_path);
        return Err(err).with_context(|| {
            format!(
                "Failed to write temporary secret file '{}'",
                tmp_path.display()
            )
        });
    }

    if let Err(err) = fs::rename(&tmp_path, path) {
        let _ = fs::remove_file(&tmp_path);
        return Err(err).with_context(|| {
            format!(
                "Failed to atomically replace secret file '{}'",
                path.display()
            )
        });
    }

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0o600)).with_context(|| {
            format!(
                "Failed to enforce 0600 permissions on '{}'",
                path.display()
            )
        })?;
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn mask_secret_hint_handles_empty_short_long_and_utf8() {
        assert_eq!(mask_secret_hint(""), None);
        assert_eq!(mask_secret_hint("abc"), Some("••••".to_string()));
        assert_eq!(mask_secret_hint("1234567"), Some("••••".to_string()));
        assert_eq!(mask_secret_hint("12345678"), Some("...5678".to_string()));
        assert_eq!(
            mask_secret_hint("sk-proj-abcdefgh1234"),
            Some("...1234".to_string())
        );
        // UTF-8 multi-byte characters must slice cleanly on char boundaries.
        assert_eq!(mask_secret_hint("abcdéèêë"), Some("...éèêë".to_string()));
    }

    #[test]
    fn os_keyring_store_is_blocked_in_test_mode() {
        let err = OsKeyringStore::new().expect_err("OsKeyringStore must refuse test mode");
        let msg = err.to_string();
        assert!(
            msg.contains("AI_HARNESS_TEST_MEMORY_SECRETS"),
            "unexpected error message: {msg}"
        );

        let temp = TempDir::new().unwrap();
        let store = default_secret_store(temp.path());
        assert_eq!(store.backend_name(), "memory");
    }

    #[test]
    fn memory_secret_store_crud_and_active_listing() {
        let store = MemorySecretStore::new();
        let meta = store
            .set_secret("api:openai", &SecretString::from("sk-proj-secret-9876"))
            .unwrap();
        assert!(meta.configured);
        assert_eq!(meta.masked_hint.as_deref(), Some("...9876"));
        assert_eq!(meta.backend, "memory");

        let got = store.get_secret("api:openai").unwrap().unwrap();
        assert_eq!(got.expose_secret(), "sk-proj-secret-9876");
        assert_eq!(store.list_active_secrets().len(), 1);

        store.delete_secret("api:openai").unwrap();
        assert!(store.get_secret("api:openai").unwrap().is_none());
        assert!(!store.metadata("api:openai").unwrap().configured);
        assert!(store.list_active_secrets().is_empty());
    }

    #[test]
    fn encrypted_file_store_roundtrip_and_0600_permissions() {
        let temp = TempDir::new().unwrap();
        let enc_path = temp.path().join("secrets.enc");

        {
            let store = EncryptedFileStore::new(enc_path.clone()).unwrap();
            let meta = store
                .set_secret("api:openrouter", &SecretString::from("sk-or-v1-abcdef1234567890"))
                .unwrap();
            assert!(meta.configured);
            assert_eq!(meta.backend, "encrypted_file");
            assert_eq!(meta.masked_hint.as_deref(), Some("...7890"));

            store
                .set_secret("voice:default", &SecretString::from("gsk_voice_token_4321"))
                .unwrap();
        }

        assert!(enc_path.is_file());
        let raw_on_disk = fs::read(&enc_path).unwrap();
        assert!(raw_on_disk.starts_with(ENCRYPTED_FILE_MAGIC));
        assert!(
            !String::from_utf8_lossy(&raw_on_disk).contains("sk-or-v1-abcdef1234567890"),
            "plaintext secret leaked into secrets.enc"
        );

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let enc_mode = fs::metadata(&enc_path).unwrap().permissions().mode() & 0o777;
            assert_eq!(enc_mode, 0o600);
            let key_path = temp.path().join(".vault.key");
            let key_mode = fs::metadata(&key_path).unwrap().permissions().mode() & 0o777;
            assert_eq!(key_mode, 0o600);
        }

        // Reopen from disk in a fresh instance and verify decryption.
        let reopened = EncryptedFileStore::new(enc_path.clone()).unwrap();
        assert_eq!(
            reopened
                .get_secret("api:openrouter")
                .unwrap()
                .unwrap()
                .expose_secret(),
            "sk-or-v1-abcdef1234567890"
        );
        assert_eq!(
            reopened
                .get_secret("voice:default")
                .unwrap()
                .unwrap()
                .expose_secret(),
            "gsk_voice_token_4321"
        );
        assert_eq!(reopened.list_active_secrets().len(), 2);

        reopened.delete_secret("voice:default").unwrap();
        assert!(reopened.get_secret("voice:default").unwrap().is_none());

        // Tampering with ciphertext must fail AEAD authentication.
        let mut tampered = fs::read(&enc_path).unwrap();
        let last_idx = tampered.len() - 1;
        tampered[last_idx] ^= 0xFF;
        fs::write(&enc_path, &tampered).unwrap();
        assert!(EncryptedFileStore::new(enc_path).is_err());
    }
}
