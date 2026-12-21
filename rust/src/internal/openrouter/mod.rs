pub(crate) mod batch;
pub(crate) mod catalog;
pub(crate) mod operations;

use std::time::Duration;

use crate::contracts::{Privacy, Usage};
use crate::error::{CamlockError, ErrorCode, Result};
use crate::internal::json::{
    FloatMode, StrictJsonObject, StrictJsonValue, parse_json_object_bytes,
};
use crate::internal::{is_blank, strip_unicode_whitespace};
use crate::transport::{
    HttpBody, HttpMethod, HttpRequest, HttpResponse, HttpTransport, MAX_RESPONSE_BODY_BYTES,
    TransportError, has_identity_content_encoding, has_oversized_content_length,
};

pub(crate) const API_URL: &str = "https://openrouter.ai/api";
pub(crate) const MAX_URL_LENGTH: usize = 65_536;

pub(crate) const KEY_TIMEOUT: Duration = Duration::from_secs(10);
pub(crate) const MODEL_INFO_TIMEOUT: Duration = Duration::from_secs(10);
pub(crate) const LIST_MODELS_TIMEOUT: Duration = Duration::from_secs(30);
pub(crate) const COMPLETE_TIMEOUT: Duration = Duration::from_secs(60);
pub(crate) const DECIDE_TIMEOUT: Duration = Duration::from_secs(10);
pub(crate) const CHOOSE_TIMEOUT: Duration = Duration::from_secs(10);
pub(crate) const EMBED_TIMEOUT: Duration = Duration::from_secs(60);
pub(crate) const RERANK_TIMEOUT: Duration = Duration::from_secs(30);
pub(crate) const SUBMIT_BATCH_TIMEOUT: Duration = Duration::from_secs(60);
pub(crate) const BATCH_STATUS_TIMEOUT: Duration = Duration::from_secs(10);
pub(crate) const BATCH_RESULTS_TIMEOUT: Duration = Duration::from_secs(60);
pub(crate) const CANCEL_BATCH_TIMEOUT: Duration = Duration::from_secs(10);
pub(crate) const DELETE_BATCH_TIMEOUT: Duration = Duration::from_secs(10);

pub(crate) struct OpenRouterCall<'a> {
    pub(crate) api_key: &'a str,
    pub(crate) model: &'a str,
    pub(crate) timeout: Duration,
    pub(crate) privacy: Privacy,
}

pub(crate) struct OpenRouterResult {
    pub(crate) object: StrictJsonObject,
    pub(crate) status: u16,
}

pub(crate) const fn status_error(status: u16) -> Option<ErrorCode> {
    match status {
        400 | 422 => Some(ErrorCode::InvalidRequest),
        401 => Some(ErrorCode::KeyRejected),
        402 => Some(ErrorCode::CreditsRequired),
        403 => Some(ErrorCode::Forbidden),
        408 | 504 => Some(ErrorCode::Timeout),
        429 => Some(ErrorCode::RateLimited),
        _ => None,
    }
}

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

pub(crate) const fn is_key_error(code: ErrorCode) -> bool {
    matches!(
        code,
        ErrorCode::KeyRejected | ErrorCode::Forbidden | ErrorCode::CreditsRequired
    )
}

pub(crate) const fn map_transport_error(err: TransportError) -> ErrorCode {
    match err {
        TransportError::Timeout => ErrorCode::Timeout,
        TransportError::Network => ErrorCode::NetworkError,
        TransportError::InvalidResponse => ErrorCode::InvalidResponse,
        TransportError::InvalidRequest => ErrorCode::InvalidRequest,
    }
}

const fn is_unreserved_ascii(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~')
}

fn write_percent_encoded(
    out: &mut Vec<u8>,
    text: &str,
    safe: impl Fn(u8) -> bool,
    space_as_plus: bool,
) -> Result<()> {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    if out.len().saturating_add(text.len()) > MAX_URL_LENGTH {
        return Err(CamlockError::new(ErrorCode::InvalidRequest));
    }
    for &byte in text.as_bytes() {
        if safe(byte) {
            if out.len() >= MAX_URL_LENGTH {
                return Err(CamlockError::new(ErrorCode::InvalidRequest));
            }
            out.push(byte);
        } else if space_as_plus && byte == b' ' {
            if out.len() >= MAX_URL_LENGTH {
                return Err(CamlockError::new(ErrorCode::InvalidRequest));
            }
            out.push(b'+');
        } else {
            if out.len().saturating_add(3) > MAX_URL_LENGTH {
                return Err(CamlockError::new(ErrorCode::InvalidRequest));
            }
            out.push(b'%');
            if let Some(&hi) = HEX.get((byte >> 4) as usize) {
                out.push(hi);
            }
            if let Some(&lo) = HEX.get((byte & 0x0F) as usize) {
                out.push(lo);
            }
        }
    }
    Ok(())
}

pub(crate) fn build_url(path: &str, query: &[(&str, &str)]) -> Result<String> {
    let initial_cap = API_URL
        .len()
        .saturating_add(1)
        .saturating_add(path.len())
        .min(MAX_URL_LENGTH);
    let mut url = Vec::with_capacity(initial_cap);
    url.extend_from_slice(API_URL.as_bytes());
    url.push(b'/');
    write_percent_encoded(
        &mut url,
        path,
        |byte| is_unreserved_ascii(byte) || matches!(byte, b'/' | b':'),
        false,
    )?;
    if !query.is_empty() {
        if url.len() >= MAX_URL_LENGTH {
            return Err(CamlockError::new(ErrorCode::InvalidRequest));
        }
        url.push(b'?');
        for (index, (name, value)) in query.iter().enumerate() {
            if index > 0 {
                if url.len() >= MAX_URL_LENGTH {
                    return Err(CamlockError::new(ErrorCode::InvalidRequest));
                }
                url.push(b'&');
            }
            write_percent_encoded(&mut url, name, is_unreserved_ascii, true)?;
            if url.len() >= MAX_URL_LENGTH {
                return Err(CamlockError::new(ErrorCode::InvalidRequest));
            }
            url.push(b'=');
            write_percent_encoded(&mut url, value, is_unreserved_ascii, true)?;
        }
    }
    String::from_utf8(url).map_err(|_| CamlockError::new(ErrorCode::InvalidRequest))
}

pub(crate) fn build_request(
    api_key: Option<&str>,
    method: HttpMethod,
    path: &str,
    timeout: Duration,
    payload: Option<Vec<u8>>,
    query: &[(&str, &str)],
) -> Result<HttpRequest> {
    if timeout.is_zero() {
        return Err(CamlockError::new(ErrorCode::InvalidRequest));
    }
    let url = build_url(path, query)?;
    let mut headers = vec![
        ("Accept".to_owned(), "application/json".to_owned()),
        ("Accept-Encoding".to_owned(), "identity".to_owned()),
    ];
    if let Some(key) = api_key {
        headers.push(("Authorization".to_owned(), format!("Bearer {key}")));
    }
    if payload.is_some() {
        headers.push(("Content-Type".to_owned(), "application/json".to_owned()));
    }
    Ok(HttpRequest {
        method,
        url,
        headers,
        body: payload,
        timeout,
    })
}

pub(crate) struct RequestSpec<'a> {
    pub(crate) method: HttpMethod,
    pub(crate) path: &'a str,
    pub(crate) timeout: Duration,
    pub(crate) payload: Option<Vec<u8>>,
    pub(crate) query: &'a [(&'a str, &'a str)],
    pub(crate) float_mode: FloatMode,
    pub(crate) is_embedded_error: Option<fn(&StrictJsonObject) -> bool>,
}

impl<'a> RequestSpec<'a> {
    pub(crate) const fn new(method: HttpMethod, path: &'a str, timeout: Duration) -> Self {
        Self {
            method,
            path,
            timeout,
            payload: None,
            query: &[],
            float_mode: FloatMode::Finite,
            is_embedded_error: None,
        }
    }
}

pub(crate) fn send_request(
    transport: &dyn HttpTransport,
    api_key: Option<&str>,
    spec: RequestSpec<'_>,
) -> Result<OpenRouterResult> {
    let request = build_request(
        api_key,
        spec.method,
        spec.path,
        spec.timeout,
        spec.payload,
        spec.query,
    )?;
    let response = transport
        .send(&request)
        .map_err(|err| CamlockError::new(map_transport_error(err)))?;
    decode_response(
        &response,
        api_key.is_none(),
        spec.float_mode,
        spec.is_embedded_error,
    )
}

pub(crate) fn decode_response(
    response: &HttpResponse,
    unauthenticated: bool,
    float_mode: FloatMode,
    is_embedded_error: Option<fn(&StrictJsonObject) -> bool>,
) -> Result<OpenRouterResult> {
    let status = response.status_code;
    if !(100..=599).contains(&status) {
        return Err(CamlockError::new(ErrorCode::InvalidResponse));
    }
    let successful = (200..300).contains(&status);
    let (bytes, body_error) = if !has_identity_content_encoding(&response.headers)
        || has_oversized_content_length(&response.headers)
    {
        (None, Some(ErrorCode::InvalidResponse))
    } else {
        match &response.body {
            HttpBody::Bytes(data) if data.len() <= MAX_RESPONSE_BODY_BYTES => {
                (Some(data.as_slice()), None)
            }
            HttpBody::Bytes(_) => (None, Some(ErrorCode::InvalidResponse)),
            HttpBody::Error(err) => (None, Some(map_transport_error(*err))),
        }
    };
    let parsed = bytes.and_then(|data| parse_json_object_bytes(data, float_mode).ok());
    let mut details = parsed.as_ref().and_then(|obj| non_null(obj.get("error")));
    if details.is_some()
        && successful
        && let (Some(obj), Some(check)) = (parsed.as_ref(), is_embedded_error)
        && !check(obj)
    {
        details = None;
    }
    if !successful || details.is_some() {
        let retry_after = if successful {
            None
        } else {
            parse_retry_after(&response.headers)
        };
        return Err(failure(status, details, retry_after, unauthenticated));
    }
    parsed.map_or_else(
        || {
            Err(CamlockError::with_status(
                body_error.unwrap_or(ErrorCode::InvalidResponse),
                status,
            ))
        },
        |object| Ok(OpenRouterResult { object, status }),
    )
}

pub(crate) fn failure(
    status: u16,
    details: Option<&StrictJsonValue>,
    retry_after: Option<f64>,
    unauthenticated: bool,
) -> CamlockError {
    let error = provider_error(status, details, retry_after);
    if unauthenticated && is_key_error(error.code()) {
        return CamlockError::with_http(ErrorCode::ProviderError, Some(status), retry_after);
    }
    error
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

fn is_retry_after_lexeme(text: &str) -> bool {
    let bytes = text.as_bytes();
    let int_len = bytes.iter().take_while(|b| b.is_ascii_digit()).count();
    if int_len == 0 {
        return false;
    }
    let Some(rest) = bytes.get(int_len..) else {
        return false;
    };
    let Some(&dot) = rest.first() else {
        return true;
    };
    let Some(fraction) = rest.get(1..) else {
        return false;
    };
    dot == b'.' && !fraction.is_empty() && fraction.iter().all(u8::is_ascii_digit)
}

pub(crate) fn parse_retry_after(headers: &[(String, String)]) -> Option<f64> {
    let mut parsed_value: Option<f64> = None;
    for (name, value) in headers {
        if !name.eq_ignore_ascii_case("retry-after") {
            continue;
        }
        let text = strip_unicode_whitespace(value);
        if !is_retry_after_lexeme(text) {
            return None;
        }
        let seconds = text.parse::<f64>().ok()?;
        if !seconds.is_finite() || seconds < 0.0 {
            return None;
        }
        let normalized = if seconds == 0.0 { 0.0 } else { seconds };
        if let Some(existing) = parsed_value {
            if existing.to_bits() != normalized.to_bits() {
                return None;
            }
        } else {
            parsed_value = Some(normalized);
        }
    }
    parsed_value
}

pub(crate) fn non_null(value: Option<&StrictJsonValue>) -> Option<&StrictJsonValue> {
    value.filter(|item| !item.is_null())
}

pub(crate) fn integer_i64(value: Option<&StrictJsonValue>) -> Option<i64> {
    let number = value?.as_number()?;
    if !number.is_integer {
        return None;
    }
    number.raw.parse::<i64>().ok()
}

pub(crate) fn nonnegative_u64(value: Option<&StrictJsonValue>) -> Option<u64> {
    let number = value?.as_number()?;
    if !number.is_integer {
        return None;
    }
    if number.raw == "-0" {
        return Some(0);
    }
    if number.raw.starts_with('-') {
        return None;
    }
    number.raw.parse::<u64>().ok()
}

pub(crate) fn finite_f64(value: Option<&StrictJsonValue>) -> Option<f64> {
    let number = value?.as_number()?;
    number.float_value.is_finite().then_some(number.float_value)
}

pub(crate) fn nonnegative_f64(value: Option<&StrictJsonValue>) -> Option<f64> {
    finite_f64(value)
        .filter(|&number| number >= 0.0)
        .map(|number| if number == 0.0 { 0.0 } else { number })
}

pub(crate) fn nonblank_str(value: Option<&StrictJsonValue>) -> Option<&str> {
    value?.as_str().filter(|text| !is_blank(text))
}

pub(crate) fn response_model(result: &StrictJsonObject, status: u16) -> Result<String> {
    nonblank_str(result.get("model"))
        .map(str::to_owned)
        .ok_or_else(|| CamlockError::with_status(ErrorCode::InvalidResponse, status))
}

pub(crate) fn parse_usage(
    result: &StrictJsonObject,
    prompt_field: &str,
    completion_field: Option<&str>,
) -> Option<Usage> {
    let usage = result.get("usage")?.as_object()?;
    let (completion_tokens, reasoning_tokens) = completion_field.map_or((None, None), |field| {
        let completion = nonnegative_u64(usage.get(field));
        let details_key = format!("{field}_details");
        let reasoning = usage
            .get(&details_key)
            .and_then(StrictJsonValue::as_object)
            .and_then(|details| nonnegative_u64(details.get("reasoning_tokens")));
        (completion, reasoning)
    });
    Some(Usage {
        prompt_tokens: nonnegative_u64(usage.get(prompt_field)),
        completion_tokens,
        reasoning_tokens,
        cost: nonnegative_f64(usage.get("cost")),
    })
}

pub(crate) fn completion_usage(result: &StrictJsonObject) -> Option<Usage> {
    parse_usage(result, "prompt_tokens", Some("completion_tokens"))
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

pub(crate) fn write_json_field<T: serde::Serialize + ?Sized>(
    out: &mut Vec<u8>,
    first: &mut bool,
    key: &str,
    value: &T,
) -> Result<()> {
    if !*first {
        out.push(b',');
    }
    *first = false;
    serde_json::to_writer(&mut *out, key)
        .map_err(|_| CamlockError::new(ErrorCode::InvalidRequest))?;
    out.push(b':');
    serde_json::to_writer(out, value).map_err(|_| CamlockError::new(ErrorCode::InvalidRequest))
}

pub(crate) fn write_json_key(out: &mut Vec<u8>, first: &mut bool, key: &str) -> Result<()> {
    if !*first {
        out.push(b',');
    }
    *first = false;
    serde_json::to_writer(&mut *out, key)
        .map_err(|_| CamlockError::new(ErrorCode::InvalidRequest))?;
    out.push(b':');
    Ok(())
}

enum EncodeFrame<'a> {
    Array {
        items: &'a [StrictJsonValue],
        next_index: usize,
    },
    Object {
        entries: &'a [(String, StrictJsonValue)],
        next_index: usize,
    },
}

pub(crate) fn write_strict_json(value: &StrictJsonValue, out: &mut Vec<u8>) -> Result<()> {
    let mut frames: Vec<EncodeFrame<'_>> = Vec::new();
    let mut current = value;
    loop {
        match current {
            StrictJsonValue::Null => out.extend_from_slice(b"null"),
            StrictJsonValue::Bool(true) => out.extend_from_slice(b"true"),
            StrictJsonValue::Bool(false) => out.extend_from_slice(b"false"),
            StrictJsonValue::Number(number) => out.extend_from_slice(number.raw.as_bytes()),
            StrictJsonValue::String(text) => serde_json::to_writer(&mut *out, text)
                .map_err(|_| CamlockError::new(ErrorCode::InvalidRequest))?,
            StrictJsonValue::Array(items) => {
                out.push(b'[');
                if let Some(first) = items.first() {
                    frames.push(EncodeFrame::Array {
                        items: items.as_slice(),
                        next_index: 1,
                    });
                    current = first;
                    continue;
                }
                out.push(b']');
            }
            StrictJsonValue::Object(object) => {
                out.push(b'{');
                let entries = object.entries();
                if let Some((first_key, first_value)) = entries.first() {
                    serde_json::to_writer(&mut *out, first_key)
                        .map_err(|_| CamlockError::new(ErrorCode::InvalidRequest))?;
                    out.push(b':');
                    frames.push(EncodeFrame::Object {
                        entries,
                        next_index: 1,
                    });
                    current = first_value;
                    continue;
                }
                out.push(b'}');
            }
        }

        loop {
            let Some(frame) = frames.last_mut() else {
                return Ok(());
            };
            match frame {
                EncodeFrame::Array { items, next_index } => {
                    if let Some(next_item) = items.get(*next_index) {
                        out.push(b',');
                        *next_index += 1;
                        current = next_item;
                        break;
                    }
                    out.push(b']');
                    frames.pop();
                }
                EncodeFrame::Object {
                    entries,
                    next_index,
                } => {
                    if let Some((next_key, next_value)) = entries.get(*next_index) {
                        out.push(b',');
                        serde_json::to_writer(&mut *out, next_key)
                            .map_err(|_| CamlockError::new(ErrorCode::InvalidRequest))?;
                        out.push(b':');
                        *next_index += 1;
                        current = next_value;
                        break;
                    }
                    out.push(b'}');
                    frames.pop();
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::internal::json::parse_json_str;

    #[test]
    fn percent_encodes_urls_and_enforces_max_length() -> Result<()> {
        let url = build_url("v1/model/openai/gpt-5:online~1", &[])?;
        assert_eq!(
            url,
            "https://openrouter.ai/api/v1/model/openai/gpt-5:online~1"
        );

        let batch_url = build_url("v1/batches/id with?special#chars", &[])?;
        assert_eq!(
            batch_url,
            "https://openrouter.ai/api/v1/batches/id%20with%3Fspecial%23chars"
        );

        let query_url = build_url(
            "v1/models",
            &[("output_modalities", "text"), ("q", "a b+c")],
        )?;
        assert_eq!(
            query_url,
            "https://openrouter.ai/api/v1/models?output_modalities=text&q=a+b%2Bc"
        );

        let too_long = "a".repeat(MAX_URL_LENGTH);
        assert_eq!(
            build_url(&too_long, &[]),
            Err(CamlockError::new(ErrorCode::InvalidRequest))
        );

        let expanded_too_long = "?".repeat(MAX_URL_LENGTH / 2);
        assert_eq!(
            build_url("v1/models", &[("q", &expanded_too_long)]),
            Err(CamlockError::new(ErrorCode::InvalidRequest))
        );
        Ok(())
    }

    #[test]
    fn retry_after_parses_finite_nonnegative_ascii_and_rejects_bad_values() {
        let header = |value: &str| vec![("Retry-After".to_owned(), value.to_owned())];
        assert_eq!(parse_retry_after(&header("1.5")), Some(1.5));
        assert_eq!(parse_retry_after(&header(" 0 ")), Some(0.0));
        assert_eq!(parse_retry_after(&header("7")), Some(7.0));
        assert_eq!(
            parse_retry_after(&header("Wed, 21 Oct 2015 07:28:00 GMT")),
            None
        );
        assert_eq!(parse_retry_after(&header("1e5")), None);
        assert_eq!(parse_retry_after(&header("-1")), None);
        assert_eq!(parse_retry_after(&header(&"9".repeat(400))), None);
        assert_eq!(parse_retry_after(&header("\u{FFFD}")), None);
        assert_eq!(
            parse_retry_after(&[
                ("Retry-After".to_owned(), "2.5".to_owned()),
                ("retry-after".to_owned(), "2.5".to_owned()),
            ]),
            Some(2.5)
        );
        assert_eq!(
            parse_retry_after(&[
                ("Retry-After".to_owned(), "2.5".to_owned()),
                ("retry-after".to_owned(), "3.0".to_owned()),
            ]),
            None
        );
    }

    #[test]
    fn strict_json_writer_preserves_order_and_exact_numbers() -> Result<()> {
        let parsed = parse_json_str(
            r#"{"z":9999999999999999999999999999999999999999,"a":[true,false,null,1.50,"hi"]}"#,
            FloatMode::Finite,
        )
        .map_err(|_| CamlockError::new(ErrorCode::InvalidRequest))?;
        let mut out = Vec::new();
        write_strict_json(&parsed, &mut out)?;
        assert_eq!(
            String::from_utf8(out).map_err(|_| CamlockError::new(ErrorCode::InvalidRequest))?,
            r#"{"z":9999999999999999999999999999999999999999,"a":[true,false,null,1.50,"hi"]}"#
        );
        Ok(())
    }

    #[test]
    fn decode_response_enforces_status_and_body_error_rules() {
        let non_2xx_timeout = HttpResponse {
            status_code: 429,
            headers: vec![("Retry-After".to_owned(), "2".to_owned())],
            body: HttpBody::Error(TransportError::Timeout),
        };
        assert_eq!(
            decode_response(&non_2xx_timeout, false, FloatMode::Finite, None)
                .err()
                .map(|e| (e.code(), e.status_code(), e.retry_after())),
            Some((ErrorCode::RateLimited, Some(429), Some(2.0)))
        );

        let ok_timeout = HttpResponse {
            status_code: 200,
            headers: Vec::new(),
            body: HttpBody::Error(TransportError::Timeout),
        };
        assert_eq!(
            decode_response(&ok_timeout, false, FloatMode::Finite, None)
                .err()
                .map(|e| (e.code(), e.status_code())),
            Some((ErrorCode::Timeout, Some(200)))
        );

        let invalid_status = HttpResponse {
            status_code: 99,
            headers: Vec::new(),
            body: HttpBody::Bytes(b"{}".to_vec()),
        };
        assert_eq!(
            decode_response(&invalid_status, false, FloatMode::Finite, None)
                .err()
                .map(|e| (e.code(), e.status_code())),
            Some((ErrorCode::InvalidResponse, None))
        );

        let unauth_401 = HttpResponse {
            status_code: 401,
            headers: Vec::new(),
            body: HttpBody::Bytes(b"{}".to_vec()),
        };
        assert_eq!(
            decode_response(&unauth_401, true, FloatMode::Finite, None)
                .err()
                .map(|e| (e.code(), e.status_code())),
            Some((ErrorCode::ProviderError, Some(401)))
        );
    }
}
