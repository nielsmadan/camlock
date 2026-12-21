use std::collections::BTreeMap;
use std::fmt;
use std::sync::Mutex;

use crate::contracts::Provider;
use crate::error::{CamlockError, ErrorCode};

pub type KeyStoreError = Box<dyn std::error::Error + Send + Sync>;

pub trait KeyStore: Send + Sync {
    fn get_key(&self, provider: Provider) -> std::result::Result<Option<String>, KeyStoreError>;
    fn set_key(&self, provider: Provider, key: &str) -> std::result::Result<(), KeyStoreError>;
}

pub struct InMemoryKeyStore {
    keys: Mutex<BTreeMap<Provider, String>>,
}

impl InMemoryKeyStore {
    pub const fn new() -> Self {
        Self {
            keys: Mutex::new(BTreeMap::new()),
        }
    }

    pub fn with_keys(keys: impl IntoIterator<Item = (Provider, String)>) -> Self {
        Self {
            keys: Mutex::new(keys.into_iter().collect()),
        }
    }
}

impl Default for InMemoryKeyStore {
    fn default() -> Self {
        Self::new()
    }
}

impl fmt::Debug for InMemoryKeyStore {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut debug = f.debug_struct("InMemoryKeyStore");
        match self.keys.lock() {
            Ok(guard) => {
                debug.field("count", &guard.len());
            }
            Err(_) => {
                debug.field("state", &"<poisoned>");
            }
        }
        debug.finish_non_exhaustive()
    }
}

impl KeyStore for InMemoryKeyStore {
    fn get_key(&self, provider: Provider) -> std::result::Result<Option<String>, KeyStoreError> {
        let guard = self.keys.lock().map_err(|_| -> KeyStoreError {
            Box::new(CamlockError::new(ErrorCode::StoreUnavailable))
        })?;
        Ok(guard.get(&provider).cloned())
    }

    fn set_key(&self, provider: Provider, key: &str) -> std::result::Result<(), KeyStoreError> {
        self.keys
            .lock()
            .map_err(|_| -> KeyStoreError {
                Box::new(CamlockError::new(ErrorCode::StoreUnavailable))
            })?
            .insert(provider, key.to_owned());
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn in_memory_store_round_trips_and_redacts_debug() -> std::result::Result<(), KeyStoreError> {
        let secret = "sk-or-v1-super-secret-value";
        let store = InMemoryKeyStore::with_keys([(Provider::OpenRouter, secret.to_owned())]);
        assert_eq!(
            store.get_key(Provider::OpenRouter)?,
            Some(secret.to_owned())
        );
        let debug = format!("{store:?}");
        assert!(debug.contains("InMemoryKeyStore"));
        assert!(!debug.contains(secret));
        let empty = InMemoryKeyStore::new();
        assert_eq!(empty.get_key(Provider::OpenRouter)?, None);
        empty.set_key(Provider::OpenRouter, "sk-new")?;
        assert_eq!(
            empty.get_key(Provider::OpenRouter)?,
            Some("sk-new".to_owned())
        );
        Ok(())
    }

    #[test]
    #[allow(clippy::panic)]
    fn in_memory_store_reports_poisoned_lock() -> crate::error::Result<()> {
        let store = InMemoryKeyStore::new();
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            if let Ok(_guard) = store.keys.lock() {
                panic!("poison");
            }
        }));
        let get_err = store
            .get_key(Provider::OpenRouter)
            .err()
            .ok_or_else(|| CamlockError::new(ErrorCode::InvalidRequest))?;
        assert_eq!(
            get_err.downcast_ref::<CamlockError>(),
            Some(&CamlockError::new(ErrorCode::StoreUnavailable))
        );
        assert_eq!(get_err.to_string(), ErrorCode::StoreUnavailable.message());
        let set_err = store
            .set_key(Provider::OpenRouter, "sk-new")
            .err()
            .ok_or_else(|| CamlockError::new(ErrorCode::InvalidRequest))?;
        assert_eq!(
            set_err.downcast_ref::<CamlockError>(),
            Some(&CamlockError::new(ErrorCode::StoreUnavailable))
        );
        assert_eq!(set_err.to_string(), ErrorCode::StoreUnavailable.message());
        let debug = format!("{store:?}");
        assert!(debug.contains("poisoned"));
        Ok(())
    }
}
