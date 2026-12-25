pub(crate) mod decimal;
pub(crate) mod http;
pub(crate) mod json;
pub(crate) mod openai_compat;
pub(crate) mod openrouter;
pub(crate) mod requesty;
pub(crate) mod schema;
pub(crate) mod vercel;

const fn is_unicode_whitespace(ch: char) -> bool {
    matches!(
        ch as u32,
        0x09..=0x0D
            | 0x1C..=0x20
            | 0x85
            | 0xA0
            | 0x1680
            | 0x2000..=0x200A
            | 0x2028
            | 0x2029
            | 0x202F
            | 0x205F
            | 0x3000
    )
}

pub(crate) fn strip_unicode_whitespace(text: &str) -> &str {
    text.trim_matches(is_unicode_whitespace)
}

pub(crate) fn is_blank(text: &str) -> bool {
    text.chars().all(is_unicode_whitespace)
}

pub(crate) fn is_truthy(value: &json::StrictJsonValue) -> bool {
    match value {
        json::StrictJsonValue::Null => false,
        json::StrictJsonValue::Bool(flag) => *flag,
        json::StrictJsonValue::String(text) => !text.is_empty(),
        json::StrictJsonValue::Array(items) => !items.is_empty(),
        json::StrictJsonValue::Object(object) => !object.is_empty(),
        json::StrictJsonValue::Number(number) => decimal::ExactDecimal::from_number(number)
            .map_or(number.float_value != 0.0, |decimal| !decimal.is_zero()),
    }
}
