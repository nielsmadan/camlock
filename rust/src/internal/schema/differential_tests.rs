use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::process::Command;

use crate::contracts::Schema;
use crate::internal::json::{FloatMode, StrictJsonValue, parse_json_object_str};

use super::{prepare_schema, validate_structured_json};

struct DifferentialCase {
    name: String,
    schema_json: String,
    text: String,
    expected: String,
}

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .map_or_else(|| PathBuf::from(".."), PathBuf::from)
}

fn serialize_raw_json(root: &StrictJsonValue) -> String {
    enum Frame<'a> {
        Value(&'a StrictJsonValue),
        Raw(&'static str),
        String(&'a str),
    }

    let mut out = String::new();
    let mut stack = vec![Frame::Value(root)];
    while let Some(frame) = stack.pop() {
        match frame {
            Frame::Raw(text) => out.push_str(text),
            Frame::String(text) => push_json_string(&mut out, text),
            Frame::Value(value) => match value {
                StrictJsonValue::Null => out.push_str("null"),
                StrictJsonValue::Bool(true) => out.push_str("true"),
                StrictJsonValue::Bool(false) => out.push_str("false"),
                StrictJsonValue::Number(number) => out.push_str(&number.raw),
                StrictJsonValue::String(text) => push_json_string(&mut out, text),
                StrictJsonValue::Array(items) => {
                    out.push('[');
                    stack.push(Frame::Raw("]"));
                    for (idx, item) in items.iter().enumerate().rev() {
                        stack.push(Frame::Value(item));
                        if idx > 0 {
                            stack.push(Frame::Raw(","));
                        }
                    }
                }
                StrictJsonValue::Object(object) => {
                    out.push('{');
                    stack.push(Frame::Raw("}"));
                    for (idx, (key, member)) in object.entries().iter().enumerate().rev() {
                        stack.push(Frame::Value(member));
                        stack.push(Frame::Raw(":"));
                        stack.push(Frame::String(key));
                        if idx > 0 {
                            stack.push(Frame::Raw(","));
                        }
                    }
                }
            },
        }
    }
    out
}

fn push_json_string(out: &mut String, text: &str) {
    out.push('"');
    for ch in text.chars() {
        match ch {
            '"' => out.push_str(r#"\""#),
            '\\' => out.push_str(r"\\"),
            '\u{08}' => out.push_str(r"\b"),
            '\u{0C}' => out.push_str(r"\f"),
            '\n' => out.push_str(r"\n"),
            '\r' => out.push_str(r"\r"),
            '\t' => out.push_str(r"\t"),
            c if (c as u32) < 0x20 => {
                let _ = std::fmt::Write::write_fmt(out, format_args!(r"\u{:04x}", c as u32));
            }
            c => out.push(c),
        }
    }
    out.push('"');
}

fn load_cases() -> Result<Vec<DifferentialCase>, String> {
    let path = repo_root().join("swift/scripts/schema_differential_cases.json");
    let raw = std::fs::read_to_string(&path).map_err(|err| format!("read cases: {err}"))?;
    let root = parse_json_object_str(&raw, FloatMode::Finite)
        .map_err(|err| format!("parse cases: {err:?}"))?;
    let array = root
        .get("cases")
        .and_then(StrictJsonValue::as_array)
        .ok_or_else(|| "missing cases array".to_owned())?;
    let mut cases = Vec::with_capacity(array.len());
    for entry in array {
        let object = entry
            .as_object()
            .ok_or_else(|| "case entry is not an object".to_owned())?;
        let name = object
            .get("name")
            .and_then(StrictJsonValue::as_str)
            .ok_or_else(|| "missing case name".to_owned())?
            .to_owned();
        let schema_value = object
            .get("schema")
            .ok_or_else(|| format!("missing schema for {name}"))?;
        let text = object
            .get("text")
            .and_then(StrictJsonValue::as_str)
            .ok_or_else(|| format!("missing text for {name}"))?
            .to_owned();
        let expected = object
            .get("expected")
            .and_then(StrictJsonValue::as_str)
            .ok_or_else(|| format!("missing expected for {name}"))?
            .to_owned();
        cases.push(DifferentialCase {
            name,
            schema_json: serialize_raw_json(schema_value),
            text,
            expected,
        });
    }
    Ok(cases)
}

fn run_case(case: &DifferentialCase) -> String {
    let schema = Schema::from_json_str(&case.schema_json);
    let prepared = match prepare_schema(&schema) {
        Ok(prepared) => prepared,
        Err(err) => return err.code().as_str().to_owned(),
    };
    match validate_structured_json(&case.text, &prepared, Some(200)) {
        Ok(_) => "valid".to_owned(),
        Err(err) => err.code().as_str().to_owned(),
    }
}

fn python_outcomes() -> Result<Option<BTreeMap<String, String>>, String> {
    let root = repo_root();
    let python = root.join("python/.venv/bin/python");
    let require_python = std::env::var("CAMLOCK_REQUIRE_PYTHON_REF").as_deref() == Ok("1");
    if !python.exists() {
        if require_python {
            return Err(format!(
                "missing required Python ref at {}",
                python.display()
            ));
        }
        return Ok(None);
    }
    let script = root.join("swift/scripts/check_schema_differential.py");
    let output = Command::new(&python)
        .args(["-B"])
        .arg(&script)
        .arg("--emit")
        .output()
        .map_err(|err| format!("run python ref: {err}"))?;
    if !output.status.success() {
        return Err(format!(
            "python ref failed ({}): {}",
            output.status,
            String::from_utf8_lossy(&output.stderr)
        ));
    }
    let stdout = String::from_utf8(output.stdout).map_err(|err| format!("utf8 stdout: {err}"))?;
    let mut outcomes = BTreeMap::new();
    for line in stdout.lines() {
        if line.is_empty() {
            continue;
        }
        let Some((name, result)) = line.split_once('\t') else {
            return Err(format!("malformed python output line: {line}"));
        };
        if outcomes
            .insert(name.to_owned(), result.to_owned())
            .is_some()
        {
            return Err(format!("duplicate python outcome for {name}"));
        }
    }
    Ok(Some(outcomes))
}

#[test]
fn matches_shared_expectations() -> Result<(), String> {
    let cases = load_cases()?;
    if cases.len() != 89 {
        return Err(format!("expected 89 cases, got {}", cases.len()));
    }
    let mut seen = BTreeSet::new();
    for case in &cases {
        if case.name.trim().is_empty() || !seen.insert(case.name.as_str()) {
            return Err(format!("invalid or duplicate case name: {}", case.name));
        }
    }

    let mut expected_mismatches = Vec::new();
    for case in &cases {
        let actual = run_case(case);
        if actual != case.expected {
            expected_mismatches.push(format!(
                "{}: rust={actual} expected={}",
                case.name, case.expected
            ));
        }
    }
    if !expected_mismatches.is_empty() {
        return Err(expected_mismatches.join("\n"));
    }
    Ok(())
}

#[test]
fn matches_python_reference() -> Result<(), String> {
    let cases = load_cases()?;
    let Some(python) = python_outcomes()? else {
        return Ok(());
    };
    if python.len() != cases.len() {
        return Err(format!(
            "python returned {} cases, expected {}",
            python.len(),
            cases.len()
        ));
    }
    let mut python_mismatches = Vec::new();
    for case in &cases {
        let actual = run_case(case);
        let reference = python.get(&case.name).map(String::as_str);
        if Some(actual.as_str()) != reference {
            python_mismatches.push(format!("{}: rust={actual} python={reference:?}", case.name));
        }
    }
    if !python_mismatches.is_empty() {
        return Err(python_mismatches.join("\n"));
    }
    Ok(())
}
