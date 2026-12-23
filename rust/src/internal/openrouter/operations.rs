use std::collections::BTreeMap;
use std::time::Duration;

use crate::contracts::{
    Choice, ChoiceOption, Completion, Decision, Embeddings, KeyLimitStatus, KeyStatus, Message,
    OptionProbability, Privacy, Provider, Ranking, ReasoningEffort,
};
use crate::error::{CamlockError, ErrorCode, Result};
use crate::internal::http::{
    KEY_TIMEOUT, ProviderCall, RequestSpec, finite_f64, nonblank_str, nonnegative_f64, parse_usage,
    write_json_field, write_json_key,
};
use crate::internal::json::{FloatMode, StrictJsonObject, StrictJsonValue};
use crate::internal::openai_compat::{
    finish_completion, parse_embedding_vectors, parse_ranked_documents, response_model,
    write_completion_fields,
};
use crate::internal::schema::PreparedSchema;
use crate::transport::{HttpMethod, HttpTransport};

use super::{build_routing, provider_error, send_request};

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
    Ok(KeyStatus::KeyLimit(KeyLimitStatus {
        provider: Provider::OpenRouter,
        limit: nonnegative_f64(data.get("limit")),
        remaining,
        limit_reset: nonblank_str(data.get("limit_reset")).map(str::to_owned),
        usage: nonnegative_f64(data.get("usage")),
        expires_at: nonblank_str(data.get("expires_at")).map(str::to_owned),
    }))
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
    write_completion_fields(
        out,
        &mut first,
        model,
        messages,
        schema,
        reasoning_effort,
        max_tokens,
    )?;
    if let Some(privacy_level) = privacy
        && let Some(routing) = build_routing(privacy_level, schema.is_some())
    {
        write_json_field(out, &mut first, "provider", &routing)?;
    }
    out.push(b'}');
    Ok(())
}

pub(crate) fn complete(
    transport: &dyn HttpTransport,
    call: &ProviderCall<'_>,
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
    finish_completion(Provider::OpenRouter, &result, schema, provider_error)
}

pub(crate) fn decide(
    transport: &dyn HttpTransport,
    call: &ProviderCall<'_>,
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
    call: &ProviderCall<'_>,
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
    call: &ProviderCall<'_>,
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

pub(crate) fn rerank(
    transport: &dyn HttpTransport,
    call: &ProviderCall<'_>,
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
