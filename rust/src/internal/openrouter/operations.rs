use std::cmp::Ordering;
use std::collections::BTreeMap;
use std::time::Duration;

use base64::Engine as _;

use crate::contracts::{
    Choice, ChoiceOption, Completion, Decision, Embeddings, KeyStatus, Message, OptionProbability,
    Privacy, Provider, RankedDocument, Ranking, ReasoningEffort,
};
use crate::error::{CamlockError, ErrorCode, Result};
use crate::internal::is_truthy;
use crate::internal::json::{FloatMode, StrictJsonObject, StrictJsonValue, to_serde_value};
use crate::internal::schema::{PreparedSchema, validate_structured_json};
use crate::transport::{HttpMethod, HttpTransport};

use super::{
    KEY_TIMEOUT, OpenRouterCall, RequestSpec, build_routing, completion_usage, finite_f64,
    integer_i64, non_null, nonblank_str, nonnegative_f64, parse_usage, provider_error,
    response_model, send_request, write_json_field, write_json_key, write_strict_json,
};

#[derive(serde::Serialize)]
struct ReasoningPayload {
    effort: ReasoningEffort,
}

#[derive(serde::Serialize)]
struct NoulQuestion<'a> {
    #[serde(rename = "type")]
    kind: &'static str,
    instructions: &'a str,
}

#[derive(serde::Serialize)]
struct DecidePayload<'a> {
    model: &'a str,
    state: &'a str,
    questions: BTreeMap<&'a str, NoulQuestion<'a>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    provider: Option<super::ProviderRouting>,
}

#[derive(serde::Serialize)]
struct EmbedPayload<'a> {
    model: &'a str,
    input: &'a [String],
    encoding_format: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    dimensions: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    input_type: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    provider: Option<super::ProviderRouting>,
}

#[derive(serde::Serialize)]
struct RerankPayload<'a> {
    model: &'a str,
    query: &'a str,
    documents: &'a [String],
    #[serde(skip_serializing_if = "Option::is_none")]
    top_n: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    provider: Option<super::ProviderRouting>,
}

pub(crate) fn verify_key(transport: &dyn HttpTransport, api_key: &str) -> Result<()> {
    let _ = regular_key_data(transport, api_key, KEY_TIMEOUT, FloatMode::Finite)?;
    Ok(())
}

pub(crate) fn key_status(transport: &dyn HttpTransport, api_key: &str) -> Result<KeyStatus> {
    let data = regular_key_data(transport, api_key, KEY_TIMEOUT, FloatMode::AllowOverflow)?;
    let unlimited = data.get("limit").is_some_and(StrictJsonValue::is_null);
    let remaining = if unlimited {
        None
    } else {
        finite_f64(data.get("limit_remaining")).map(|value| value.max(0.0))
    };
    Ok(KeyStatus {
        provider: Provider::OpenRouter,
        limit: nonnegative_f64(data.get("limit")),
        remaining,
        limit_reset: nonblank_str(data.get("limit_reset")).map(str::to_owned),
        usage: nonnegative_f64(data.get("usage")),
        expires_at: nonblank_str(data.get("expires_at")).map(str::to_owned),
    })
}

fn regular_key_data(
    transport: &dyn HttpTransport,
    api_key: &str,
    timeout: Duration,
    float_mode: FloatMode,
) -> Result<StrictJsonObject> {
    let mut spec = RequestSpec::new(HttpMethod::Get, "v1/key", timeout);
    spec.float_mode = float_mode;
    let result = send_request(transport, Some(api_key), spec)?;
    let Some(data) = result
        .object
        .get("data")
        .and_then(StrictJsonValue::as_object)
    else {
        return Err(CamlockError::with_status(
            ErrorCode::InvalidResponse,
            result.status,
        ));
    };
    match data
        .get("is_management_key")
        .and_then(StrictJsonValue::as_bool)
    {
        Some(true) => Err(CamlockError::with_status(
            ErrorCode::ManagementKey,
            result.status,
        )),
        Some(false) => Ok(data.clone()),
        None => Err(CamlockError::with_status(
            ErrorCode::InvalidResponse,
            result.status,
        )),
    }
}

pub(crate) fn write_completion_body(
    out: &mut Vec<u8>,
    model: &str,
    messages: &[Message],
    schema: Option<&PreparedSchema>,
    reasoning_effort: Option<ReasoningEffort>,
    max_tokens: Option<u64>,
    privacy: Option<Privacy>,
) -> Result<()> {
    out.push(b'{');
    let mut first = true;
    write_json_field(out, &mut first, "model", model)?;
    write_json_field(out, &mut first, "messages", messages)?;
    write_json_field(out, &mut first, "stream", &false)?;
    if let Some(effort) = reasoning_effort {
        write_json_field(out, &mut first, "reasoning", &ReasoningPayload { effort })?;
    }
    if let Some(cap) = max_tokens {
        write_json_field(out, &mut first, "max_tokens", &cap)?;
    }
    if let Some(prepared) = schema {
        write_json_key(out, &mut first, "response_format")?;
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
    if let Some(privacy_level) = privacy
        && let Some(routing) = build_routing(privacy_level, schema.is_some())
    {
        write_json_field(out, &mut first, "provider", &routing)?;
    }
    out.push(b'}');
    Ok(())
}

pub(crate) fn completion_fields(
    result: &StrictJsonObject,
    status: u16,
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
            return Err(provider_error(status, Some(details), None));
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
    if crate::internal::is_blank(text)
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

pub(crate) fn complete(
    transport: &dyn HttpTransport,
    call: &OpenRouterCall<'_>,
    messages: &[Message],
    schema: Option<&PreparedSchema>,
    reasoning_effort: Option<ReasoningEffort>,
    max_tokens: Option<u64>,
) -> Result<Completion> {
    let mut payload = Vec::new();
    write_completion_body(
        &mut payload,
        call.model,
        messages,
        schema,
        reasoning_effort,
        max_tokens,
        Some(call.privacy),
    )?;
    let mut spec = RequestSpec::new(HttpMethod::Post, "v1/chat/completions", call.timeout);
    spec.payload = Some(payload);
    let result = send_request(transport, Some(call.api_key), spec)?;
    let (model, text) = completion_fields(&result.object, result.status)?;
    let parsed = match schema {
        Some(prepared) => {
            let object = validate_structured_json(&text, prepared, Some(result.status))?;
            Some(strict_object_to_map(object, Some(result.status))?)
        }
        None => None,
    };
    Ok(Completion {
        provider: Provider::OpenRouter,
        model,
        text,
        parsed,
        usage: completion_usage(&result.object),
    })
}

pub(crate) fn decide(
    transport: &dyn HttpTransport,
    call: &OpenRouterCall<'_>,
    state: &str,
    questions: &BTreeMap<String, String>,
) -> Result<Decision> {
    let wire_questions: BTreeMap<&str, NoulQuestion<'_>> = questions
        .iter()
        .map(|(name, instructions)| {
            (
                name.as_str(),
                NoulQuestion {
                    kind: "noul",
                    instructions: instructions.as_str(),
                },
            )
        })
        .collect();
    let payload = serde_json::to_vec(&DecidePayload {
        model: call.model,
        state,
        questions: wire_questions,
        provider: build_routing(call.privacy, false),
    })
    .map_err(|_| CamlockError::new(ErrorCode::InvalidRequest))?;
    let mut spec = RequestSpec::new(HttpMethod::Post, "alpha/decisions", call.timeout);
    spec.payload = Some(payload);
    let result = send_request(transport, Some(call.api_key), spec)?;
    let model = response_model(&result.object, result.status)?;
    let answers = parse_decision_answers(result.object.get("answers"), questions, result.status)?;
    Ok(Decision {
        provider: Provider::OpenRouter,
        model,
        answers,
        usage: parse_usage(&result.object, "input_tokens", Some("output_tokens")),
    })
}

fn probability(value: Option<&StrictJsonValue>) -> Option<f64> {
    nonnegative_f64(value).filter(|&number| number <= 1.0)
}

fn parse_decision_answers(
    value: Option<&StrictJsonValue>,
    questions: &BTreeMap<String, String>,
    status: u16,
) -> Result<BTreeMap<String, f64>> {
    let Some(answers) = value.and_then(StrictJsonValue::as_object) else {
        return Err(CamlockError::with_status(
            ErrorCode::InvalidResponse,
            status,
        ));
    };
    if answers.len() != questions.len() || !questions.keys().all(|key| answers.contains_key(key)) {
        return Err(CamlockError::with_status(
            ErrorCode::InvalidResponse,
            status,
        ));
    }
    let mut out = BTreeMap::new();
    for (name, raw_answer) in answers.iter() {
        let Some(answer) = raw_answer.as_object() else {
            return Err(CamlockError::with_status(
                ErrorCode::InvalidResponse,
                status,
            ));
        };
        let answer_type = answer.get("type").and_then(StrictJsonValue::as_str);
        if answer_type == Some("refusal") {
            return Err(CamlockError::with_status(
                ErrorCode::ContentFiltered,
                status,
            ));
        }
        let Some(prob) = probability(answer.get("noul")) else {
            return Err(CamlockError::with_status(
                ErrorCode::InvalidResponse,
                status,
            ));
        };
        if answer_type != Some("noul") {
            return Err(CamlockError::with_status(
                ErrorCode::InvalidResponse,
                status,
            ));
        }
        out.insert(name.to_owned(), prob);
    }
    Ok(out)
}

pub(crate) fn choose(
    transport: &dyn HttpTransport,
    call: &OpenRouterCall<'_>,
    state: &str,
    instructions: &str,
    options: &[ChoiceOption],
) -> Result<Choice> {
    let mut payload = Vec::new();
    payload.push(b'{');
    let mut first = true;
    write_json_field(&mut payload, &mut first, "model", call.model)?;
    write_json_field(&mut payload, &mut first, "state", state)?;
    write_json_key(&mut payload, &mut first, "questions")?;
    payload.push(b'{');
    let mut q_first = true;
    write_json_key(&mut payload, &mut q_first, "choice")?;
    payload.push(b'{');
    let mut inner_first = true;
    write_json_field(&mut payload, &mut inner_first, "type", "choice")?;
    write_json_field(&mut payload, &mut inner_first, "instructions", instructions)?;
    write_json_key(&mut payload, &mut inner_first, "criteria")?;
    payload.push(b'{');
    let mut c_first = true;
    for option in options {
        write_json_field(
            &mut payload,
            &mut c_first,
            &option.name,
            &option.description,
        )?;
    }
    payload.push(b'}');
    payload.push(b'}');
    payload.push(b'}');
    if let Some(routing) = build_routing(call.privacy, false) {
        write_json_field(&mut payload, &mut first, "provider", &routing)?;
    }
    payload.push(b'}');

    let mut spec = RequestSpec::new(HttpMethod::Post, "alpha/decisions", call.timeout);
    spec.payload = Some(payload);
    let result = send_request(transport, Some(call.api_key), spec)?;
    let model = response_model(&result.object, result.status)?;
    let (winner, probabilities) =
        parse_choice_answer(result.object.get("answers"), options, result.status)?;
    Ok(Choice {
        provider: Provider::OpenRouter,
        model,
        winner,
        probabilities,
        usage: parse_usage(&result.object, "input_tokens", Some("output_tokens")),
    })
}

fn parse_choice_answer(
    value: Option<&StrictJsonValue>,
    options: &[ChoiceOption],
    status: u16,
) -> Result<(String, Vec<OptionProbability>)> {
    let invalid = || CamlockError::with_status(ErrorCode::InvalidResponse, status);
    let answers = value
        .and_then(StrictJsonValue::as_object)
        .ok_or_else(invalid)?;
    if answers.len() != 1 || !answers.contains_key("choice") {
        return Err(invalid());
    }
    let answer = answers
        .get("choice")
        .and_then(StrictJsonValue::as_object)
        .ok_or_else(invalid)?;
    let answer_type = answer.get("type").and_then(StrictJsonValue::as_str);
    if answer_type == Some("refusal") {
        return Err(CamlockError::with_status(
            ErrorCode::ContentFiltered,
            status,
        ));
    }
    let winner = answer
        .get("choice")
        .and_then(StrictJsonValue::as_str)
        .ok_or_else(invalid)?;
    let raw = answer
        .get("probabilities")
        .and_then(StrictJsonValue::as_object)
        .ok_or_else(invalid)?;
    if answer_type != Some("choice")
        || !options.iter().any(|option| option.name == winner)
        || raw.len() != options.len()
        || !options.iter().all(|option| raw.contains_key(&option.name))
    {
        return Err(invalid());
    }
    let mut probabilities = Vec::with_capacity(options.len());
    for option in options {
        let prob = probability(raw.get(&option.name)).ok_or_else(invalid)?;
        probabilities.push(OptionProbability {
            option: option.name.clone(),
            probability: prob,
        });
    }
    Ok((winner.to_owned(), probabilities))
}

pub(crate) fn embed(
    transport: &dyn HttpTransport,
    call: &OpenRouterCall<'_>,
    texts: &[String],
    dimensions: Option<u32>,
    input_type: Option<&str>,
) -> Result<Embeddings> {
    let payload = serde_json::to_vec(&EmbedPayload {
        model: call.model,
        input: texts,
        encoding_format: "base64",
        dimensions,
        input_type,
        provider: build_routing(call.privacy, false),
    })
    .map_err(|_| CamlockError::new(ErrorCode::InvalidRequest))?;
    let mut spec = RequestSpec::new(HttpMethod::Post, "v1/embeddings", call.timeout);
    spec.payload = Some(payload);
    let result = send_request(transport, Some(call.api_key), spec)?;
    let model = response_model(&result.object, result.status)?;
    let vectors = parse_embedding_vectors(
        result.object.get("data"),
        texts.len(),
        dimensions,
        result.status,
    )?;
    let dimensions_len = vectors.first().map_or(0, Vec::len);
    Ok(Embeddings {
        provider: Provider::OpenRouter,
        model,
        vectors,
        dimensions: dimensions_len,
        usage: parse_usage(&result.object, "prompt_tokens", None),
    })
}

fn parse_embedding_vectors(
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

fn parse_vector(value: Option<&StrictJsonValue>, status: u16) -> Result<Vec<f64>> {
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

pub(crate) fn rerank(
    transport: &dyn HttpTransport,
    call: &OpenRouterCall<'_>,
    query: &str,
    documents: &[String],
    top_n: Option<usize>,
) -> Result<Ranking> {
    let limit = top_n.map_or(documents.len(), |n| n.min(documents.len()));
    let payload = serde_json::to_vec(&RerankPayload {
        model: call.model,
        query,
        documents,
        top_n: top_n.map(|_| limit),
        provider: build_routing(call.privacy, false),
    })
    .map_err(|_| CamlockError::new(ErrorCode::InvalidRequest))?;
    let mut spec = RequestSpec::new(HttpMethod::Post, "v1/rerank", call.timeout);
    spec.payload = Some(payload);
    let result = send_request(transport, Some(call.api_key), spec)?;
    let model = response_model(&result.object, result.status)?;
    let results = parse_ranked_documents(
        result.object.get("results"),
        documents.len(),
        limit,
        result.status,
    )?;
    Ok(Ranking {
        provider: Provider::OpenRouter,
        model,
        results,
        usage: parse_usage(&result.object, "total_tokens", None),
    })
}

fn parse_ranked_documents(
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
    use crate::internal::json::parse_json_str;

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
