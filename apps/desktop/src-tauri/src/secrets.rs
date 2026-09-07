use std::collections::HashMap;
use std::fmt;
use std::sync::Mutex;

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
pub struct KeychainSecretStore {
    service_name: String,
}

impl KeychainSecretStore {
    /// Creates a new KeychainSecretStore.
    pub fn new(service_name: &str) -> Self {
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

/// Unified manager for managing session-only and keychain secrets for AI providers.
pub struct AiSecretManager {
    session_store: SessionSecretStore,
    keychain_store: KeychainSecretStore,
}

impl AiSecretManager {
    /// Creates a new AiSecretManager.
    pub fn new() -> Self {
        Self {
            session_store: SessionSecretStore::default(),
            keychain_store: KeychainSecretStore::new("floatAIDAW"),
        }
    }
}

impl Default for AiSecretManager {
    fn default() -> Self {
        Self::new()
    }
}

impl AiSecretManager {
    fn provider_key(&self, provider: &crate::ai_provider::AiProviderKind) -> &str {
        match provider {
            crate::ai_provider::AiProviderKind::Ollama => "ollama",
            crate::ai_provider::AiProviderKind::LmStudio => "lm_studio",
            crate::ai_provider::AiProviderKind::Gemini => "gemini",
        }
    }

    /// Saves a secret to either session store or OS Keychain.
    pub fn save_secret(
        &self,
        provider: &crate::ai_provider::AiProviderKind,
        secret: &str,
        session_only: bool,
    ) -> Result<(), String> {
        let key = self.provider_key(provider);
        if session_only {
            // Do not report a session-only transition while a durable credential
            // remains in the OS store.
            self.keychain_store.delete_secret(key)?;
            self.session_store.save_secret(key, secret)?;
        } else {
            self.keychain_store.save_secret(key, secret)?;
            self.session_store.delete_secret(key)?;
        }
        Ok(())
    }

    /// Reads a secret from session store first, then falls back to OS Keychain.
    pub fn read_secret(
        &self,
        provider: &crate::ai_provider::AiProviderKind,
    ) -> Result<Option<String>, String> {
        let key = self.provider_key(provider);
        if let Some(sec) = self.session_store.read_secret(key)? {
            return Ok(Some(sec));
        }
        self.keychain_store.read_secret(key)
    }

    /// Deletes a secret from both stores.
    pub fn delete_secret(
        &self,
        provider: &crate::ai_provider::AiProviderKind,
    ) -> Result<(), String> {
        let key = self.provider_key(provider);
        self.keychain_store.delete_secret(key)?;
        self.session_store.delete_secret(key)?;
        Ok(())
    }

    /// Checks if a secret exists in either store.
    pub fn has_secret(&self, provider: &crate::ai_provider::AiProviderKind) -> bool {
        let key = self.provider_key(provider);
        self.session_store
            .read_secret(key)
            .map(|opt| opt.is_some())
            .unwrap_or(false)
            || self
                .keychain_store
                .read_secret(key)
                .map(|opt| opt.is_some())
                .unwrap_or(false)
    }
}
