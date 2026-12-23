use std::collections::HashSet;
use std::time::Duration;

use crate::contracts::{
    BatchCounts, BatchJob, BatchResult, BatchResultsPage, BatchStatus, Completion, Message,
    Privacy, Provider, ReasoningEffort,
};
use crate::error::{CamlockError, ErrorCode, Result};
use crate::internal::http::{
    ProviderCall, ProviderResult, RequestSpec, integer_i64, non_null, nonblank_str,
    nonnegative_u64, status_error, write_json_field, write_json_key,
};
use crate::internal::is_blank;
use crate::internal::json::{StrictJsonObject, StrictJsonValue};
use crate::internal::openai_compat::{completion_fields, completion_usage, strict_object_to_map};
use crate::internal::schema::{BatchSchemaValidator, PreparedSchema};
use crate::transport::{HttpMethod, HttpTransport};

use super::operations::write_completion_body;
use super::{provider_error, provider_error_type, send_request};

pub(crate) struct BatchItem<'a> {
    pub(crate) id: &'a str,
    pub(crate) messages: &'a [Message],
    pub(crate) reasoning_effort: Option<ReasoningEffort>,
    pub(crate) max_output_tokens: Option<u64>,
}

const fn submit_remap(status: u16) -> Option<ErrorCode> {
    match status {
        413 => Some(ErrorCode::InvalidRequest),
        _ => None,
    }
}

const fn status_remap(status: u16) -> Option<ErrorCode> {
    match status {
        404 => Some(ErrorCode::BatchNotFound),
        410 => Some(ErrorCode::BatchExpired),
        _ => None,
    }
}

const fn results_remap(status: u16) -> Option<ErrorCode> {
    match status {
        404 => Some(ErrorCode::BatchNotFound),
        409 => Some(ErrorCode::BatchNotReady),
        410 => Some(ErrorCode::BatchExpired),
        413 => Some(ErrorCode::InvalidResponse),
        _ => None,
    }
}

const fn cancel_remap(status: u16) -> Option<ErrorCode> {
    match status {
        404 => Some(ErrorCode::BatchNotFound),
        409 => Some(ErrorCode::InvalidRequest),
        _ => None,
    }
}

const fn delete_remap(status: u16) -> Option<ErrorCode> {
    match status {
        404 => Some(ErrorCode::BatchNotFound),
        409 => Some(ErrorCode::BatchNotReady),
        _ => None,
    }
}

fn batch_item_error_type(name: &str) -> Option<ErrorCode> {
    if let Some(code) = provider_error_type(name) {
        return Some(code);
    }
    match name {
        "context_length_exceeded"
        | "max_tokens_exceeded"
        | "token_limit_exceeded"
        | "string_too_long"
        | "invalid_prompt"
        | "payload_too_large"
        | "unprocessable"
        | "invalid_image"
        | "image_too_large"
        | "image_too_small"
        | "unsupported_image_format"
        | "image_not_found"
        | "image_download_failed"
        | "precondition_failed"
        | "not_found" => Some(ErrorCode::InvalidRequest),
        _ => None,
    }
}

fn batch_status_from_str(name: &str) -> Option<BatchStatus> {
    match name {
        "validating" => Some(BatchStatus::Pending),
        "in_progress" | "finalizing" => Some(BatchStatus::InProgress),
        "cancelling" => Some(BatchStatus::Cancelling),
        "completed" => Some(BatchStatus::Completed),
        "failed" => Some(BatchStatus::Failed),
        "expired" => Some(BatchStatus::Expired),
        "cancelled" => Some(BatchStatus::Cancelled),
        _ => None,
    }
}

pub(crate) const fn validate_batch_privacy(privacy: Privacy) -> Result<()> {
    match privacy {
        Privacy::Zdr => Err(CamlockError::new(ErrorCode::PrivacyUnavailable)),
        Privacy::Standard | Privacy::NoTraining => Ok(()),
    }
}

pub(crate) fn validate_batch_id(batch_id: &str) -> Result<()> {
    if is_blank(batch_id) || batch_id.contains('/') || batch_id == "." || batch_id == ".." {
        return Err(CamlockError::new(ErrorCode::InvalidRequest));
    }
    Ok(())
}

fn is_non_batch_error(result: &StrictJsonObject) -> bool {
    if result.get("id").and_then(StrictJsonValue::as_str).is_some()
        && result.get("status").and_then(StrictJsonValue::as_str) == Some("failed")
    {
        return false;
    }
    non_null(result.get("error")).is_some()
}

fn encode_submit_batch_payload(
    model: &str,
    items: &[BatchItem<'_>],
    schema: Option<&PreparedSchema>,
) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    out.push(b'{');
    let mut first = true;
    write_json_field(&mut out, &mut first, "endpoint", "/v1/chat/completions")?;
    write_json_field(&mut out, &mut first, "model", model)?;
    write_json_key(&mut out, &mut first, "requests")?;
    out.push(b'[');
    for (index, item) in items.iter().enumerate() {
        if index > 0 {
            out.push(b',');
        }
        out.push(b'{');
        let mut entry_first = true;
        write_json_field(&mut out, &mut entry_first, "custom_id", item.id)?;
        write_json_key(&mut out, &mut entry_first, "body")?;
        write_completion_body(
            &mut out,
            model,
            item.messages,
            schema,
            item.reasoning_effort,
            item.max_output_tokens,
            None,
        )?;
        out.push(b'}');
    }
    out.push(b']');
    out.push(b'}');
    Ok(out)
}

fn batch_request(
    transport: &dyn HttpTransport,
    api_key: &str,
    spec: RequestSpec<'_>,
    remap: fn(u16) -> Option<ErrorCode>,
) -> Result<ProviderResult> {
    match send_request(transport, Some(api_key), spec) {
        Ok(ok) => Ok(ok),
        Err(err) => {
            if let Some(code) = err.status_code().and_then(remap) {
                return Err(CamlockError::with_http(
                    code,
                    err.status_code(),
                    err.retry_after(),
                ));
            }
            Err(err)
        }
    }
}

pub(crate) fn submit_batch(
    transport: &dyn HttpTransport,
    call: &ProviderCall<'_>,
    items: &[BatchItem<'_>],
    schema: Option<&PreparedSchema>,
) -> Result<BatchJob> {
    validate_batch_privacy(call.privacy)?;
    let payload = encode_submit_batch_payload(call.model, items, schema)?;
    let mut spec = RequestSpec::new(HttpMethod::Post, "v1/batches", call.timeout);
    spec.payload = Some(payload);
    spec.is_embedded_error = Some(is_non_batch_error);
    let result = batch_request(transport, call.api_key, spec, submit_remap)?;
    parse_batch_job(&result.object, result.status)
}

pub(crate) fn batch_status(
    transport: &dyn HttpTransport,
    api_key: &str,
    batch_id: &str,
    timeout: Duration,
) -> Result<BatchJob> {
    let path = format!("v1/batches/{batch_id}");
    let mut spec = RequestSpec::new(HttpMethod::Get, &path, timeout);
    spec.is_embedded_error = Some(is_non_batch_error);
    let result = batch_request(transport, api_key, spec, status_remap)?;
    parse_batch_job(&result.object, result.status)
}

pub(crate) fn cancel_batch(
    transport: &dyn HttpTransport,
    api_key: &str,
    batch_id: &str,
    timeout: Duration,
) -> Result<BatchJob> {
    let path = format!("v1/batches/{batch_id}/cancel");
    let mut spec = RequestSpec::new(HttpMethod::Post, &path, timeout);
    spec.is_embedded_error = Some(is_non_batch_error);
    let result = batch_request(transport, api_key, spec, cancel_remap)?;
    parse_batch_job(&result.object, result.status)
}

pub(crate) fn delete_batch(
    transport: &dyn HttpTransport,
    api_key: &str,
    batch_id: &str,
    timeout: Duration,
) -> Result<()> {
    let path = format!("v1/batches/{batch_id}");
    let result = batch_request(
        transport,
        api_key,
        RequestSpec::new(HttpMethod::Delete, &path, timeout),
        delete_remap,
    )?;
    if nonblank_str(result.object.get("id")).is_none() {
        return Err(CamlockError::with_status(
            ErrorCode::InvalidResponse,
            result.status,
        ));
    }
    Ok(())
}

pub(crate) fn batch_results(
    transport: &dyn HttpTransport,
    api_key: &str,
    batch_id: &str,
    schema: Option<&PreparedSchema>,
    timeout: Duration,
    cursor: Option<&str>,
    limit: Option<u32>,
) -> Result<BatchResultsPage> {
    let limit_text = limit.map(|value| value.to_string());
    let mut query = Vec::new();
    if let Some(cursor_val) = cursor {
        query.push(("cursor", cursor_val));
    }
    if let Some(limit_str) = limit_text.as_deref() {
        query.push(("limit", limit_str));
    }
    let path = format!("v1/batches/{batch_id}/results");
    let mut spec = RequestSpec::new(HttpMethod::Get, &path, timeout);
    spec.query = &query;
    let result = batch_request(transport, api_key, spec, results_remap)?;
    let status = result.status;
    let envelope = parse_results_envelope(&result.object, limit, status)?;
    let mut results = Vec::with_capacity(envelope.entries.len());
    if let Some(prepared) = schema {
        let mut validator = BatchSchemaValidator::new(prepared.clone(), timeout);
        for (item, custom_id) in envelope.entries {
            validator.check_budget(Some(status))?;
            results.push(parse_batch_result_item(
                item,
                custom_id,
                Some(&mut validator),
            )?);
        }
        validator.check_budget(Some(status))?;
    } else {
        for (item, custom_id) in envelope.entries {
            results.push(parse_batch_result_item(item, custom_id, None)?);
        }
    }
    Ok(BatchResultsPage {
        provider: Provider::OpenRouter,
        batch_id: batch_id.to_owned(),
        results,
        has_more: envelope.has_more,
        next_cursor: envelope.next_cursor,
    })
}

fn parse_batch_counts(value: Option<&StrictJsonValue>) -> Option<BatchCounts> {
    let counts = value?.as_object()?;
    Some(BatchCounts {
        total: nonnegative_u64(counts.get("total"))?,
        completed: nonnegative_u64(counts.get("completed"))?,
        failed: nonnegative_u64(counts.get("failed"))?,
    })
}

fn parse_batch_job(result: &StrictJsonObject, status: u16) -> Result<BatchJob> {
    let invalid = || CamlockError::with_status(ErrorCode::InvalidResponse, status);
    let id = nonblank_str(result.get("id")).ok_or_else(invalid)?;
    let batch_status = result
        .get("status")
        .and_then(StrictJsonValue::as_str)
        .and_then(batch_status_from_str)
        .ok_or_else(invalid)?;
    Ok(BatchJob {
        provider: Provider::OpenRouter,
        id: id.to_owned(),
        status: batch_status,
        model: nonblank_str(result.get("model")).map(str::to_owned),
        counts: parse_batch_counts(result.get("request_counts")),
        created_at: nonnegative_u64(result.get("created_at")),
        expires_at: nonnegative_u64(result.get("expires_at")),
        finalized_at: nonnegative_u64(result.get("finalized_at")),
        usage: completion_usage(result),
    })
}

struct ResultsEnvelope<'a> {
    entries: Vec<(&'a StrictJsonObject, &'a str)>,
    has_more: bool,
    next_cursor: Option<String>,
}

fn parse_results_envelope(
    result: &StrictJsonObject,
    limit: Option<u32>,
    status: u16,
) -> Result<ResultsEnvelope<'_>> {
    let invalid = || CamlockError::with_status(ErrorCode::InvalidResponse, status);
    let data = result
        .get("data")
        .and_then(StrictJsonValue::as_array)
        .ok_or_else(invalid)?;
    if limit.is_some_and(|cap| data.len() > cap as usize) {
        return Err(invalid());
    }
    let has_more = result
        .get("has_more")
        .and_then(StrictJsonValue::as_bool)
        .ok_or_else(invalid)?;
    let next_cursor = match non_null(result.get("next_cursor")) {
        Some(raw) => Some(nonblank_str(Some(raw)).ok_or_else(invalid)?.to_owned()),
        None => None,
    };
    if has_more && next_cursor.is_none() {
        return Err(invalid());
    }
    let mut seen = HashSet::with_capacity(data.len());
    let mut entries = Vec::with_capacity(data.len());
    for item in data {
        let object = item.as_object().ok_or_else(invalid)?;
        let custom_id = nonblank_str(object.get("custom_id")).ok_or_else(invalid)?;
        if !seen.insert(custom_id) {
            return Err(invalid());
        }
        entries.push((object, custom_id));
    }
    Ok(ResultsEnvelope {
        entries,
        has_more,
        next_cursor,
    })
}

fn batch_item_error(error: &StrictJsonValue) -> ErrorCode {
    let Some(details) = error.as_object() else {
        return ErrorCode::InvalidResponse;
    };
    if let Some(code) = details
        .get("error_type")
        .and_then(StrictJsonValue::as_str)
        .and_then(batch_item_error_type)
    {
        return code;
    }
    if let Some(code) = details
        .get("metadata")
        .and_then(StrictJsonValue::as_object)
        .and_then(|meta| meta.get("error_type"))
        .and_then(StrictJsonValue::as_str)
        .and_then(batch_item_error_type)
    {
        return code;
    }
    if let Some(code) = integer_i64(details.get("code"))
        .and_then(|raw| u16::try_from(raw).ok())
        .and_then(status_error)
    {
        return code;
    }
    if details.get("type").and_then(StrictJsonValue::as_str) == Some("invalid_request_error") {
        return ErrorCode::InvalidRequest;
    }
    ErrorCode::ProviderError
}

fn batch_item_error_result(
    custom_id: &str,
    error: ErrorCode,
    status_code: Option<u16>,
) -> BatchResult {
    BatchResult {
        id: custom_id.to_owned(),
        completion: None,
        error: Some(error),
        status_code,
    }
}

fn parse_batch_item_completion(
    body_obj: &StrictJsonObject,
    custom_id: &str,
    status: u16,
    mut validator: Option<&mut BatchSchemaValidator>,
) -> Result<BatchResult> {
    let outcome = (|| -> Result<Completion> {
        let (model, text) = completion_fields(body_obj, status, provider_error)?;
        let parsed = match validator.as_deref_mut() {
            Some(batch_validator) => {
                let object = batch_validator.validate(&text, Some(status))?;
                Some(strict_object_to_map(object, Some(status))?)
            }
            None => None,
        };
        Ok(Completion {
            provider: Provider::OpenRouter,
            model,
            text,
            parsed,
            usage: completion_usage(body_obj),
        })
    })();
    match outcome {
        Ok(completion) => Ok(BatchResult {
            id: custom_id.to_owned(),
            completion: Some(completion),
            error: None,
            status_code: Some(status),
        }),
        Err(err) => {
            let budget_exhausted = validator
                .as_deref()
                .is_some_and(BatchSchemaValidator::budget_exhausted);
            if err.code() == ErrorCode::ValidationUnavailable
                || (err.code() == ErrorCode::Timeout && budget_exhausted)
            {
                return Err(err);
            }
            Ok(batch_item_error_result(custom_id, err.code(), Some(status)))
        }
    }
}

fn parse_batch_result_item(
    item: &StrictJsonObject,
    custom_id: &str,
    validator: Option<&mut BatchSchemaValidator>,
) -> Result<BatchResult> {
    let response = non_null(item.get("response"));
    let error = non_null(item.get("error"));
    if response.is_none() == error.is_none() {
        return Ok(batch_item_error_result(
            custom_id,
            ErrorCode::InvalidResponse,
            None,
        ));
    }
    if let Some(item_error) = error {
        return Ok(batch_item_error_result(
            custom_id,
            batch_item_error(item_error),
            None,
        ));
    }
    let Some(item_response) = response.and_then(StrictJsonValue::as_object) else {
        return Ok(batch_item_error_result(
            custom_id,
            ErrorCode::InvalidResponse,
            None,
        ));
    };
    let Some(status) = integer_i64(item_response.get("status_code"))
        .and_then(|raw| u16::try_from(raw).ok())
        .filter(|code| (100..=599).contains(code))
    else {
        return Ok(batch_item_error_result(
            custom_id,
            ErrorCode::InvalidResponse,
            None,
        ));
    };
    let body = item_response.get("body");
    if !(200..300).contains(&status) {
        let details = body
            .and_then(StrictJsonValue::as_object)
            .and_then(|obj| obj.get("error"));
        return Ok(batch_item_error_result(
            custom_id,
            provider_error(status, details, None).code(),
            Some(status),
        ));
    }
    let Some(body_obj) = body.and_then(StrictJsonValue::as_object) else {
        return Ok(batch_item_error_result(
            custom_id,
            ErrorCode::InvalidResponse,
            Some(status),
        ));
    };
    if let Some(body_error) = non_null(body_obj.get("error")) {
        return Ok(batch_item_error_result(
            custom_id,
            provider_error(status, Some(body_error), None).code(),
            Some(status),
        ));
    }
    parse_batch_item_completion(body_obj, custom_id, status, validator)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::internal::json::{FloatMode, parse_json_object_str};

    #[test]
    fn batch_payload_serializes_exact_key_order_without_provider() -> Result<()> {
        let messages = [Message::user("hello")];
        let items = [BatchItem {
            id: "item-1",
            messages: &messages,
            reasoning_effort: Some(ReasoningEffort::Low),
            max_output_tokens: Some(128),
        }];
        let bytes = encode_submit_batch_payload("openai/gpt-5.6-luna", &items, None)?;
        let text =
            String::from_utf8(bytes).map_err(|_| CamlockError::new(ErrorCode::InvalidRequest))?;
        assert_eq!(
            text,
            r#"{"endpoint":"/v1/chat/completions","model":"openai/gpt-5.6-luna","requests":[{"custom_id":"item-1","body":{"model":"openai/gpt-5.6-luna","messages":[{"role":"user","content":"hello"}],"stream":false,"reasoning":{"effort":"low"},"max_tokens":128}}]}"#
        );
        let parsed = parse_json_object_str(&text, FloatMode::Finite)
            .map_err(|_| CamlockError::new(ErrorCode::InvalidRequest))?;
        let keys: Vec<&str> = parsed.iter().map(|(key, _)| key).collect();
        assert_eq!(keys, vec!["endpoint", "model", "requests"]);
        Ok(())
    }

    #[test]
    fn is_non_batch_error_accepts_failed_batch_with_string_id() -> Result<()> {
        let failed = parse_json_object_str(
            r#"{"id":" ","status":"failed","error":{"message":"boom"}}"#,
            FloatMode::Finite,
        )
        .map_err(|_| CamlockError::new(ErrorCode::InvalidResponse))?;
        assert!(!is_non_batch_error(&failed));

        let completed_with_error = parse_json_object_str(
            r#"{"id":"batch_1","status":"completed","error":{"code":429}}"#,
            FloatMode::Finite,
        )
        .map_err(|_| CamlockError::new(ErrorCode::InvalidResponse))?;
        assert!(is_non_batch_error(&completed_with_error));
        Ok(())
    }
}
