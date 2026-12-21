use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

use crate::contracts::{ModelInfo, ModelPricing, Privacy, Provider, RequestKind};
use crate::error::{CamlockError, ErrorCode, Result};
use crate::internal::decimal::validate_price_string;
use crate::internal::json::{StrictJsonObject, StrictJsonValue};
use crate::transport::{HttpMethod, HttpTransport};

use super::{OpenRouterResult, RequestSpec, nonblank_str, nonnegative_u64, send_request};

const KIND_ROUTES: [(RequestKind, &str, &str); 4] = [
    (RequestKind::Completion, "/api/v1/chat/completions", "text"),
    (RequestKind::Decision, "/api/alpha/decisions", "decisions"),
    (RequestKind::Embedding, "/api/v1/embeddings", "embeddings"),
    (RequestKind::Rerank, "/api/v1/rerank", "rerank"),
];

pub(crate) fn model_info(
    transport: &dyn HttpTransport,
    model: &str,
    timeout: Duration,
    privacy: Privacy,
) -> Result<ModelInfo> {
    if model
        .split('/')
        .any(|segment| segment.is_empty() || segment == "." || segment == "..")
    {
        return Err(CamlockError::new(ErrorCode::InvalidTask));
    }
    let path = format!("v1/model/{model}");
    let result = match send_request(
        transport,
        None,
        RequestSpec::new(HttpMethod::Get, &path, timeout),
    ) {
        Ok(ok) => ok,
        Err(err) if err.status_code() == Some(404) => {
            return Err(CamlockError::with_http(
                ErrorCode::InvalidTask,
                Some(404),
                err.retry_after(),
            ));
        }
        Err(err) => return Err(err),
    };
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
    let Some(model_id) = nonblank_str(data.get("id")) else {
        return Err(CamlockError::with_status(
            ErrorCode::InvalidResponse,
            result.status,
        ));
    };
    let zdr = fetch_zdr_endpoints(transport, timeout)?;
    let endpoints = endpoint_paths(data).unwrap_or_default();
    Ok(catalog_entry(
        data, model_id, &endpoints, &zdr, model, privacy,
    ))
}

pub(crate) fn list_models(
    transport: &dyn HttpTransport,
    kind: RequestKind,
    privacy: Privacy,
    timeout: Duration,
) -> Result<Vec<ModelInfo>> {
    let zdr_only = match privacy {
        Privacy::NoTraining => return Err(CamlockError::new(ErrorCode::InvalidRequest)),
        Privacy::Standard => false,
        Privacy::Zdr => true,
    };
    let Some((_, route_path, modality)) = KIND_ROUTES
        .iter()
        .find(|(candidate, _, _)| *candidate == kind)
        .copied()
    else {
        return Err(CamlockError::new(ErrorCode::InvalidRequest));
    };
    let mut spec = RequestSpec::new(HttpMethod::Get, "v1/models", timeout);
    let query = [("output_modalities", modality)];
    spec.query = &query;
    let result = send_request(transport, None, spec)?;
    let data = data_list(&result)?;
    let mut entries = Vec::new();
    for item in data {
        let Some(entry) = item.as_object() else {
            continue;
        };
        let Some(model_id) = nonblank_str(entry.get("id")) else {
            continue;
        };
        let Some(endpoints) = endpoint_paths(entry) else {
            continue;
        };
        if endpoints.contains(&route_path) {
            entries.push((entry, model_id, endpoints));
        }
    }
    let zdr = fetch_zdr_endpoints(transport, timeout)?;
    let mut models = Vec::with_capacity(entries.len());
    for (entry, model_id, endpoints) in entries {
        let info = catalog_entry(entry, model_id, &endpoints, &zdr, model_id, privacy);
        if !zdr_only || info.zdr_available {
            models.push(info);
        }
    }
    Ok(models)
}

fn fetch_zdr_endpoints(
    transport: &dyn HttpTransport,
    timeout: Duration,
) -> Result<BTreeMap<String, bool>> {
    let result = send_request(
        transport,
        None,
        RequestSpec::new(HttpMethod::Get, "v1/endpoints/zdr", timeout),
    )?;
    let mut structured = BTreeMap::new();
    for item in data_list(&result)? {
        let Some(entry) = item.as_object() else {
            continue;
        };
        if entry
            .get("safety_retention")
            .and_then(StrictJsonValue::as_bool)
            != Some(false)
        {
            continue;
        }
        let Some(model_id) = entry.get("model_id").and_then(StrictJsonValue::as_str) else {
            continue;
        };
        let supports = supports_structured_output(entry);
        structured
            .entry(model_id.to_owned())
            .and_modify(|existing| *existing = *existing || supports)
            .or_insert(supports);
    }
    Ok(structured)
}

fn data_list(result: &OpenRouterResult) -> Result<&[StrictJsonValue]> {
    result
        .object
        .get("data")
        .and_then(StrictJsonValue::as_array)
        .ok_or_else(|| CamlockError::with_status(ErrorCode::InvalidResponse, result.status))
}

fn supports_structured_output(entry: &StrictJsonObject) -> bool {
    entry
        .get("supported_parameters")
        .and_then(StrictJsonValue::as_array)
        .is_some_and(|params| {
            params
                .iter()
                .any(|item| item.as_str() == Some("structured_outputs"))
        })
}

fn endpoint_paths(entry: &StrictJsonObject) -> Option<Vec<&str>> {
    entry
        .get("endpoints")
        .and_then(StrictJsonValue::as_array)
        .map(|items| items.iter().filter_map(StrictJsonValue::as_str).collect())
}

fn parse_price(value: Option<&StrictJsonValue>) -> Option<String> {
    validate_price_string(value?.as_str()?)
}

fn parse_pricing(value: Option<&StrictJsonValue>) -> ModelPricing {
    let Some(pricing) = value.and_then(StrictJsonValue::as_object) else {
        return ModelPricing::default();
    };
    ModelPricing {
        prompt: parse_price(pricing.get("prompt")),
        completion: parse_price(pricing.get("completion")),
        request: parse_price(pricing.get("request")),
        input_cache_read: parse_price(pricing.get("input_cache_read")),
        input_cache_write: parse_price(pricing.get("input_cache_write")),
    }
}

fn catalog_entry(
    entry: &StrictJsonObject,
    model_id: &str,
    endpoints: &[&str],
    zdr: &BTreeMap<String, bool>,
    requested: &str,
    privacy: Privacy,
) -> ModelInfo {
    let zdr_structured = zdr.get(requested).copied();
    let zdr_available = model_id == requested && zdr_structured.is_some();
    let mut structured_output = supports_structured_output(entry);
    if privacy == Privacy::Zdr {
        structured_output = structured_output && zdr_available && zdr_structured == Some(true);
    }
    let request_kinds: BTreeSet<RequestKind> = KIND_ROUTES
        .iter()
        .filter(|(_, route_path, _)| endpoints.iter().any(|path| path == route_path))
        .map(|(kind, _, _)| *kind)
        .collect();
    ModelInfo {
        provider: Provider::OpenRouter,
        model: model_id.to_owned(),
        name: nonblank_str(entry.get("name")).map(str::to_owned),
        context_length: nonnegative_u64(entry.get("context_length")).filter(|&len| len > 0),
        pricing: parse_pricing(entry.get("pricing")),
        request_kinds,
        structured_output,
        zdr_available,
    }
}
