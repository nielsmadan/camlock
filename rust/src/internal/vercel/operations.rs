use crate::contracts::{
    AccountCreditsStatus, Completion, Embeddings, KeyStatus, Message, Provider, Ranking,
    ReasoningEffort,
};
use crate::error::{CamlockError, ErrorCode, Result};
use crate::internal::http::{
    KEY_TIMEOUT, ProviderCall, RequestSpec, finite_f64, non_null, parse_usage, write_json_field,
};
use crate::internal::json::{FloatMode, StrictJsonValue};
use crate::internal::openai_compat::{
    finish_completion, parse_embedding_vectors, parse_ranked_documents, response_model,
    write_completion_fields,
};
use crate::internal::schema::PreparedSchema;
use crate::transport::{HttpMethod, HttpTransport};

use super::{ProviderOptions, build_provider_options, provider_error, send_request};

#[derive(serde::Serialize)]
struct EmbedPayload<'a> {
    model: &'a str,
    input: &'a [String],
    encoding_format: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    dimensions: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    input_type: Option<&'a str>,
    #[serde(rename = "providerOptions", skip_serializing_if = "Option::is_none")]
    provider_options: Option<ProviderOptions>,
}

#[derive(serde::Serialize)]
struct RerankPayload<'a> {
    model: &'a str,
    query: &'a str,
    documents: &'a [String],
    return_documents: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    top_n: Option<usize>,
    #[serde(rename = "providerOptions", skip_serializing_if = "Option::is_none")]
    provider_options: Option<ProviderOptions>,
}

fn is_credit_decimal(text: &str) -> bool {
    let bytes = text.as_bytes();
    let rest = bytes.strip_prefix(b"-").unwrap_or(bytes);
    let int_len = rest.iter().take_while(|byte| byte.is_ascii_digit()).count();
    if int_len == 0 {
        return false;
    }
    let Some(mut rest) = rest.get(int_len..) else {
        return false;
    };
    if let Some(after_dot) = rest.strip_prefix(b".") {
        let frac_len = after_dot
            .iter()
            .take_while(|byte| byte.is_ascii_digit())
            .count();
        if frac_len == 0 {
            return false;
        }
        let Some(next) = after_dot.get(frac_len..) else {
            return false;
        };
        rest = next;
    }
    if let Some(after_exp) = rest.strip_prefix(b"e").or_else(|| rest.strip_prefix(b"E")) {
        let exp_digits = after_exp
            .strip_prefix(b"+")
            .or_else(|| after_exp.strip_prefix(b"-"))
            .unwrap_or(after_exp);
        let exp_len = exp_digits
            .iter()
            .take_while(|byte| byte.is_ascii_digit())
            .count();
        if exp_len == 0 {
            return false;
        }
        return exp_len == exp_digits.len();
    }
    rest.is_empty()
}

fn parse_credit_number(value: Option<&StrictJsonValue>) -> Option<f64> {
    let number = match value? {
        StrictJsonValue::String(text) => {
            if !is_credit_decimal(text) {
                return None;
            }
            text.parse::<f64>().ok()?
        }
        other => finite_f64(Some(other))?,
    };
    if !number.is_finite() {
        return None;
    }
    Some(if number == 0.0 { 0.0 } else { number })
}

fn credits_status(transport: &dyn HttpTransport, api_key: &str) -> Result<AccountCreditsStatus> {
    let mut spec = RequestSpec::new(HttpMethod::Get, "credits", KEY_TIMEOUT);
    spec.float_mode = FloatMode::AllowOverflow;
    let result = send_request(transport, Some(api_key), spec)?;
    let raw_balance = parse_credit_number(result.object.get("balance"));
    let raw_used = parse_credit_number(result.object.get("total_used"));
    let balance = raw_balance.map(|value| value.max(0.0));
    let total_used = raw_used.filter(|&value| value >= 0.0);
    if balance.is_none() && total_used.is_none() {
        return Err(CamlockError::with_status(
            ErrorCode::InvalidResponse,
            result.status,
        ));
    }
    Ok(AccountCreditsStatus {
        provider: Provider::Vercel,
        balance,
        total_used,
    })
}

pub(crate) fn verify_key(transport: &dyn HttpTransport, api_key: &str) -> Result<()> {
    let _ = credits_status(transport, api_key)?;
    Ok(())
}

pub(crate) fn key_status(transport: &dyn HttpTransport, api_key: &str) -> Result<KeyStatus> {
    credits_status(transport, api_key).map(KeyStatus::AccountCredits)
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
    payload.push(b'{');
    let mut first = true;
    write_completion_fields(
        &mut payload,
        &mut first,
        call.model,
        messages,
        schema,
        reasoning_effort,
        max_tokens,
    )?;
    if let Some(options) = build_provider_options(call.privacy) {
        write_json_field(&mut payload, &mut first, "providerOptions", &options)?;
    }
    payload.push(b'}');

    let mut spec = RequestSpec::new(HttpMethod::Post, "chat/completions", call.timeout);
    spec.payload = Some(payload);
    let result = send_request(transport, Some(call.api_key), spec)?;
    finish_completion(Provider::Vercel, &result, schema, provider_error)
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
        provider_options: build_provider_options(call.privacy),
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
        provider: Provider::Vercel,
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
        return_documents: false,
        top_n: top_n.map(|_| limit),
        provider_options: build_provider_options(call.privacy),
    })
    .map_err(|_| CamlockError::new(ErrorCode::InvalidRequest))?;
    let mut spec = RequestSpec::new(HttpMethod::Post, "rerank", call.timeout);
    spec.payload = Some(payload);
    let result = send_request(transport, Some(call.api_key), spec)?;
    let model = if non_null(result.object.get("model")).is_none() {
        call.model.to_owned()
    } else {
        response_model(&result.object, result.status)?
    };
    let results = parse_ranked_documents(
        result.object.get("results"),
        documents.len(),
        limit,
        result.status,
    )?;
    Ok(Ranking {
        provider: Provider::Vercel,
        model,
        results,
        usage: parse_usage(&result.object, "total_tokens", None),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn credit_decimal_matches_strict_ascii_grammar() {
        for valid in ["0", "-0", "12.50", "-0.5", "1.25e2", "5E-1", "1e+3", "100"] {
            assert!(is_credit_decimal(valid), "expected valid decimal: {valid}");
        }
        for invalid in [
            "", "+1", "1.", ".5", " 1", "1 ", "1e", "1e+", "1e-", "1.2.3", "NaN", "Infinity",
            "1_0", "0x10", "\u{0661}", "-.5", "1.e2",
        ] {
            assert!(
                !is_credit_decimal(invalid),
                "expected invalid decimal: {invalid}"
            );
        }
    }
}
