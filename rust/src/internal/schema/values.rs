use std::fmt::Write as _;

use crate::error::Result;
use crate::internal::decimal::ExactDecimal;
use crate::internal::json::{MAX_INTEGER_DIGITS, StrictJsonNumber, StrictJsonValue};

use super::validator::ValidationBudget;

const BUDGET_INTERVAL: u64 = 64;

pub(super) fn decimal_of(number: &StrictJsonNumber) -> Option<ExactDecimal> {
    ExactDecimal::from_number(number)
}

pub(super) fn count_code_points(text: &str) -> usize {
    text.chars().count()
}

fn numbers_equal(left: &StrictJsonNumber, right: &StrictJsonNumber) -> bool {
    match (decimal_of(left), decimal_of(right)) {
        (Some(a), Some(b)) => a == b,
        _ => false,
    }
}

pub(super) fn schema_values_equal(
    left: &StrictJsonValue,
    right: &StrictJsonValue,
    budget: &mut ValidationBudget,
) -> Result<bool> {
    let mut pending = vec![(left, right)];
    let mut since_check: u64 = 0;
    while let Some((a, b)) = pending.pop() {
        budget.record(1);
        since_check += 1;
        if since_check >= BUDGET_INTERVAL {
            since_check = 0;
            budget.check()?;
        }
        match (a, b) {
            (StrictJsonValue::Null, StrictJsonValue::Null) => {}
            (StrictJsonValue::Bool(x), StrictJsonValue::Bool(y)) if x == y => {}
            (StrictJsonValue::String(x), StrictJsonValue::String(y)) if x == y => {}
            (StrictJsonValue::Number(x), StrictJsonValue::Number(y)) if numbers_equal(x, y) => {}
            (StrictJsonValue::Array(xs), StrictJsonValue::Array(ys)) if xs.len() == ys.len() => {
                for (item_x, item_y) in xs.iter().zip(ys.iter()) {
                    pending.push((item_x, item_y));
                }
            }
            (StrictJsonValue::Object(xs), StrictJsonValue::Object(ys)) if xs.len() == ys.len() => {
                for (key, value_x) in xs.iter() {
                    let Some(value_y) = ys.get(key) else {
                        return Ok(false);
                    };
                    pending.push((value_x, value_y));
                }
            }
            _ => return Ok(false),
        }
    }
    Ok(true)
}

enum KeyFrame<'a> {
    Value(&'a StrictJsonValue),
    Raw(&'static str),
    StringKey(&'a str),
}

// Emits a canonical, injective key with sorted object keys and length-prefixed strings.
pub(super) fn schema_value_key(
    root: &StrictJsonValue,
    budget: &mut ValidationBudget,
) -> Result<String> {
    let mut out = String::new();
    let mut stack = vec![KeyFrame::Value(root)];
    let mut since_check: u64 = 0;
    while let Some(frame) = stack.pop() {
        budget.record(1);
        since_check += 1;
        if since_check >= BUDGET_INTERVAL {
            since_check = 0;
            budget.check()?;
        }
        match frame {
            KeyFrame::Raw(token) => out.push_str(token),
            KeyFrame::StringKey(text) => write_length_prefixed(&mut out, text),
            KeyFrame::Value(value) => match value {
                StrictJsonValue::Null => out.push('n'),
                StrictJsonValue::Bool(true) => out.push('t'),
                StrictJsonValue::Bool(false) => out.push('f'),
                StrictJsonValue::Number(number) => {
                    let decimal = decimal_of(number).ok_or_else(super::registry::invalid_schema)?;
                    out.push('d');
                    decimal.write_canonical_key(&mut out);
                    out.push(';');
                }
                StrictJsonValue::String(text) => {
                    out.push('s');
                    write_length_prefixed(&mut out, text);
                }
                StrictJsonValue::Array(items) => {
                    let _ = write!(out, "[{}:", items.len());
                    stack.push(KeyFrame::Raw("]"));
                    for item in items.iter().rev() {
                        stack.push(KeyFrame::Value(item));
                    }
                }
                StrictJsonValue::Object(object) => {
                    let mut entries: Vec<(&str, &StrictJsonValue)> = object.iter().collect();
                    entries.sort_unstable_by_key(|(left_key, _)| *left_key);
                    let _ = write!(out, "{{{}:", entries.len());
                    stack.push(KeyFrame::Raw("}"));
                    for (key, member) in entries.into_iter().rev() {
                        stack.push(KeyFrame::Value(member));
                        stack.push(KeyFrame::StringKey(key));
                    }
                }
            },
        }
    }
    Ok(out)
}

fn write_length_prefixed(out: &mut String, text: &str) {
    let _ = write!(out, "{}:{text}", text.len());
}

pub(super) fn mentions_regex(root: &StrictJsonValue) -> bool {
    let mut pending = vec![root];
    while let Some(value) = pending.pop() {
        match value {
            StrictJsonValue::Object(object) => {
                if object
                    .get("pattern")
                    .and_then(StrictJsonValue::as_str)
                    .is_some()
                    || object
                        .get("patternProperties")
                        .is_some_and(crate::internal::is_truthy)
                {
                    return true;
                }
                for (_, member) in object.iter() {
                    pending.push(member);
                }
            }
            StrictJsonValue::Array(items) => pending.extend(items.iter()),
            _ => {}
        }
    }
    false
}

fn is_exact_number(number: &StrictJsonNumber) -> bool {
    if !is_valid_number_lexeme(&number.raw) {
        return false;
    }
    if number.is_integer {
        let digits = number.raw.strip_prefix('-').unwrap_or(&number.raw);
        return digits.len() <= MAX_INTEGER_DIGITS;
    }
    decimal_of(number).is_some()
}

fn is_valid_number_lexeme(lexeme: &str) -> bool {
    let rest = lexeme.strip_prefix('-').unwrap_or(lexeme);
    let mut bytes = rest.bytes();
    let Some(first) = bytes.next() else {
        return false;
    };
    let mut slice = if first == b'0' {
        rest.get(1..).unwrap_or("")
    } else if first.is_ascii_digit() {
        let int_len = rest.bytes().take_while(u8::is_ascii_digit).count();
        rest.get(int_len..).unwrap_or("")
    } else {
        return false;
    };
    if let Some(after_dot) = slice.strip_prefix('.') {
        let frac_len = after_dot.bytes().take_while(u8::is_ascii_digit).count();
        if frac_len == 0 {
            return false;
        }
        slice = after_dot.get(frac_len..).unwrap_or("");
    }
    if let Some(after_exp) = slice.strip_prefix('e').or_else(|| slice.strip_prefix('E')) {
        let digits = after_exp
            .strip_prefix('+')
            .or_else(|| after_exp.strip_prefix('-'))
            .unwrap_or(after_exp);
        if digits.is_empty() || !digits.bytes().all(|byte| byte.is_ascii_digit()) {
            return false;
        }
        return true;
    }
    slice.is_empty()
}

pub(super) fn has_exact_numbers(root: &StrictJsonValue) -> bool {
    let mut pending = vec![root];
    while let Some(value) = pending.pop() {
        match value {
            StrictJsonValue::Number(number) => {
                if !is_exact_number(number) {
                    return false;
                }
            }
            StrictJsonValue::Object(object) => {
                for (_, member) in object.iter() {
                    pending.push(member);
                }
            }
            StrictJsonValue::Array(items) => pending.extend(items.iter()),
            _ => {}
        }
    }
    true
}
