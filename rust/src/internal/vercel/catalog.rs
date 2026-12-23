use std::collections::BTreeSet;
use std::time::Duration;

use crate::contracts::{ModelInfo, ModelPricing, Privacy, Provider, RequestKind};
use crate::error::{CamlockError, ErrorCode, Result};
use crate::internal::http::{RequestSpec, data_list, nonblank_str, nonnegative_u64};
use crate::internal::json::{StrictJsonObject, StrictJsonValue};
use crate::internal::openai_compat::{parse_price, supports_structured_outputs_param};
use crate::transport::{HttpMethod, HttpTransport};

use super::send_request;

fn model_kind(model_type: &str) -> Option<RequestKind> {
    match model_type {
        "language" => Some(RequestKind::Completion),
        "embedding" => Some(RequestKind::Embedding),
        "reranking" => Some(RequestKind::Rerank),
        _ => None,
    }
}

pub(crate) fn model_info(
    transport: &dyn HttpTransport,
    model: &str,
    timeout: Duration,
) -> Result<ModelInfo> {
    let result = send_request(
        transport,
        None,
        RequestSpec::new(HttpMethod::Get, "models", timeout),
    )?;
    for item in data_list(&result)? {
        if let Some(entry) = item.as_object()
            && entry.get("id").and_then(StrictJsonValue::as_str) == Some(model)
        {
            return Ok(catalog_entry(entry, model));
        }
    }
    Err(CamlockError::new(ErrorCode::InvalidTask))
}

pub(crate) fn list_models(
    transport: &dyn HttpTransport,
    kind: RequestKind,
    privacy: Privacy,
    timeout: Duration,
) -> Result<Vec<ModelInfo>> {
    match privacy {
        Privacy::NoTraining => return Err(CamlockError::new(ErrorCode::InvalidRequest)),
        Privacy::Zdr => return Ok(Vec::new()),
        Privacy::Standard => {}
    }
    let result = send_request(
        transport,
        None,
        RequestSpec::new(HttpMethod::Get, "models", timeout),
    )?;
    let mut models = Vec::new();
    for item in data_list(&result)? {
        let Some(entry) = item.as_object() else {
            continue;
        };
        let Some(model_id) = nonblank_str(entry.get("id")) else {
            continue;
        };
        let info = catalog_entry(entry, model_id);
        if info.request_kinds.contains(&kind) {
            models.push(info);
        }
    }
    Ok(models)
}

fn parse_pricing(value: Option<&StrictJsonValue>) -> ModelPricing {
    let Some(pricing) = value.and_then(StrictJsonValue::as_object) else {
        return ModelPricing::default();
    };
    ModelPricing {
        prompt: parse_price(pricing.get("input")),
        completion: parse_price(pricing.get("output")),
        request: None,
        input_cache_read: parse_price(pricing.get("input_cache_read")),
        input_cache_write: parse_price(pricing.get("input_cache_write")),
    }
}

fn supports_structured_output(entry: &StrictJsonObject) -> bool {
    let has_tag = entry
        .get("tags")
        .and_then(StrictJsonValue::as_array)
        .is_some_and(|tags| {
            tags.iter()
                .any(|item| item.as_str() == Some("structured-output"))
        });
    has_tag || supports_structured_outputs_param(entry)
}

fn catalog_entry(entry: &StrictJsonObject, model_id: &str) -> ModelInfo {
    let request_kinds: BTreeSet<RequestKind> = entry
        .get("type")
        .and_then(StrictJsonValue::as_str)
        .and_then(model_kind)
        .into_iter()
        .collect();
    ModelInfo {
        provider: Provider::Vercel,
        model: model_id.to_owned(),
        name: nonblank_str(entry.get("name")).map(str::to_owned),
        context_length: nonnegative_u64(entry.get("context_window")).filter(|&len| len > 0),
        pricing: parse_pricing(entry.get("pricing")),
        request_kinds,
        structured_output: supports_structured_output(entry),
        zdr_available: false,
    }
}
