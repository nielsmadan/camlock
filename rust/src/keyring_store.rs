use std::fmt::{self, Write as _};

use sha2::{Digest, Sha256};

use crate::contracts::Provider;
use crate::error::{CamlockError, ErrorCode, Result};
use crate::internal::is_blank;
use crate::store::{KeyStore, KeyStoreError};

#[derive(Clone, Copy, Debug)]
struct BackendUnavailable;

trait KeyringBackend: Send + Sync {
    fn get_password(
        &self,
        service: &str,
        user: &str,
    ) -> std::result::Result<Option<String>, BackendUnavailable>;

    fn set_password(
        &self,
        service: &str,
        user: &str,
        password: &str,
    ) -> std::result::Result<(), BackendUnavailable>;
}

struct NativeKeyringBackend;

impl KeyringBackend for NativeKeyringBackend {
    fn get_password(
        &self,
        service: &str,
        user: &str,
    ) -> std::result::Result<Option<String>, BackendUnavailable> {
        let entry = keyring::Entry::new(service, user).map_err(|_| BackendUnavailable)?;
        match entry.get_password() {
            Ok(password) => Ok(Some(password)),
            Err(keyring::Error::NoEntry) => Ok(None),
            Err(_) => Err(BackendUnavailable),
        }
    }

    fn set_password(
        &self,
        service: &str,
        user: &str,
        password: &str,
    ) -> std::result::Result<(), BackendUnavailable> {
        let entry = keyring::Entry::new(service, user).map_err(|_| BackendUnavailable)?;
        entry.set_password(password).map_err(|_| BackendUnavailable)
    }
}

pub struct KeyringStore {
    service: String,
    backend: Box<dyn KeyringBackend>,
}

fn service_name(app_id: &str) -> String {
    let digest = Sha256::digest(app_id.as_bytes());
    let mut service = String::with_capacity("camlock:".len() + digest.len() * 2);
    service.push_str("camlock:");
    for byte in digest {
        let _ = write!(&mut service, "{byte:02x}");
    }
    service
}

impl KeyringStore {
    pub fn new(app_id: &str) -> Result<Self> {
        if is_blank(app_id) {
            return Err(CamlockError::new(ErrorCode::InvalidSettings));
        }
        Ok(Self {
            service: service_name(app_id),
            backend: Box::new(NativeKeyringBackend),
        })
    }

    #[cfg(test)]
    fn with_backend(app_id: &str, backend: Box<dyn KeyringBackend>) -> Result<Self> {
        if is_blank(app_id) {
            return Err(CamlockError::new(ErrorCode::InvalidSettings));
        }
        Ok(Self {
            service: service_name(app_id),
            backend,
        })
    }
}

impl fmt::Debug for KeyringStore {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("KeyringStore")
            .field("service", &self.service)
            .finish_non_exhaustive()
    }
}

impl KeyStore for KeyringStore {
    fn get_key(&self, provider: Provider) -> std::result::Result<Option<String>, KeyStoreError> {
        self.backend
            .get_password(&self.service, provider.as_str())
            .map_err(|_| -> KeyStoreError {
                Box::new(CamlockError::new(ErrorCode::StoreUnavailable))
            })
    }

    fn set_key(&self, provider: Provider, key: &str) -> std::result::Result<(), KeyStoreError> {
        self.backend
            .set_password(&self.service, provider.as_str(), key)
            .map_err(|_| -> KeyStoreError {
                Box::new(CamlockError::new(ErrorCode::StoreUnavailable))
            })
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use super::*;

    #[derive(Clone, Debug, PartialEq, Eq)]
    enum BackendCall {
        Get {
            service: String,
            user: String,
        },
        Set {
            service: String,
            user: String,
            password: String,
        },
    }

    enum Mode {
        Value(Option<String>),
        Fail,
    }

    struct FakeBackend {
        last_call: Arc<Mutex<Option<BackendCall>>>,
        mode: Mode,
    }

    impl KeyringBackend for FakeBackend {
        fn get_password(
            &self,
            service: &str,
            user: &str,
        ) -> std::result::Result<Option<String>, BackendUnavailable> {
            if let Ok(mut guard) = self.last_call.lock() {
                *guard = Some(BackendCall::Get {
                    service: service.to_owned(),
                    user: user.to_owned(),
                });
            }
            match &self.mode {
                Mode::Value(value) => Ok(value.clone()),
                Mode::Fail => Err(BackendUnavailable),
            }
        }

        fn set_password(
            &self,
            service: &str,
            user: &str,
            password: &str,
        ) -> std::result::Result<(), BackendUnavailable> {
            if let Ok(mut guard) = self.last_call.lock() {
                *guard = Some(BackendCall::Set {
                    service: service.to_owned(),
                    user: user.to_owned(),
                    password: password.to_owned(),
                });
            }
            match &self.mode {
                Mode::Value(_) => Ok(()),
                Mode::Fail => Err(BackendUnavailable),
            }
        }
    }

    #[test]
    fn keyring_store_rejects_blank_app_id() {
        for blank in ["", " ", "\t\n", "\u{001F}", "\u{3000}"] {
            assert_eq!(
                KeyringStore::new(blank).err(),
                Some(CamlockError::new(ErrorCode::InvalidSettings))
            );
        }
    }

    #[test]
    fn keyring_store_service_name_and_redacted_debug() -> std::result::Result<(), KeyStoreError> {
        let expected = "camlock:731697d328c7bfc49dc3c0fe191c35d1d8bd58145249f96c2fd941ef5f668c8f";
        assert_eq!(service_name("camlock-app"), expected);

        let last_call = Arc::new(Mutex::new(None));
        let secret = "sk-or-v1-keyring-secret";
        let store = KeyringStore::with_backend(
            "camlock-app",
            Box::new(FakeBackend {
                last_call: Arc::clone(&last_call),
                mode: Mode::Value(Some(secret.to_owned())),
            }),
        )?;
        assert_eq!(
            store.get_key(Provider::OpenRouter)?,
            Some(secret.to_owned())
        );
        let recorded = last_call.lock().ok().and_then(|guard| guard.clone());
        assert_eq!(
            recorded,
            Some(BackendCall::Get {
                service: expected.to_owned(),
                user: "openrouter".to_owned(),
            })
        );
        let debug = format!("{store:?}");
        assert!(debug.contains(expected));
        assert!(!debug.contains(secret));
        assert!(!debug.contains("camlock-app"));
        Ok(())
    }

    #[test]
    fn keyring_store_maps_no_entry_and_failures() -> std::result::Result<(), KeyStoreError> {
        let missing_call = Arc::new(Mutex::new(None));
        let missing = KeyringStore::with_backend(
            "my-app",
            Box::new(FakeBackend {
                last_call: Arc::clone(&missing_call),
                mode: Mode::Value(None),
            }),
        )?;
        assert_eq!(missing.get_key(Provider::OpenRouter)?, None);
        assert_eq!(
            missing_call.lock().ok().and_then(|guard| guard.clone()),
            Some(BackendCall::Get {
                service: service_name("my-app"),
                user: "openrouter".to_owned(),
            })
        );
        missing.set_key(Provider::OpenRouter, "sk-ok")?;
        assert_eq!(
            missing_call.lock().ok().and_then(|guard| guard.clone()),
            Some(BackendCall::Set {
                service: service_name("my-app"),
                user: "openrouter".to_owned(),
                password: "sk-ok".to_owned(),
            })
        );

        let failing = KeyringStore::with_backend(
            "my-app",
            Box::new(FakeBackend {
                last_call: Arc::new(Mutex::new(None)),
                mode: Mode::Fail,
            }),
        )?;
        let get_err = failing
            .get_key(Provider::OpenRouter)
            .err()
            .ok_or_else(|| CamlockError::new(ErrorCode::InvalidRequest))?;
        assert_eq!(
            get_err.downcast_ref::<CamlockError>(),
            Some(&CamlockError::new(ErrorCode::StoreUnavailable))
        );
        assert_eq!(get_err.to_string(), ErrorCode::StoreUnavailable.message());
        let set_err = failing
            .set_key(Provider::OpenRouter, "sk-secret")
            .err()
            .ok_or_else(|| CamlockError::new(ErrorCode::InvalidRequest))?;
        assert_eq!(
            set_err.downcast_ref::<CamlockError>(),
            Some(&CamlockError::new(ErrorCode::StoreUnavailable))
        );
        assert_eq!(set_err.to_string(), ErrorCode::StoreUnavailable.message());

        let vercel_call = Arc::new(Mutex::new(None));
        let vercel_store = KeyringStore::with_backend(
            "my-app",
            Box::new(FakeBackend {
                last_call: Arc::clone(&vercel_call),
                mode: Mode::Value(Some("vck-secret".to_owned())),
            }),
        )?;
        assert_eq!(
            vercel_store.get_key(Provider::Vercel)?,
            Some("vck-secret".to_owned())
        );
        assert_eq!(
            vercel_call.lock().ok().and_then(|guard| guard.clone()),
            Some(BackendCall::Get {
                service: service_name("my-app"),
                user: "vercel".to_owned(),
            })
        );
        Ok(())
    }
}
