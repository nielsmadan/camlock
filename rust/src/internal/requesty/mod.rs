use crate::error::{CamlockError, ErrorCode, Result};
use crate::internal::http::{self, ProviderResult, RequestSpec, status_error};
use crate::internal::json::StrictJsonValue;
use crate::transport::HttpTransport;

pub(crate) mod catalog;
pub(crate) mod operations;

pub(crate) const API_URL: &str = "https://router.requesty.ai/v1";

pub(crate) const fn requesty_status_error(status: u16) -> Option<ErrorCode> {
    match status {
        413 => Some(ErrorCode::InvalidRequest),
        other => status_error(other),
    }
}

pub(crate) fn provider_error(
    status: u16,
    _details: Option<&StrictJsonValue>,
    retry_after: Option<f64>,
) -> CamlockError {
    let code = requesty_status_error(status).unwrap_or(ErrorCode::ProviderError);
    CamlockError::with_http(code, Some(status), retry_after)
}

pub(crate) fn send_request(
    transport: &dyn HttpTransport,
    api_key: Option<&str>,
    spec: RequestSpec<'_>,
) -> Result<ProviderResult> {
    http::send_request(transport, API_URL, api_key, spec, provider_error)
}
