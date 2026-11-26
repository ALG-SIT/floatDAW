use std::collections::HashMap;
use std::fmt;
use std::sync::{LazyLock, Mutex};

#[cfg(any(target_os = "macos", test))]
#[path = "credential_cache.rs"]
mod credential_cache;
#[cfg(any(target_os = "macos", test))]
use credential_cache::CredentialCache;

/// Where an available credential was resolved from, without exposing its value.
#[derive(Clone, Copy, Debug, serde::Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum CredentialSource {
    /// No credential is configured.
    Missing,
    /// Volatile in-memory credential.
    Session,
    /// Durable OS credential store.
    Keychain,
    /// Development-only process environment or local `.env` file.
    DevelopmentEnv,
}

/// A wrapper for secrets that redacts Debug and Display formatting.
#[derive(Clone, PartialEq, Eq)]
pub struct RedactedSecret(pub String);

impl RedactedSecret {
    /// Expose the underlying secret string.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for RedactedSecret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "[REDACTED]")
    }
}

impl fmt::Display for RedactedSecret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "[REDACTED]")
    }
}

/// A unified store for credentials.
pub trait SecretStore: Send + Sync {
    /// Saves a secret under a key.
    fn save_secret(&self, key: &str, secret: &str) -> Result<(), String>;
    /// Reads a secret by key, returning None if not found.
    fn read_secret(&self, key: &str) -> Result<Option<String>, String>;
    /// Rechecks a credential before OAuth token rotation.
    fn read_secret_fresh(&self, key: &str) -> Result<Option<String>, String> {
        self.read_secret(key)
    }
    /// Reads a credential for an explicit user action.
    fn retry_read_secret(&self, key: &str) -> Result<Option<String>, String> {
        self.read_secret(key)
    }
    /// Whether an OAuth session can be stored without Windows-sized chunks.
    fn supports_large_values(&self) -> bool {
        false
    }
    /// Deletes a secret by key.
    fn delete_secret(&self, key: &str) -> Result<(), String>;
}

/// In-memory session-only secret store.
pub struct SessionSecretStore {
    secrets: Mutex<HashMap<String, String>>,
}

impl SessionSecretStore {
    /// Creates a new in-memory SessionSecretStore.
    pub fn new() -> Self {
        Self {
            secrets: Mutex::new(HashMap::new()),
        }
    }
}

impl Default for SessionSecretStore {
    fn default() -> Self {
        Self::new()
    }
}

impl SecretStore for SessionSecretStore {
    fn save_secret(&self, key: &str, secret: &str) -> Result<(), String> {
        self.secrets
            .lock()
            .unwrap()
            .insert(key.to_string(), secret.to_string());
        Ok(())
    }

    fn read_secret(&self, key: &str) -> Result<Option<String>, String> {
        Ok(self.secrets.lock().unwrap().get(key).cloned())
    }

    fn delete_secret(&self, key: &str) -> Result<(), String> {
        self.secrets.lock().unwrap().remove(key);
        Ok(())
    }
}

/// Production Keychain secret store using the OS credential store.
struct KeychainSecretStore {
    service_name: String,
}

impl KeychainSecretStore {
    /// Creates a new KeychainSecretStore.
    fn new(service_name: &str) -> Self {
        Self {
            service_name: service_name.to_string(),
        }
    }
}

impl SecretStore for KeychainSecretStore {
    fn save_secret(&self, key: &str, secret: &str) -> Result<(), String> {
        let entry = keyring::Entry::new(&self.service_name, key)
            .map_err(|e| format!("Failed to build keyring entry: {}", e))?;
        entry
            .set_password(secret)
            .map_err(|e| format!("Failed to set credential: {}", e))?;
        Ok(())
    }

    fn read_secret(&self, key: &str) -> Result<Option<String>, String> {
        let entry = keyring::Entry::new(&self.service_name, key)
            .map_err(|e| format!("Failed to build keyring entry: {}", e))?;
        match entry.get_password() {
            Ok(password) => Ok(Some(password)),
            Err(keyring::Error::NoEntry) => Ok(None),
            Err(e) => Err(format!("Failed to get credential: {}", e)),
        }
    }

    fn delete_secret(&self, key: &str) -> Result<(), String> {
        let entry = keyring::Entry::new(&self.service_name, key)
            .map_err(|e| format!("Failed to build keyring entry: {}", e))?;
        match entry.delete_credential() {
            Ok(()) => Ok(()),
            Err(keyring::Error::NoEntry) => Ok(()),
            Err(e) => Err(format!("Failed to delete credential: {}", e)),
        }
    }
}

/// Shared by status, inference and OAuth, including headless entry points.
pub(crate) fn keychain_store() -> &'static dyn SecretStore {
    #[cfg(target_os = "macos")]
    static STORE: LazyLock<CredentialCache<KeychainSecretStore>> = LazyLock::new(|| {
        CredentialCache::new(
            KeychainSecretStore::new("floatAIDAW"),
            crate::headless::default_config_dir(),
        )
    });
    #[cfg(not(target_os = "macos"))]
    static STORE: LazyLock<KeychainSecretStore> =
        LazyLock::new(|| KeychainSecretStore::new("floatAIDAW"));
    &*STORE
}

/// Unified manager for managing session-only and keychain secrets for AI providers.
pub struct AiSecretManager {
    session_store: SessionSecretStore,
    keychain_store: &'static dyn SecretStore,
}

impl AiSecretManager {
    /// Creates a new AiSecretManager.
    pub fn new() -> Self {
        #[cfg(debug_assertions)]
        {
            let desktop_env = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../.env");
            let _ = dotenvy::from_path(desktop_env);
        }
        Self {
            session_store: SessionSecretStore::default(),
            keychain_store: keychain_store(),
        }
    }
}

impl Default for AiSecretManager {
    fn default() -> Self {
        Self::new()
    }
}

impl AiSecretManager {
    fn provider_key(&self, provider: &crate::ai_provider::AiProviderKind) -> String {
        use crate::ai_provider::AiProviderKind::*;
        match provider {
            Ollama => "ollama".into(),
            LmStudio => "lm_studio".into(),
            Gemini => "gemini".into(),
            ChatgptPlan => "chatgpt_plan".into(),
            OpenAi => "open_ai".into(),
            Anthropic => "anthropic".into(),
            OpenAiCompatible(connection) | AnthropicCompatible(connection) => {
                let format = if matches!(provider, OpenAiCompatible(_)) {
                    "openai"
                } else {
                    "anthropic"
                };
                let digest =
                    ring::digest::digest(&ring::digest::SHA256, connection.endpoint.as_bytes());
                let hash = digest
                    .as_ref()
                    .iter()
                    .map(|byte| format!("{byte:02x}"))
                    .collect::<String>();
                format!("compatible-{format}-{}-{hash}", connection.id)
            }
        }
    }

    #[cfg(debug_assertions)]
    fn development_env(name: &str) -> Option<String> {
        std::env::var(name)
            .ok()
            .filter(|value| !value.trim().is_empty())
    }

    #[cfg(not(debug_assertions))]
    fn development_env(_name: &str) -> Option<String> {
        None
    }

    fn provider_env(provider: &crate::ai_provider::AiProviderKind) -> Option<String> {
        match provider {
            crate::ai_provider::AiProviderKind::Gemini => {
                Self::development_env("FLOAT_GEMINI_API_KEY")
            }
            _ => None,
        }
    }

    /// Saves a secret to either session store or OS Keychain.
    pub fn save_secret(
        &self,
        provider: &crate::ai_provider::AiProviderKind,
        secret: &str,
        session_only: bool,
    ) -> Result<(), String> {
        if *provider == crate::ai_provider::AiProviderKind::ChatgptPlan {
            return Err("ChatGPT plan uses Sign in with ChatGPT, not an API key".into());
        }
        let key = self.provider_key(provider);
        if session_only {
            // Do not report a session-only transition while a durable credential
            // remains in the OS store.
            self.keychain_store.delete_secret(&key)?;
            self.session_store.save_secret(&key, secret)?;
        } else {
            self.keychain_store.save_secret(&key, secret)?;
            self.session_store.delete_secret(&key)?;
        }
        Ok(())
    }

    /// Reads a secret from session store first, then falls back to OS Keychain.
    pub fn read_secret(
        &self,
        provider: &crate::ai_provider::AiProviderKind,
    ) -> Result<Option<String>, String> {
        self.read_provider_secret(provider, false)
    }

    /// Retry a declined Keychain read for an explicit connection action.
    pub(crate) fn retry_provider_secret(
        &self,
        provider: &crate::ai_provider::AiProviderKind,
    ) -> Result<Option<String>, String> {
        self.read_provider_secret(provider, true)
    }

    fn read_provider_secret(
        &self,
        provider: &crate::ai_provider::AiProviderKind,
        retry: bool,
    ) -> Result<Option<String>, String> {
        if *provider == crate::ai_provider::AiProviderKind::ChatgptPlan {
            return Ok(None);
        }
        let key = self.provider_key(provider);
        if let Some(sec) = self.session_store.read_secret(&key)? {
            return Ok(Some(sec));
        }
        let credential = if retry {
            self.keychain_store.retry_read_secret(&key)?
        } else {
            self.keychain_store.read_secret(&key)?
        };
        Ok(credential.or_else(|| Self::provider_env(provider)))
    }

    /// Deletes a secret from both stores.
    pub fn delete_secret(
        &self,
        provider: &crate::ai_provider::AiProviderKind,
    ) -> Result<(), String> {
        if *provider == crate::ai_provider::AiProviderKind::ChatgptPlan {
            return Err("Use ChatGPT plan sign out".into());
        }
        let key = self.provider_key(provider);
        self.keychain_store.delete_secret(&key)?;
        self.session_store.delete_secret(&key)?;
        Ok(())
    }

    /// Checks if a secret exists in either store.
    pub fn has_secret(&self, provider: &crate::ai_provider::AiProviderKind) -> bool {
        self.secret_source(provider) != CredentialSource::Missing
    }

    /// Reports a provider credential's source without exposing the credential.
    pub fn secret_source(&self, provider: &crate::ai_provider::AiProviderKind) -> CredentialSource {
        if *provider == crate::ai_provider::AiProviderKind::ChatgptPlan {
            return CredentialSource::Missing;
        }
        let key = self.provider_key(provider);
        if self
            .session_store
            .read_secret(&key)
            .map(|opt| opt.is_some())
            .unwrap_or(false)
        {
            return CredentialSource::Session;
        }
        if self
            .keychain_store
            .read_secret(&key)
            .map(|opt| opt.is_some())
            .unwrap_or(false)
        {
            return CredentialSource::Keychain;
        }
        if Self::provider_env(provider).is_some() {
            return CredentialSource::DevelopmentEnv;
        }
        CredentialSource::Missing
    }

    /// Saves the TypeSafe/Jev credential to session storage or Keychain.
    pub fn save_jev_secret(&self, secret: &str, session_only: bool) -> Result<(), String> {
        if session_only {
            self.keychain_store.delete_secret("jev")?;
            self.session_store.save_secret("jev", secret)
        } else {
            self.keychain_store.save_secret("jev", secret)?;
            self.session_store.delete_secret("jev")
        }
    }

    /// Reads the TypeSafe/Jev credential for an explicit Partner send (not status).
    pub fn read_jev_secret(&self) -> Result<Option<String>, String> {
        if let Some(secret) = self.session_store.read_secret("jev")? {
            return Ok(Some(secret));
        }
        if let Some(secret) = self.keychain_store.retry_read_secret("jev")? {
            return Ok(Some(secret));
        }
        Ok(Self::development_env("FLOAT_JEV_API_KEY"))
    }

    /// Removes Jev credentials from app-managed stores. Development `.env` is never modified.
    pub fn delete_jev_secret(&self) -> Result<(), String> {
        self.keychain_store.delete_secret("jev")?;
        self.session_store.delete_secret("jev")
    }

    /// Reports the Jev credential source without exposing its value.
    pub fn jev_secret_source(&self) -> CredentialSource {
        if self
            .session_store
            .read_secret("jev")
            .ok()
            .flatten()
            .is_some()
        {
            return CredentialSource::Session;
        }
        if self
            .keychain_store
            .read_secret("jev")
            .ok()
            .flatten()
            .is_some()
        {
            return CredentialSource::Keychain;
        }
        if Self::development_env("FLOAT_JEV_API_KEY").is_some() {
            return CredentialSource::DevelopmentEnv;
        }
        CredentialSource::Missing
    }
}

#[cfg(test)]
pub(crate) fn bundled_store_for_test(
    raw: impl SecretStore,
    dir: std::path::PathBuf,
) -> impl SecretStore {
    CredentialCache::new(raw, dir)
}
