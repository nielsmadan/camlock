pub(crate) mod batch;
pub(crate) mod catalog;
pub(crate) mod operations;

use crate::contracts::Privacy;
use crate::error::{CamlockError, ErrorCode, Result};
use crate::internal::http::{self, ProviderResult, RequestSpec, integer_i64, status_error};
use crate::internal::json::StrictJsonValue;
use crate::transport::HttpTransport;

pub(crate) const API_URL: &str = "https://openrouter.ai/api";

pub(crate) fn provider_error_type(name: &str) -> Option<ErrorCode> {
    match name {
        "authentication" => Some(ErrorCode::KeyRejected),
        "permission_denied" => Some(ErrorCode::Forbidden),
        "payment_required" => Some(ErrorCode::CreditsRequired),
        "rate_limit_exceeded" => Some(ErrorCode::RateLimited),
        "timeout" => Some(ErrorCode::Timeout),
        "invalid_request" => Some(ErrorCode::InvalidRequest),
        "content_policy_violation" | "refusal" => Some(ErrorCode::ContentFiltered),
        _ => None,
    }
}

pub(crate) fn send_request(
    transport: &dyn HttpTransport,
    api_key: Option<&str>,
    spec: RequestSpec<'_>,
) -> Result<ProviderResult> {
    http::send_request(transport, API_URL, api_key, spec, provider_error)
}

pub(crate) fn provider_error(
    status: u16,
    details: Option<&StrictJsonValue>,
    retry_after: Option<f64>,
) -> CamlockError {
    let mut code = status_error(status).unwrap_or(ErrorCode::ProviderError);
    let Some(obj) = details.and_then(StrictJsonValue::as_object) else {
        return CamlockError::with_http(code, Some(status), retry_after);
    };
    let successful = (200..300).contains(&status);
    let numeric_code = integer_i64(obj.get("code"));
    if successful
        && let Some(mapped) = numeric_code
            .and_then(|raw| u16::try_from(raw).ok())
            .and_then(status_error)
    {
        code = mapped;
    }
    if let Some(meta) = obj.get("metadata").and_then(StrictJsonValue::as_object) {
        if let Some(mapped) = meta
            .get("error_type")
            .and_then(StrictJsonValue::as_str)
            .and_then(provider_error_type)
        {
            code = mapped;
        }
        let embedded_404 = successful && numeric_code == Some(404);
        if (status == 404 || embedded_404)
            && meta
                .get("failed_routing_step")
                .and_then(StrictJsonValue::as_str)
                == Some("Filter by Data Policy")
        {
            code = ErrorCode::PrivacyUnavailable;
        }
    }
    CamlockError::with_http(code, Some(status), retry_after)
}

#[derive(serde::Serialize)]
pub(crate) struct ProviderRouting {
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    require_parameters: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    data_collection: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    zdr: Option<bool>,
}

pub(crate) const fn build_routing(
    privacy: Privacy,
    require_parameters: bool,
) -> Option<ProviderRouting> {
    let (data_collection, zdr) = match privacy {
        Privacy::Standard => (None, None),
        Privacy::NoTraining => (Some("deny"), None),
        Privacy::Zdr => (None, Some(true)),
    };
    if !require_parameters && data_collection.is_none() && zdr.is_none() {
        return None;
    }
    Some(ProviderRouting {
        require_parameters,
        data_collection,
        zdr,
    })
}
