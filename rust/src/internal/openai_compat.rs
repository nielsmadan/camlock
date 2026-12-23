use std::cmp::Ordering;

use base64::Engine as _;

use crate::contracts::{Completion, Message, Provider, RankedDocument, ReasoningEffort, Usage};
use crate::error::{CamlockError, ErrorCode, Result};
use crate::internal::decimal::validate_price_string;
use crate::internal::http::{
    ErrorMapper, ProviderResult, finite_f64, integer_i64, non_null, nonblank_str, parse_usage,
    write_json_field, write_json_key, write_strict_json,
};
use crate::internal::json::{StrictJsonObject, StrictJsonValue, to_serde_value};
use crate::internal::schema::{PreparedSchema, validate_structured_json};
use crate::internal::{is_blank, is_truthy};

#[derive(serde::Serialize)]
struct ReasoningPayload {
    effort: ReasoningEffort,
}

pub(crate) fn parse_price(value: Option<&StrictJsonValue>) -> Option<String> {
    validate_price_string(value?.as_str()?)
}

pub(crate) fn supports_structured_outputs_param(entry: &StrictJsonObject) -> bool {
    entry
        .get("supported_parameters")
        .and_then(StrictJsonValue::as_array)
        .is_some_and(|params| {
            params
                .iter()
                .any(|item| item.as_str() == Some("structured_outputs"))
        })
}

pub(crate) fn response_model(result: &StrictJsonObject, status: u16) -> Result<String> {
    nonblank_str(result.get("model"))
        .map(str::to_owned)
        .ok_or_else(|| CamlockError::with_status(ErrorCode::InvalidResponse, status))
}

pub(crate) fn completion_usage(result: &StrictJsonObject) -> Option<Usage> {
    parse_usage(result, "prompt_tokens", Some("completion_tokens"))
}

pub(crate) fn write_completion_fields(
    out: &mut Vec<u8>,
    first: &mut bool,
    model: &str,
    messages: &[Message],
    schema: Option<&PreparedSchema>,
    reasoning_effort: Option<ReasoningEffort>,
    max_tokens: Option<u64>,
) -> Result<()> {
    write_json_field(out, first, "model", model)?;
    write_json_field(out, first, "messages", messages)?;
    write_json_field(out, first, "stream", &false)?;
    if let Some(effort) = reasoning_effort {
        write_json_field(out, first, "reasoning", &ReasoningPayload { effort })?;
    }
    if let Some(cap) = max_tokens {
        write_json_field(out, first, "max_tokens", &cap)?;
    }
    if let Some(prepared) = schema {
        write_json_key(out, first, "response_format")?;
        out.push(b'{');
        let mut format_first = true;
        write_json_field(out, &mut format_first, "type", "json_schema")?;
        write_json_key(out, &mut format_first, "json_schema")?;
        out.push(b'{');
        let mut schema_first = true;
        write_json_field(out, &mut schema_first, "name", "camlock_response")?;
        write_json_field(out, &mut schema_first, "strict", &true)?;
        write_json_key(out, &mut schema_first, "schema")?;
        write_strict_json(prepared.wire(), out)?;
        out.push(b'}');
        out.push(b'}');
    }
    Ok(())
}

pub(crate) fn completion_fields(
    result: &StrictJsonObject,
    status: u16,
    error_mapper: ErrorMapper,
) -> Result<(String, String)> {
    let Some(choices) = result.get("choices").and_then(StrictJsonValue::as_array) else {
        return Err(CamlockError::with_status(
            ErrorCode::InvalidResponse,
            status,
        ));
    };
    let Some(first) = choices.first().and_then(StrictJsonValue::as_object) else {
        return Err(CamlockError::with_status(
            ErrorCode::InvalidResponse,
            status,
        ));
    };
    if !choices.iter().all(|item| item.as_object().is_some()) {
        return Err(CamlockError::with_status(
            ErrorCode::InvalidResponse,
            status,
        ));
    }
    for choice in choices {
        if let Some(object) = choice.as_object()
            && let Some(details) = non_null(object.get("error"))
        {
            return Err(error_mapper(status, Some(details), None));
        }
    }

    let finish = first.get("finish_reason");
    let finish_str = finish.and_then(StrictJsonValue::as_str);
    let message = first.get("message").and_then(StrictJsonValue::as_object);
    if finish_str == Some("error") {
        return Err(CamlockError::with_status(ErrorCode::ProviderError, status));
    }
    if finish_str == Some("content_filter")
        || message
            .and_then(|msg| msg.get("refusal"))
            .is_some_and(is_truthy)
    {
        return Err(CamlockError::with_status(
            ErrorCode::ContentFiltered,
            status,
        ));
    }
    if non_null(finish).is_some() && finish_str.is_none() {
        return Err(CamlockError::with_status(
            ErrorCode::InvalidResponse,
            status,
        ));
    }
    if finish_str != Some("stop") {
        return Err(CamlockError::with_status(
            ErrorCode::IncompleteResponse,
            status,
        ));
    }

    let model = response_model(result, status)?;
    let Some(msg) = message else {
        return Err(CamlockError::with_status(
            ErrorCode::InvalidResponse,
            status,
        ));
    };
    let content = msg.get("content");
    let text = content.and_then(StrictJsonValue::as_str);
    if non_null(content).is_some() && text.is_none() {
        return Err(CamlockError::with_status(
            ErrorCode::InvalidResponse,
            status,
        ));
    }
    let Some(text) = text else {
        return Err(CamlockError::with_status(
            ErrorCode::IncompleteResponse,
            status,
        ));
    };
    if is_blank(text)
        || msg.get("tool_calls").is_some_and(is_truthy)
        || msg.get("function_call").is_some_and(is_truthy)
    {
        return Err(CamlockError::with_status(
            ErrorCode::IncompleteResponse,
            status,
        ));
    }
    Ok((model, text.to_owned()))
}

pub(crate) fn strict_object_to_map(
    object: StrictJsonObject,
    status_code: Option<u16>,
) -> Result<serde_json::Map<String, serde_json::Value>> {
    let value = to_serde_value(&StrictJsonValue::Object(object))
        .map_err(|err| CamlockError::with_http(err.code(), status_code, None))?;
    match value {
        serde_json::Value::Object(map) => Ok(map),
        _ => Err(CamlockError::with_http(
            ErrorCode::InvalidStructuredOutput,
            status_code,
            None,
        )),
    }
}

pub(crate) fn finish_completion(
    provider: Provider,
    result: &ProviderResult,
    schema: Option<&PreparedSchema>,
    error_mapper: ErrorMapper,
) -> Result<Completion> {
    let (model, text) = completion_fields(&result.object, result.status, error_mapper)?;
    let parsed = match schema {
        Some(prepared) => {
            let object = validate_structured_json(&text, prepared, Some(result.status))?;
            Some(strict_object_to_map(object, Some(result.status))?)
        }
        None => None,
    };
    Ok(Completion {
        provider,
        model,
        text,
        parsed,
        usage: completion_usage(&result.object),
    })
}

pub(crate) fn parse_embedding_vectors(
    value: Option<&StrictJsonValue>,
    count: usize,
    dimensions: Option<u32>,
    status: u16,
) -> Result<Vec<Vec<f64>>> {
    let invalid = || CamlockError::with_status(ErrorCode::InvalidResponse, status);
    let data = value
        .and_then(StrictJsonValue::as_array)
        .ok_or_else(invalid)?;
    if data.len() != count || count == 0 {
        return Err(invalid());
    }
    let mut items = Vec::with_capacity(count);
    for entry in data {
        items.push(entry.as_object().ok_or_else(invalid)?);
    }
    let indexed_count = items
        .iter()
        .filter(|item| item.contains_key("index"))
        .count();
    let ordered: Vec<&StrictJsonObject> = if indexed_count == 0 {
        items
    } else {
        if indexed_count != count {
            return Err(invalid());
        }
        let mut slots: Vec<Option<&StrictJsonObject>> = vec![None; count];
        for item in items {
            let raw_index = integer_i64(item.get("index")).ok_or_else(invalid)?;
            let index = usize::try_from(raw_index).map_err(|_| invalid())?;
            let slot = slots.get_mut(index).ok_or_else(invalid)?;
            if slot.is_some() {
                return Err(invalid());
            }
            *slot = Some(item);
        }
        slots
            .into_iter()
            .collect::<Option<Vec<_>>>()
            .ok_or_else(invalid)?
    };

    let mut vectors = Vec::with_capacity(count);
    for item in ordered {
        vectors.push(parse_vector(item.get("embedding"), status)?);
    }
    let length = vectors.first().map_or(0, Vec::len);
    if length == 0
        || vectors.iter().any(|vec| vec.len() != length)
        || dimensions.is_some_and(|expected| usize::try_from(expected).ok() != Some(length))
    {
        return Err(invalid());
    }
    Ok(vectors)
}

pub(crate) fn parse_vector(value: Option<&StrictJsonValue>, status: u16) -> Result<Vec<f64>> {
    let invalid = || CamlockError::with_status(ErrorCode::InvalidResponse, status);
    let numbers = match value {
        Some(StrictJsonValue::String(encoded)) => {
            let raw = base64::engine::general_purpose::STANDARD
                .decode(encoded.as_bytes())
                .map_err(|_| invalid())?;
            if raw.is_empty() || !raw.len().is_multiple_of(4) {
                return Err(invalid());
            }
            let (chunks, remainder) = raw.as_chunks::<4>();
            if !remainder.is_empty() {
                return Err(invalid());
            }
            let mut decoded = Vec::with_capacity(chunks.len());
            for &chunk in chunks {
                let value = f64::from(f32::from_le_bytes(chunk));
                if !value.is_finite() {
                    return Err(invalid());
                }
                decoded.push(value);
            }
            decoded
        }
        Some(StrictJsonValue::Array(items)) => {
            let mut decoded = Vec::with_capacity(items.len());
            for item in items {
                decoded.push(finite_f64(Some(item)).ok_or_else(invalid)?);
            }
            decoded
        }
        _ => return Err(invalid()),
    };
    if numbers.is_empty() {
        return Err(invalid());
    }
    Ok(numbers)
}

pub(crate) fn parse_ranked_documents(
    value: Option<&StrictJsonValue>,
    count: usize,
    limit: usize,
    status: u16,
) -> Result<Vec<RankedDocument>> {
    let invalid = || CamlockError::with_status(ErrorCode::InvalidResponse, status);
    let results = value
        .and_then(StrictJsonValue::as_array)
        .ok_or_else(invalid)?;
    if results.is_empty() || results.len() > limit {
        return Err(invalid());
    }
    let mut seen = vec![false; count];
    let mut ranked = Vec::with_capacity(results.len());
    for item in results {
        let object = item.as_object().ok_or_else(invalid)?;
        let raw_index = integer_i64(object.get("index")).ok_or_else(invalid)?;
        let index = usize::try_from(raw_index).map_err(|_| invalid())?;
        let slot = seen.get_mut(index).ok_or_else(invalid)?;
        if *slot {
            return Err(invalid());
        }
        *slot = true;
        let relevance_score = finite_f64(object.get("relevance_score")).ok_or_else(invalid)?;
        ranked.push(RankedDocument {
            index,
            relevance_score,
        });
    }
    ranked.sort_by(|left, right| {
        right
            .relevance_score
            .partial_cmp(&left.relevance_score)
            .unwrap_or(Ordering::Equal)
    });
    Ok(ranked)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::internal::json::{FloatMode, parse_json_str};

    #[test]
    fn base64_vector_decoding_is_strict_and_little_endian() -> Result<()> {
        let mut bytes = Vec::new();
        bytes.extend_from_slice(&1.5_f32.to_le_bytes());
        bytes.extend_from_slice(&(-0.25_f32).to_le_bytes());
        let encoded = base64::engine::general_purpose::STANDARD.encode(&bytes);
        let vec = parse_vector(Some(&StrictJsonValue::String(encoded)), 200)?;
        assert_eq!(vec, vec![1.5, -0.25]);

        let nan_bytes = f32::NAN.to_le_bytes();
        let nan_encoded = base64::engine::general_purpose::STANDARD.encode(nan_bytes);
        assert_eq!(
            parse_vector(Some(&StrictJsonValue::String(nan_encoded)), 200)
                .err()
                .map(|e| (e.code(), e.status_code())),
            Some((ErrorCode::InvalidResponse, Some(200)))
        );

        for invalid in ["", "AA==", "AAAA ", "AAB=", " AAAA", "AB==", "===="] {
            assert_eq!(
                parse_vector(Some(&StrictJsonValue::String(invalid.to_owned())), 200)
                    .err()
                    .map(|e| e.code()),
                Some(ErrorCode::InvalidResponse),
                "expected InvalidResponse for base64 {invalid:?}"
            );
        }
        Ok(())
    }

    #[test]
    fn rerank_tie_order_preserves_provider_order_including_signed_zero() -> Result<()> {
        let parsed = parse_json_str(
            r#"[{"index":2,"relevance_score":-0.0},{"index":0,"relevance_score":0.0},{"index":1,"relevance_score":1.0},{"index":3,"relevance_score":0.0}]"#,
            FloatMode::Finite,
        )
        .map_err(|_| CamlockError::new(ErrorCode::InvalidResponse))?;
        let ranked = parse_ranked_documents(Some(&parsed), 4, 4, 200)?;
        assert_eq!(
            ranked.iter().map(|doc| doc.index).collect::<Vec<_>>(),
            vec![1, 2, 0, 3]
        );
        Ok(())
    }
}
