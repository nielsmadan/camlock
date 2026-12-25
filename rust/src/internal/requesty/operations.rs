use crate::contracts::{Completion, Embeddings, Message, Privacy, Provider, ReasoningEffort};
use crate::error::{CamlockError, ErrorCode, Result};
use crate::internal::http::{
    KEY_TIMEOUT, ProviderCall, RequestSpec, data_list, parse_usage, write_json_field,
};
use crate::internal::openai_compat::{
    finish_completion, parse_embedding_vectors, response_model, write_completion_fields,
};
use crate::internal::schema::PreparedSchema;
use crate::transport::{HttpMethod, HttpTransport};

use super::{provider_error, send_request};

#[derive(serde::Serialize)]
struct EmbedPayload<'a> {
    model: &'a str,
    input: &'a [String],
    encoding_format: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    dimensions: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    input_type: Option<&'a str>,
}

const fn requesty_reasoning_effort(effort: ReasoningEffort) -> &'static str {
    match effort {
        ReasoningEffort::Minimal => "min",
        other => other.as_str(),
    }
}

pub(crate) fn verify_key(transport: &dyn HttpTransport, api_key: &str) -> Result<()> {
    let result = send_request(
        transport,
        Some(api_key),
        RequestSpec::new(HttpMethod::Get, "models", KEY_TIMEOUT),
    )
    .map_err(|err| {
        if err.code() == ErrorCode::Forbidden {
            CamlockError::with_http(ErrorCode::KeyRejected, err.status_code(), err.retry_after())
        } else {
            err
        }
    })?;
    let _ = data_list(&result)?;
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
    if call.privacy != Privacy::Standard {
        return Err(CamlockError::new(ErrorCode::InvalidRequest));
    }
    let mut payload = Vec::new();
    payload.push(b'{');
    let mut first = true;
    write_completion_fields(
        &mut payload,
        &mut first,
        call.model,
        messages,
        schema,
        None,
        max_tokens,
    )?;
    if let Some(effort) = reasoning_effort {
        write_json_field(
            &mut payload,
            &mut first,
            "reasoning_effort",
            requesty_reasoning_effort(effort),
        )?;
    }
    payload.push(b'}');

    let mut spec = RequestSpec::new(HttpMethod::Post, "chat/completions", call.timeout);
    spec.payload = Some(payload);
    let result = send_request(transport, Some(call.api_key), spec)?;
    finish_completion(Provider::Requesty, &result, schema, provider_error)
}

pub(crate) fn embed(
    transport: &dyn HttpTransport,
    call: &ProviderCall<'_>,
    texts: &[String],
    dimensions: Option<u32>,
    input_type: Option<&str>,
) -> Result<Embeddings> {
    if call.privacy != Privacy::Standard {
        return Err(CamlockError::new(ErrorCode::InvalidRequest));
    }
    let payload = serde_json::to_vec(&EmbedPayload {
        model: call.model,
        input: texts,
        encoding_format: "base64",
        dimensions,
        input_type,
    })
    .map_err(|_| CamlockError::new(ErrorCode::InvalidRequest))?;
    let mut spec = RequestSpec::new(HttpMethod::Post, "embeddings", call.timeout);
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
        provider: Provider::Requesty,
        model,
        vectors,
        dimensions: dimensions_len,
        usage: parse_usage(&result.object, "prompt_tokens", None),
    })
}
