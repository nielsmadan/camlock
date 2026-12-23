pub(crate) mod catalog;
pub(crate) mod operations;

use crate::contracts::Privacy;
use crate::error::{CamlockError, ErrorCode, Result};
use crate::internal::http::{self, ProviderResult, RequestSpec, integer_i64, status_error};
use crate::internal::json::StrictJsonValue;
use crate::transport::HttpTransport;

pub(crate) const API_URL: &str = "https://ai-gateway.vercel.sh/v1";

pub(crate) const fn vercel_status_error(status: u16) -> Option<ErrorCode> {
    match status {
        413 => Some(ErrorCode::InvalidRequest),
        other => status_error(other),
    }
}

pub(crate) fn provider_error(
    status: u16,
    details: Option<&StrictJsonValue>,
    retry_after: Option<f64>,
) -> CamlockError {
    let mut code = vercel_status_error(status).unwrap_or(ErrorCode::ProviderError);
    if let Some(obj) = details.and_then(StrictJsonValue::as_object) {
        if status == 400
            && obj.get("type").and_then(StrictJsonValue::as_str)
                == Some("no_zdr_providers_available")
        {
            code = ErrorCode::PrivacyUnavailable;
        } else if (200..300).contains(&status)
            && let Some(mapped) = integer_i64(obj.get("code"))
                .and_then(|raw| u16::try_from(raw).ok())
                .and_then(vercel_status_error)
        {
            code = mapped;
        }
    }
    CamlockError::with_http(code, Some(status), retry_after)
}

pub(crate) fn send_request(
    transport: &dyn HttpTransport,
    api_key: Option<&str>,
    spec: RequestSpec<'_>,
) -> Result<ProviderResult> {
    http::send_request(transport, API_URL, api_key, spec, provider_error)
}

#[derive(serde::Serialize)]
pub(crate) struct GatewayPrivacy {
    #[serde(
        rename = "disallowPromptTraining",
        skip_serializing_if = "Option::is_none"
    )]
    disallow_prompt_training: Option<bool>,
    #[serde(rename = "zeroDataRetention", skip_serializing_if = "Option::is_none")]
    zero_data_retention: Option<bool>,
}

#[derive(serde::Serialize)]
pub(crate) struct ProviderOptions {
    gateway: GatewayPrivacy,
}

pub(crate) const fn build_provider_options(privacy: Privacy) -> Option<ProviderOptions> {
    match privacy {
        Privacy::Standard => None,
        Privacy::NoTraining => Some(ProviderOptions {
            gateway: GatewayPrivacy {
                disallow_prompt_training: Some(true),
                zero_data_retention: None,
            },
        }),
        Privacy::Zdr => Some(ProviderOptions {
            gateway: GatewayPrivacy {
                disallow_prompt_training: None,
                zero_data_retention: Some(true),
            },
        }),
    }
}
