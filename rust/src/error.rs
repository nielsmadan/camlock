use std::fmt;
use std::str::FromStr;

pub const REJECTS_DUPLICATE_JSON_KEYS: bool = true;

#[derive(
    Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, serde::Serialize, serde::Deserialize,
)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum ErrorCode {
    InvalidSettings,
    InvalidTask,
    UnknownTask,
    InvalidRequest,
    InvalidSchema,
    ValidationUnavailable,
    MissingKey,
    MalformedKey,
    KeyRejected,
    ManagementKey,
    StoreUnavailable,
    CreditsRequired,
    RateLimited,
    Forbidden,
    NetworkError,
    Timeout,
    ProviderError,
    PrivacyUnavailable,
    InvalidResponse,
    IncompleteResponse,
    ContentFiltered,
    InvalidStructuredOutput,
    BatchNotFound,
    BatchNotReady,
    BatchExpired,
}

impl ErrorCode {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::InvalidSettings => "invalid_settings",
            Self::InvalidTask => "invalid_task",
            Self::UnknownTask => "unknown_task",
            Self::InvalidRequest => "invalid_request",
            Self::InvalidSchema => "invalid_schema",
            Self::ValidationUnavailable => "validation_unavailable",
            Self::MissingKey => "missing_key",
            Self::MalformedKey => "malformed_key",
            Self::KeyRejected => "key_rejected",
            Self::ManagementKey => "management_key",
            Self::StoreUnavailable => "store_unavailable",
            Self::CreditsRequired => "credits_required",
            Self::RateLimited => "rate_limited",
            Self::Forbidden => "forbidden",
            Self::NetworkError => "network_error",
            Self::Timeout => "timeout",
            Self::ProviderError => "provider_error",
            Self::PrivacyUnavailable => "privacy_unavailable",
            Self::InvalidResponse => "invalid_response",
            Self::IncompleteResponse => "incomplete_response",
            Self::ContentFiltered => "content_filtered",
            Self::InvalidStructuredOutput => "invalid_structured_output",
            Self::BatchNotFound => "batch_not_found",
            Self::BatchNotReady => "batch_not_ready",
            Self::BatchExpired => "batch_expired",
        }
    }

    pub const fn message(self) -> &'static str {
        match self {
            Self::InvalidSettings => "Use a supported provider and credential_source in settings.",
            Self::InvalidTask => {
                "Use a registered task with a unique nonblank name and a model policy this request supports."
            }
            Self::UnknownTask => "Choose a task registered with this Camlock client.",
            Self::InvalidRequest => "Camlock received an invalid request.",
            Self::InvalidSchema => "Supply a valid object JSON Schema.",
            Self::ValidationUnavailable => "Camlock could not run structured output validation.",
            Self::MissingKey => {
                "Set the selected provider's API key variable or configure a dedicated app key."
            }
            Self::MalformedKey => {
                "Replace the selected key with a regular provider API key without whitespace."
            }
            Self::KeyRejected => "The provider rejected the selected API key.",
            Self::ManagementKey => "Use a regular OpenRouter API key for this operation.",
            Self::StoreUnavailable => "Camlock could not access the app credential store.",
            Self::CreditsRequired => "The provider requires available credits for this request.",
            Self::RateLimited => "The provider rate limited the request.",
            Self::Forbidden => "The provider denied permission for this request.",
            Self::NetworkError => "Camlock could not reach the provider.",
            Self::Timeout => "The provider request or structured output validation timed out.",
            Self::ProviderError => "The provider could not complete the request.",
            Self::PrivacyUnavailable => {
                "No provider endpoint for this model meets the required privacy settings."
            }
            Self::InvalidResponse => "The provider returned an invalid response.",
            Self::IncompleteResponse => "The provider returned an incomplete completion.",
            Self::ContentFiltered => "The provider filtered the response.",
            Self::InvalidStructuredOutput => "The completion did not match the JSON Schema.",
            Self::BatchNotFound => "The batch job was not found.",
            Self::BatchNotReady => "The batch job has not finished yet.",
            Self::BatchExpired => "The batch results are no longer available.",
        }
    }
}

impl fmt::Display for ErrorCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for ErrorCode {
    type Err = CamlockError;

    fn from_str(s: &str) -> std::result::Result<Self, Self::Err> {
        match s {
            "invalid_settings" => Ok(Self::InvalidSettings),
            "invalid_task" => Ok(Self::InvalidTask),
            "unknown_task" => Ok(Self::UnknownTask),
            "invalid_request" => Ok(Self::InvalidRequest),
            "invalid_schema" => Ok(Self::InvalidSchema),
            "validation_unavailable" => Ok(Self::ValidationUnavailable),
            "missing_key" => Ok(Self::MissingKey),
            "malformed_key" => Ok(Self::MalformedKey),
            "key_rejected" => Ok(Self::KeyRejected),
            "management_key" => Ok(Self::ManagementKey),
            "store_unavailable" => Ok(Self::StoreUnavailable),
            "credits_required" => Ok(Self::CreditsRequired),
            "rate_limited" => Ok(Self::RateLimited),
            "forbidden" => Ok(Self::Forbidden),
            "network_error" => Ok(Self::NetworkError),
            "timeout" => Ok(Self::Timeout),
            "provider_error" => Ok(Self::ProviderError),
            "privacy_unavailable" => Ok(Self::PrivacyUnavailable),
            "invalid_response" => Ok(Self::InvalidResponse),
            "incomplete_response" => Ok(Self::IncompleteResponse),
            "content_filtered" => Ok(Self::ContentFiltered),
            "invalid_structured_output" => Ok(Self::InvalidStructuredOutput),
            "batch_not_found" => Ok(Self::BatchNotFound),
            "batch_not_ready" => Ok(Self::BatchNotReady),
            "batch_expired" => Ok(Self::BatchExpired),
            _ => Err(CamlockError::new(Self::InvalidRequest)),
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct CamlockError {
    code: ErrorCode,
    status_code: Option<u16>,
    retry_after: Option<f64>,
}

impl CamlockError {
    pub const fn new(code: ErrorCode) -> Self {
        Self {
            code,
            status_code: None,
            retry_after: None,
        }
    }

    pub const fn with_status(code: ErrorCode, status_code: u16) -> Self {
        Self {
            code,
            status_code: Some(status_code),
            retry_after: None,
        }
    }

    pub fn with_http(code: ErrorCode, status_code: Option<u16>, retry_after: Option<f64>) -> Self {
        let sanitized_retry_after = retry_after.and_then(|value| {
            if value.is_finite() && value >= 0.0 {
                Some(if value == 0.0 { 0.0 } else { value })
            } else {
                None
            }
        });
        Self {
            code,
            status_code,
            retry_after: sanitized_retry_after,
        }
    }

    pub const fn code(&self) -> ErrorCode {
        self.code
    }

    pub const fn status_code(&self) -> Option<u16> {
        self.status_code
    }

    pub const fn retry_after(&self) -> Option<f64> {
        self.retry_after
    }

    pub const fn message(&self) -> &'static str {
        self.code.message()
    }
}

impl fmt::Display for CamlockError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.message())
    }
}

impl std::error::Error for CamlockError {}

pub type Result<T> = std::result::Result<T, CamlockError>;

#[cfg(test)]
mod tests {
    use super::*;

    const ALL_CODES: [ErrorCode; 25] = [
        ErrorCode::InvalidSettings,
        ErrorCode::InvalidTask,
        ErrorCode::UnknownTask,
        ErrorCode::InvalidRequest,
        ErrorCode::InvalidSchema,
        ErrorCode::ValidationUnavailable,
        ErrorCode::MissingKey,
        ErrorCode::MalformedKey,
        ErrorCode::KeyRejected,
        ErrorCode::ManagementKey,
        ErrorCode::StoreUnavailable,
        ErrorCode::CreditsRequired,
        ErrorCode::RateLimited,
        ErrorCode::Forbidden,
        ErrorCode::NetworkError,
        ErrorCode::Timeout,
        ErrorCode::ProviderError,
        ErrorCode::PrivacyUnavailable,
        ErrorCode::InvalidResponse,
        ErrorCode::IncompleteResponse,
        ErrorCode::ContentFiltered,
        ErrorCode::InvalidStructuredOutput,
        ErrorCode::BatchNotFound,
        ErrorCode::BatchNotReady,
        ErrorCode::BatchExpired,
    ];

    #[test]
    fn error_codes_round_trip_and_display() -> std::result::Result<(), Box<dyn std::error::Error>> {
        for code in ALL_CODES {
            let text = code.as_str();
            assert_eq!(code.to_string(), text);
            assert_eq!(ErrorCode::from_str(text)?, code);
            let encoded = serde_json::to_string(&code)?;
            assert_eq!(encoded, format!("\"{text}\""));
            let decoded: ErrorCode = serde_json::from_str(&encoded)?;
            assert_eq!(decoded, code);
            let err = CamlockError::new(code);
            assert_eq!(err.code(), code);
            assert_eq!(err.message(), code.message());
            assert_eq!(err.to_string(), code.message());
            assert!(err.status_code().is_none());
            assert!(err.retry_after().is_none());
        }
        assert!(ErrorCode::from_str("INVALID_SETTINGS").is_err());
        assert!(ErrorCode::from_str("unknown").is_err());
        Ok(())
    }

    #[test]
    fn error_http_sanitizes_retry_after() {
        assert_eq!(
            CamlockError::with_http(ErrorCode::RateLimited, Some(429), Some(1.5)).retry_after(),
            Some(1.5)
        );
        assert_eq!(
            CamlockError::with_http(ErrorCode::RateLimited, Some(429), Some(-0.0))
                .retry_after()
                .map(f64::to_bits),
            Some(0.0_f64.to_bits())
        );
        assert_eq!(
            CamlockError::with_http(ErrorCode::RateLimited, Some(429), Some(-1.0)).retry_after(),
            None
        );
        assert_eq!(
            CamlockError::with_http(ErrorCode::RateLimited, Some(429), Some(f64::NAN))
                .retry_after(),
            None
        );
        assert_eq!(
            CamlockError::with_http(ErrorCode::RateLimited, Some(429), Some(f64::INFINITY))
                .retry_after(),
            None
        );
        assert_eq!(
            CamlockError::with_status(ErrorCode::Forbidden, 403).status_code(),
            Some(403)
        );
    }
}
