use std::collections::BTreeMap;

use camlock::{ErrorCode, ModelLevel, ModelPolicy, Privacy, Provider, Settings, Task};
use serde_json::Value;

use super::{FixtureJson, parse_error_code, req_str};

pub type FixtureDriver = fn(&FixtureJson) -> Result<(), String>;

pub fn contract_drivers() -> BTreeMap<&'static str, FixtureDriver> {
    BTreeMap::from([
        ("settings.valid", settings_valid as FixtureDriver),
        ("settings.invalid", settings_invalid as FixtureDriver),
        ("task_privacy.valid", task_privacy_valid as FixtureDriver),
        (
            "task_privacy.invalid",
            task_privacy_invalid as FixtureDriver,
        ),
        ("level_models", level_models as FixtureDriver),
        ("pinned_models", pinned_models as FixtureDriver),
    ])
}

fn parse_provider(text: &str) -> Result<Provider, String> {
    serde_json::from_value(Value::String(text.to_owned()))
        .map_err(|_| format!("unknown provider: {text}"))
}

fn parse_model_level(text: &str) -> Result<ModelLevel, String> {
    serde_json::from_value(Value::String(text.to_owned()))
        .map_err(|_| format!("unknown model level: {text}"))
}

fn settings_valid(item: &FixtureJson) -> Result<(), String> {
    let mapping = item
        .get("mapping")
        .ok_or_else(|| "settings.valid: missing mapping".to_owned())?;
    let serde_val = mapping.to_serde_value()?;
    let mapping_obj = serde_val
        .as_object()
        .ok_or_else(|| "settings.valid: mapping must be object".to_owned())?;
    let settings = Settings::from_mapping(&serde_val).map_err(|err| err.to_string())?;
    if settings.to_mapping() != *mapping_obj {
        return Err(format!("settings round-trip mismatch for {mapping_obj:?}"));
    }
    let round_trip = Settings::from_mapping(&Value::Object(settings.to_mapping()))
        .map_err(|err| err.to_string())?;
    if round_trip != settings {
        return Err("settings did not round-trip".to_owned());
    }
    let json = mapping.to_json_string();
    let from_json = Settings::from_json(&json).map_err(|err| err.to_string())?;
    if from_json != settings {
        return Err("settings from_json mismatch".to_owned());
    }
    Ok(())
}

fn settings_invalid(item: &FixtureJson) -> Result<(), String> {
    let mapping = item
        .get("mapping")
        .ok_or_else(|| "settings.invalid: missing mapping".to_owned())?;
    let expected = parse_error_code(req_str(item, "error", "settings.invalid")?)?;
    let serde_val = mapping.to_serde_value()?;
    match Settings::from_mapping(&serde_val) {
        Ok(settings) => Err(format!(
            "settings.invalid: expected {expected}, got {settings:?}"
        )),
        Err(err) if err.code() == expected => Ok(()),
        Err(err) => Err(format!(
            "settings.invalid: expected {expected}, got {}",
            err.code()
        )),
    }?;
    let json = mapping.to_json_string();
    match Settings::from_json(&json) {
        Ok(settings) => Err(format!(
            "settings.invalid(json): expected {expected}, got {settings:?}"
        )),
        Err(err) if err.code() == expected => Ok(()),
        Err(err) => Err(format!(
            "settings.invalid(json): expected {expected}, got {}",
            err.code()
        )),
    }
}

fn task_privacy_valid(item: &FixtureJson) -> Result<(), String> {
    let expected = req_str(item, "expected", "task_privacy.valid")?;
    let task = if let Some(raw_privacy) = item.get("privacy") {
        let privacy: Privacy = serde_json::from_value(raw_privacy.to_serde_value()?)
            .map_err(|err| format!("parse privacy {raw_privacy:?}: {err}"))?;
        Task::with_privacy("t", ModelPolicy::Level(ModelLevel::Small), privacy)
            .map_err(|err| err.to_string())?
    } else {
        Task::new("t", ModelPolicy::Level(ModelLevel::Small)).map_err(|err| err.to_string())?
    };
    if task.privacy().as_str() != expected {
        return Err(format!(
            "task_privacy.valid: expected {expected}, got {}",
            task.privacy()
        ));
    }
    Ok(())
}

fn task_privacy_invalid(item: &FixtureJson) -> Result<(), String> {
    let raw_privacy = item
        .get("privacy")
        .ok_or_else(|| "task_privacy.invalid: missing privacy".to_owned())?;
    let expected = parse_error_code(req_str(item, "error", "task_privacy.invalid")?)?;
    let parsed = serde_json::from_value::<Privacy>(raw_privacy.to_serde_value()?)
        .map_err(|_| camlock::CamlockError::new(ErrorCode::InvalidTask));
    match parsed {
        Ok(privacy) => Err(format!(
            "task_privacy.invalid: expected {expected}, got {privacy:?}"
        )),
        Err(err) if err.code() == expected => Ok(()),
        Err(err) => Err(format!(
            "task_privacy.invalid: expected {expected}, got {}",
            err.code()
        )),
    }
}

fn level_models(item: &FixtureJson) -> Result<(), String> {
    let provider = parse_provider(req_str(item, "provider", "level_models")?)?;
    let level = parse_model_level(req_str(item, "level", "level_models")?)?;
    let expected = req_str(item, "expected", "level_models")?;
    let task = Task::new("t", ModelPolicy::Level(level)).map_err(|err| err.to_string())?;
    let resolved = task
        .resolve_model(provider)
        .map_err(|err| err.to_string())?;
    if resolved != expected {
        return Err(format!("level_models: expected {expected}, got {resolved}"));
    }
    Ok(())
}

fn pinned_models(item: &FixtureJson) -> Result<(), String> {
    let provider = parse_provider(req_str(item, "provider", "pinned_models")?)?;
    let models_obj = item
        .get("models")
        .and_then(FixtureJson::as_object)
        .ok_or_else(|| "pinned_models: missing models object".to_owned())?;
    let mut models = BTreeMap::new();
    for (k, v) in models_obj {
        let model_id = v
            .as_str()
            .ok_or_else(|| format!("pinned_models: model id for {k} must be string"))?;
        models.insert(parse_provider(k)?, model_id.to_owned());
    }
    let expected = req_str(item, "expected", "pinned_models")?;
    let task = Task::new("t", ModelPolicy::Models(models)).map_err(|err| err.to_string())?;
    let resolved = task
        .resolve_model(provider)
        .map_err(|err| err.to_string())?;
    if resolved != expected {
        return Err(format!(
            "pinned_models: expected {expected}, got {resolved}"
        ));
    }
    Ok(())
}
