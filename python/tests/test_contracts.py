import json
from collections.abc import Mapping
from copy import copy
from pathlib import Path
from typing import Any, cast

import pytest

from camlock import CamlockError, CredentialSource, ErrorCode, ModelLevel, Provider, Settings, Task
from camlock.contracts import build_task_registry

_FIXTURE_PATH = Path(__file__).resolve().parents[2] / "spec" / "fixtures" / "contracts.json"
_VECTORS = json.loads(_FIXTURE_PATH.read_text(encoding="utf-8"))


@pytest.mark.parametrize("case", _VECTORS["settings"]["valid"], ids=lambda case: case["name"])
def test_settings_round_trip(case: Mapping[str, Any]) -> None:
    mapping = case["mapping"]
    settings = Settings.from_mapping(mapping)

    assert settings.provider is Provider(mapping["provider"])
    assert settings.credential_source is CredentialSource(mapping["credential_source"])
    assert settings.to_mapping() == mapping


@pytest.mark.parametrize("case", _VECTORS["settings"]["invalid"], ids=lambda case: case["name"])
def test_invalid_settings(case: Mapping[str, Any]) -> None:
    with pytest.raises(CamlockError) as caught:
        Settings.from_mapping(case["mapping"])

    assert caught.value.code.value == case["error"]
    assert caught.value.__context__ is None


def test_error_reconstruction_preserves_code_status_and_message() -> None:
    error = CamlockError(ErrorCode.KEY_REJECTED, status_code=401)

    restored = copy(error)

    assert restored.code is ErrorCode.KEY_REJECTED
    assert restored.status_code == 401
    assert str(restored) == str(error)


@pytest.mark.parametrize("case", _VECTORS["level_models"], ids=lambda case: case["level"])
def test_resolves_size_to_provider_default(case: Mapping[str, str]) -> None:
    task = Task("summary", ModelLevel(case["level"]))

    assert task.resolve_model(Provider(case["provider"])) == case["expected"]


@pytest.mark.parametrize("case", _VECTORS["pinned_models"], ids=lambda case: case["name"])
def test_resolves_explicit_model_verbatim(case: Mapping[str, Any]) -> None:
    task = Task(
        case["name"], {Provider(provider): model for provider, model in case["models"].items()}
    )

    assert task.resolve_model(Provider(case["provider"])) == case["expected"]


def test_task_snapshots_caller_models() -> None:
    models = {Provider.OPENROUTER: "example/model-v1"}
    task = Task("summary", models)
    models[Provider.OPENROUTER] = "example/model-v2"

    assert task.resolve_model(Provider.OPENROUTER) == "example/model-v1"


def test_registry_accepts_a_set_of_both_model_policies() -> None:
    summary = Task("summary", ModelLevel.SMALL)
    label = Task("label", {Provider.OPENROUTER: "example/model-v1"})
    tasks = {summary, label}

    assert Task("label", {Provider.OPENROUTER: "example/model-v1"}) in tasks
    assert build_task_registry(tasks) == {"summary": summary, "label": label}


def test_task_snapshots_string_subtypes_as_hashable_strings() -> None:
    subtype = type("UnhashableString", (str,), {"__hash__": None})
    task = Task(subtype("summary"), {Provider.OPENROUTER: subtype("example/model")})
    expected = Task("summary", {Provider.OPENROUTER: "example/model"})

    assert expected in {task}
    assert task.resolve_model(Provider.OPENROUTER) == "example/model"


@pytest.mark.parametrize(
    ("name", "model"),
    [
        (" \t", ModelLevel.SMALL),
        ("summary", "small"),
        ("summary", {}),
        ("summary", {Provider.OPENROUTER: ""}),
        ("summary", {Provider.OPENROUTER: " \t"}),
        ("summary", {Provider.OPENROUTER: ModelLevel.SMALL}),
        *(("summary", {Provider.OPENROUTER: level.value}) for level in ModelLevel),
        ("summary", {"unsupported": "example/model"}),
        ("summary", {Provider.OPENROUTER: "example/model", "level": ModelLevel.SMALL}),
    ],
)
def test_invalid_task_declaration(name: str, model: object) -> None:
    with pytest.raises(CamlockError) as caught:
        Task(name, cast("ModelLevel | Mapping[Provider, str]", model))

    assert caught.value.code is ErrorCode.INVALID_TASK


def test_registry_rejects_duplicate_task_names() -> None:
    tasks = (Task("summary", ModelLevel.SMALL), Task("summary", ModelLevel.LARGE))

    with pytest.raises(CamlockError) as caught:
        build_task_registry(iter(tasks))

    assert caught.value.code is ErrorCode.INVALID_TASK
