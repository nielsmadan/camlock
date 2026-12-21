use std::collections::HashMap;
use std::fmt;
use std::mem;

use crate::error::{CamlockError, ErrorCode, Result};

pub(crate) const MAX_JSON_DEPTH: usize = 1000;
pub(crate) const MAX_INTEGER_DIGITS: usize = 4300;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum FloatMode {
    Finite,
    AllowOverflow,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum StrictJsonError {
    Encoding,
    Syntax,
    DuplicateKey,
    Depth,
    IntegerTooLong,
    NonFinite,
    NotObject,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct StrictJsonNumber {
    pub(crate) raw: String,
    pub(crate) is_integer: bool,
    pub(crate) float_value: f64,
}

#[derive(Default)]
pub(crate) struct StrictJsonObject {
    entries: Vec<(String, StrictJsonValue)>,
    index: HashMap<String, usize>,
}

impl StrictJsonObject {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    pub(crate) const fn len(&self) -> usize {
        self.entries.len()
    }

    pub(crate) const fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub(crate) fn get(&self, key: &str) -> Option<&StrictJsonValue> {
        let &slot = self.index.get(key)?;
        self.entries.get(slot).map(|(_, value)| value)
    }

    pub(crate) fn contains_key(&self, key: &str) -> bool {
        self.index.contains_key(key)
    }

    pub(crate) fn entries(&self) -> &[(String, StrictJsonValue)] {
        &self.entries
    }

    pub(crate) fn iter(&self) -> impl Iterator<Item = (&str, &StrictJsonValue)> {
        self.entries
            .iter()
            .map(|(key, value)| (key.as_str(), value))
    }

    pub(crate) fn insert(
        &mut self,
        key: String,
        value: StrictJsonValue,
    ) -> std::result::Result<(), StrictJsonError> {
        if self.index.contains_key(&key) {
            return Err(StrictJsonError::DuplicateKey);
        }
        let slot = self.entries.len();
        self.index.insert(key.clone(), slot);
        self.entries.push((key, value));
        Ok(())
    }
}

impl Clone for StrictJsonObject {
    fn clone(&self) -> Self {
        let entries = self
            .entries
            .iter()
            .map(|(key, value)| (key.clone(), value.clone()))
            .collect();
        Self {
            entries,
            index: self.index.clone(),
        }
    }
}

impl fmt::Debug for StrictJsonObject {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let Some((first_key, first_value)) = self.entries.first() else {
            return f.write_str("{}");
        };
        f.write_str("{")?;
        write!(f, "{first_key:?}: ")?;
        let mut frames = vec![DebugFrame::Object {
            entries: &self.entries,
            next_index: 1,
            closing: "}",
        }];
        fmt_debug_loop(first_value, &mut frames, f)
    }
}

pub(crate) enum StrictJsonValue {
    Null,
    Bool(bool),
    Number(StrictJsonNumber),
    String(String),
    Array(Vec<Self>),
    Object(StrictJsonObject),
}

impl StrictJsonValue {
    pub(crate) const fn as_str(&self) -> Option<&str> {
        match self {
            Self::String(text) => Some(text.as_str()),
            _ => None,
        }
    }

    pub(crate) const fn as_bool(&self) -> Option<bool> {
        match self {
            Self::Bool(flag) => Some(*flag),
            _ => None,
        }
    }

    pub(crate) const fn as_number(&self) -> Option<&StrictJsonNumber> {
        match self {
            Self::Number(number) => Some(number),
            _ => None,
        }
    }

    pub(crate) const fn as_array(&self) -> Option<&[Self]> {
        match self {
            Self::Array(items) => Some(items.as_slice()),
            _ => None,
        }
    }

    pub(crate) const fn as_object(&self) -> Option<&StrictJsonObject> {
        match self {
            Self::Object(object) => Some(object),
            _ => None,
        }
    }

    pub(crate) const fn is_null(&self) -> bool {
        matches!(self, Self::Null)
    }

    fn take_children(&mut self, stack: &mut Vec<Self>) {
        match self {
            Self::Array(items) => stack.append(items),
            Self::Object(object) => {
                let entries = mem::take(&mut object.entries);
                object.index.clear();
                stack.extend(entries.into_iter().map(|(_, child)| child));
            }
            Self::Null | Self::Bool(_) | Self::Number(_) | Self::String(_) => {}
        }
    }
}

impl Drop for StrictJsonValue {
    fn drop(&mut self) {
        let mut stack = Vec::new();
        self.take_children(&mut stack);
        while let Some(mut value) = stack.pop() {
            value.take_children(&mut stack);
        }
    }
}

enum CloneFrame<'a> {
    Array {
        items: &'a [StrictJsonValue],
        next_index: usize,
        out: Vec<StrictJsonValue>,
    },
    Object {
        entries: &'a [(String, StrictJsonValue)],
        index: &'a HashMap<String, usize>,
        next_index: usize,
        pending_key: Option<&'a str>,
        out: Vec<(String, StrictJsonValue)>,
    },
}

impl Clone for StrictJsonValue {
    fn clone(&self) -> Self {
        let mut frames: Vec<CloneFrame<'_>> = Vec::new();
        let mut current = self;
        loop {
            let mut produced = match current {
                Self::Null => Self::Null,
                Self::Bool(flag) => Self::Bool(*flag),
                Self::Number(number) => Self::Number(number.clone()),
                Self::String(text) => Self::String(text.clone()),
                Self::Array(items) => {
                    if let Some(first) = items.first() {
                        frames.push(CloneFrame::Array {
                            items: items.as_slice(),
                            next_index: 1,
                            out: Vec::with_capacity(items.len()),
                        });
                        current = first;
                        continue;
                    }
                    Self::Array(Vec::new())
                }
                Self::Object(object) => {
                    let entries = object.entries();
                    if let Some((first_key, first_value)) = entries.first() {
                        frames.push(CloneFrame::Object {
                            entries,
                            index: &object.index,
                            next_index: 1,
                            pending_key: Some(first_key.as_str()),
                            out: Vec::with_capacity(entries.len()),
                        });
                        current = first_value;
                        continue;
                    }
                    Self::Object(StrictJsonObject::new())
                }
            };

            loop {
                let Some(frame) = frames.last_mut() else {
                    return produced;
                };
                match frame {
                    CloneFrame::Array {
                        items,
                        next_index,
                        out,
                    } => {
                        out.push(produced);
                        if let Some(next_item) = items.get(*next_index) {
                            *next_index += 1;
                            current = next_item;
                            break;
                        }
                        let finished = mem::take(out);
                        frames.pop();
                        produced = Self::Array(finished);
                    }
                    CloneFrame::Object {
                        entries,
                        index,
                        next_index,
                        pending_key,
                        out,
                    } => {
                        if let Some(key) = pending_key.take() {
                            out.push((key.to_owned(), produced));
                        }
                        if let Some((next_key, next_value)) = entries.get(*next_index) {
                            *next_index += 1;
                            *pending_key = Some(next_key.as_str());
                            current = next_value;
                            break;
                        }
                        let finished = mem::take(out);
                        let cloned_index = (*index).clone();
                        frames.pop();
                        produced = Self::Object(StrictJsonObject {
                            entries: finished,
                            index: cloned_index,
                        });
                    }
                }
            }
        }
    }
}

enum DebugFrame<'a> {
    Array {
        items: &'a [StrictJsonValue],
        next_index: usize,
    },
    Object {
        entries: &'a [(String, StrictJsonValue)],
        next_index: usize,
        closing: &'static str,
    },
}

fn fmt_debug_loop<'a>(
    mut current: &'a StrictJsonValue,
    frames: &mut Vec<DebugFrame<'a>>,
    f: &mut fmt::Formatter<'_>,
) -> fmt::Result {
    loop {
        match current {
            StrictJsonValue::Null => f.write_str("Null")?,
            StrictJsonValue::Bool(flag) => write!(f, "Bool({flag:?})")?,
            StrictJsonValue::Number(number) => write!(f, "Number({number:?})")?,
            StrictJsonValue::String(text) => write!(f, "String({text:?})")?,
            StrictJsonValue::Array(items) => {
                if let Some(first) = items.first() {
                    f.write_str("Array([")?;
                    frames.push(DebugFrame::Array {
                        items: items.as_slice(),
                        next_index: 1,
                    });
                    current = first;
                    continue;
                }
                f.write_str("Array([])")?;
            }
            StrictJsonValue::Object(object) => {
                let entries = object.entries();
                if let Some((first_key, first_value)) = entries.first() {
                    f.write_str("Object({")?;
                    write!(f, "{first_key:?}: ")?;
                    frames.push(DebugFrame::Object {
                        entries,
                        next_index: 1,
                        closing: "})",
                    });
                    current = first_value;
                    continue;
                }
                f.write_str("Object({})")?;
            }
        }

        loop {
            let Some(frame) = frames.last_mut() else {
                return Ok(());
            };
            match frame {
                DebugFrame::Array { items, next_index } => {
                    if let Some(next_item) = items.get(*next_index) {
                        f.write_str(", ")?;
                        *next_index += 1;
                        current = next_item;
                        break;
                    }
                    f.write_str("])")?;
                    frames.pop();
                }
                DebugFrame::Object {
                    entries,
                    next_index,
                    closing,
                } => {
                    if let Some((next_key, next_value)) = entries.get(*next_index) {
                        write!(f, ", {next_key:?}: ")?;
                        *next_index += 1;
                        current = next_value;
                        break;
                    }
                    f.write_str(closing)?;
                    frames.pop();
                }
            }
        }
    }
}

impl fmt::Debug for StrictJsonValue {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut frames = Vec::new();
        fmt_debug_loop(self, &mut frames, f)
    }
}

pub(crate) fn parse_json_str(
    text: &str,
    float_mode: FloatMode,
) -> std::result::Result<StrictJsonValue, StrictJsonError> {
    if text.starts_with('\u{FEFF}') {
        return Err(StrictJsonError::Syntax);
    }
    Parser::new(text.as_bytes(), float_mode).parse_document()
}

pub(crate) fn parse_json_bytes(
    bytes: &[u8],
    float_mode: FloatMode,
) -> std::result::Result<StrictJsonValue, StrictJsonError> {
    let utf8 = decode_json_bytes(bytes)?;
    Parser::new(&utf8, float_mode).parse_document()
}

fn take_object(
    mut value: StrictJsonValue,
) -> std::result::Result<StrictJsonObject, StrictJsonError> {
    match &mut value {
        StrictJsonValue::Object(object) => Ok(mem::take(object)),
        _ => Err(StrictJsonError::NotObject),
    }
}

pub(crate) fn parse_json_object_str(
    text: &str,
    float_mode: FloatMode,
) -> std::result::Result<StrictJsonObject, StrictJsonError> {
    take_object(parse_json_str(text, float_mode)?)
}

pub(crate) fn parse_json_object_bytes(
    bytes: &[u8],
    float_mode: FloatMode,
) -> std::result::Result<StrictJsonObject, StrictJsonError> {
    take_object(parse_json_bytes(bytes, float_mode)?)
}

enum BuildFrame<'a> {
    Array {
        items: &'a [StrictJsonValue],
        next_index: usize,
        out: Vec<serde_json::Value>,
    },
    Object {
        entries: &'a [(String, StrictJsonValue)],
        next_index: usize,
        pending_key: Option<&'a str>,
        out: serde_json::Map<String, serde_json::Value>,
    },
}

pub(crate) fn to_serde_value(value: &StrictJsonValue) -> Result<serde_json::Value> {
    let mut frames: Vec<BuildFrame<'_>> = Vec::new();
    let mut current = value;
    loop {
        let mut produced = match current {
            StrictJsonValue::Null => serde_json::Value::Null,
            StrictJsonValue::Bool(flag) => serde_json::Value::Bool(*flag),
            StrictJsonValue::String(text) => serde_json::Value::String(text.clone()),
            StrictJsonValue::Number(number) => serde_json::Value::Number(to_serde_number(number)?),
            StrictJsonValue::Array(items) => {
                if let Some(first) = items.first() {
                    frames.push(BuildFrame::Array {
                        items: items.as_slice(),
                        next_index: 1,
                        out: Vec::with_capacity(items.len()),
                    });
                    current = first;
                    continue;
                }
                serde_json::Value::Array(Vec::new())
            }
            StrictJsonValue::Object(object) => {
                let entries = object.entries();
                if let Some((first_key, first_value)) = entries.first() {
                    frames.push(BuildFrame::Object {
                        entries,
                        next_index: 1,
                        pending_key: Some(first_key.as_str()),
                        out: serde_json::Map::with_capacity(entries.len()),
                    });
                    current = first_value;
                    continue;
                }
                serde_json::Value::Object(serde_json::Map::new())
            }
        };

        loop {
            let Some(frame) = frames.last_mut() else {
                return Ok(produced);
            };
            match frame {
                BuildFrame::Array {
                    items,
                    next_index,
                    out,
                } => {
                    out.push(produced);
                    if let Some(next_item) = items.get(*next_index) {
                        *next_index += 1;
                        current = next_item;
                        break;
                    }
                    let finished = mem::take(out);
                    frames.pop();
                    produced = serde_json::Value::Array(finished);
                }
                BuildFrame::Object {
                    entries,
                    next_index,
                    pending_key,
                    out,
                } => {
                    if let Some(key) = pending_key.take() {
                        out.insert(key.to_owned(), produced);
                    }
                    if let Some((next_key, next_value)) = entries.get(*next_index) {
                        *next_index += 1;
                        *pending_key = Some(next_key.as_str());
                        current = next_value;
                        break;
                    }
                    let finished = mem::take(out);
                    frames.pop();
                    produced = serde_json::Value::Object(finished);
                }
            }
        }
    }
}

fn to_serde_number(number: &StrictJsonNumber) -> Result<serde_json::Number> {
    if number.is_integer {
        if let Ok(value) = number.raw.parse::<i64>() {
            return Ok(serde_json::Number::from(value));
        }
        if let Ok(value) = number.raw.parse::<u64>() {
            return Ok(serde_json::Number::from(value));
        }
    }
    serde_json::Number::from_f64(number.float_value)
        .ok_or_else(|| CamlockError::new(ErrorCode::InvalidStructuredOutput))
}

#[derive(Clone, Copy)]
enum TextEncoding {
    Utf8,
    Utf16 { big_endian: bool },
    Utf32 { big_endian: bool },
}

fn decode_json_bytes(bytes: &[u8]) -> std::result::Result<Vec<u8>, StrictJsonError> {
    let (encoding, bom_len) = detect_encoding(bytes);
    let body = bytes.get(bom_len..).unwrap_or(&[]);
    match encoding {
        TextEncoding::Utf8 => {
            std::str::from_utf8(body).map_err(|_| StrictJsonError::Encoding)?;
            Ok(body.to_vec())
        }
        TextEncoding::Utf16 { big_endian } => transcode_utf16(body, big_endian),
        TextEncoding::Utf32 { big_endian } => transcode_utf32(body, big_endian),
    }
}

fn detect_encoding(bytes: &[u8]) -> (TextEncoding, usize) {
    if bytes.starts_with(&[0x00, 0x00, 0xFE, 0xFF]) {
        return (TextEncoding::Utf32 { big_endian: true }, 4);
    }
    if bytes.starts_with(&[0xFF, 0xFE, 0x00, 0x00]) {
        return (TextEncoding::Utf32 { big_endian: false }, 4);
    }
    if bytes.starts_with(&[0xFE, 0xFF]) {
        return (TextEncoding::Utf16 { big_endian: true }, 2);
    }
    if bytes.starts_with(&[0xFF, 0xFE]) {
        return (TextEncoding::Utf16 { big_endian: false }, 2);
    }
    if bytes.starts_with(&[0xEF, 0xBB, 0xBF]) {
        return (TextEncoding::Utf8, 3);
    }
    match bytes {
        [0, 0, _, _, ..] => (TextEncoding::Utf32 { big_endian: true }, 0),
        [0, _, _, _, ..] | [0, _] => (TextEncoding::Utf16 { big_endian: true }, 0),
        [_, 0, 0, 0, ..] => (TextEncoding::Utf32 { big_endian: false }, 0),
        [_, 0, _, _, ..] | [_, 0] => (TextEncoding::Utf16 { big_endian: false }, 0),
        _ => (TextEncoding::Utf8, 0),
    }
}

fn transcode_utf16(
    bytes: &[u8],
    big_endian: bool,
) -> std::result::Result<Vec<u8>, StrictJsonError> {
    let (pairs, remainder) = bytes.as_chunks::<2>();
    if !remainder.is_empty() {
        return Err(StrictJsonError::Encoding);
    }
    let decode = if big_endian {
        u16::from_be_bytes
    } else {
        u16::from_le_bytes
    };
    let mut chunks = pairs.iter().copied();
    let mut output = Vec::with_capacity(pairs.len());
    let mut scratch = [0_u8; 4];
    while let Some(pair) = chunks.next() {
        let unit = decode(pair);
        let ch = match unit {
            0xD800..=0xDBFF => {
                let low_pair = chunks.next().ok_or(StrictJsonError::Encoding)?;
                decode_surrogate_pair(u32::from(unit), u32::from(decode(low_pair)))?
            }
            0xDC00..=0xDFFF => return Err(StrictJsonError::Encoding),
            _ => char::from_u32(u32::from(unit)).ok_or(StrictJsonError::Encoding)?,
        };
        output.extend_from_slice(ch.encode_utf8(&mut scratch).as_bytes());
    }
    Ok(output)
}

fn transcode_utf32(
    bytes: &[u8],
    big_endian: bool,
) -> std::result::Result<Vec<u8>, StrictJsonError> {
    let (quads, remainder) = bytes.as_chunks::<4>();
    if !remainder.is_empty() {
        return Err(StrictJsonError::Encoding);
    }
    let decode = if big_endian {
        u32::from_be_bytes
    } else {
        u32::from_le_bytes
    };
    let mut output = Vec::with_capacity(quads.len());
    let mut scratch = [0_u8; 4];
    for &raw in quads {
        let ch = char::from_u32(decode(raw)).ok_or(StrictJsonError::Encoding)?;
        output.extend_from_slice(ch.encode_utf8(&mut scratch).as_bytes());
    }
    Ok(output)
}

fn decode_surrogate_pair(high: u32, low: u32) -> std::result::Result<char, StrictJsonError> {
    if !(0xDC00..=0xDFFF).contains(&low) {
        return Err(StrictJsonError::Encoding);
    }
    let scalar = 0x10000 + ((high - 0xD800) << 10) + (low - 0xDC00);
    char::from_u32(scalar).ok_or(StrictJsonError::Encoding)
}

enum ParseFrame {
    Array(Vec<StrictJsonValue>),
    Object {
        object: StrictJsonObject,
        key: String,
    },
}

enum Opened {
    Frame(ParseFrame),
    Empty(StrictJsonValue),
}

struct Parser<'a> {
    bytes: &'a [u8],
    float_mode: FloatMode,
    position: usize,
}

impl<'a> Parser<'a> {
    const fn new(bytes: &'a [u8], float_mode: FloatMode) -> Self {
        Self {
            bytes,
            float_mode,
            position: 0,
        }
    }

    fn peek(&self) -> Option<u8> {
        self.bytes.get(self.position).copied()
    }

    fn parse_document(&mut self) -> std::result::Result<StrictJsonValue, StrictJsonError> {
        self.skip_whitespace();
        let value = self.parse_value()?;
        self.skip_whitespace();
        if self.position != self.bytes.len() {
            return Err(StrictJsonError::Syntax);
        }
        Ok(value)
    }

    fn skip_whitespace(&mut self) {
        while matches!(self.peek(), Some(b' ' | b'\t' | b'\n' | b'\r')) {
            self.position += 1;
        }
    }

    fn expect(&mut self, expected: u8) -> std::result::Result<(), StrictJsonError> {
        if self.peek() != Some(expected) {
            return Err(StrictJsonError::Syntax);
        }
        self.position += 1;
        Ok(())
    }

    fn parse_value(&mut self) -> std::result::Result<StrictJsonValue, StrictJsonError> {
        let mut frames: Vec<ParseFrame> = Vec::new();
        'reading: loop {
            let mut value = match self.open(frames.len())? {
                Some(Opened::Frame(frame)) => {
                    frames.push(frame);
                    continue 'reading;
                }
                Some(Opened::Empty(empty)) => empty,
                None => self.parse_scalar()?,
            };
            while let Some(mut frame) = frames.pop() {
                let is_object = match &mut frame {
                    ParseFrame::Array(items) => {
                        items.push(value);
                        false
                    }
                    ParseFrame::Object { object, key } => {
                        object.insert(mem::take(key), value)?;
                        true
                    }
                };
                self.skip_whitespace();
                if self.peek() == Some(b',') {
                    self.position += 1;
                    self.skip_whitespace();
                    if let ParseFrame::Object { key, .. } = &mut frame {
                        *key = self.parse_key()?;
                    }
                    frames.push(frame);
                    continue 'reading;
                }
                self.expect(if is_object { b'}' } else { b']' })?;
                value = match frame {
                    ParseFrame::Array(items) => StrictJsonValue::Array(items),
                    ParseFrame::Object { object, .. } => StrictJsonValue::Object(object),
                };
            }
            return Ok(value);
        }
    }

    fn open(&mut self, depth: usize) -> std::result::Result<Option<Opened>, StrictJsonError> {
        let is_object = match self.peek() {
            Some(b'[') => false,
            Some(b'{') => true,
            _ => return Ok(None),
        };
        if depth >= MAX_JSON_DEPTH {
            return Err(StrictJsonError::Depth);
        }
        self.position += 1;
        self.skip_whitespace();
        let close = if is_object { b'}' } else { b']' };
        if self.peek() == Some(close) {
            self.position += 1;
            let empty = if is_object {
                StrictJsonValue::Object(StrictJsonObject::new())
            } else {
                StrictJsonValue::Array(Vec::new())
            };
            return Ok(Some(Opened::Empty(empty)));
        }
        let frame = if is_object {
            ParseFrame::Object {
                object: StrictJsonObject::new(),
                key: self.parse_key()?,
            }
        } else {
            ParseFrame::Array(Vec::new())
        };
        Ok(Some(Opened::Frame(frame)))
    }

    fn parse_key(&mut self) -> std::result::Result<String, StrictJsonError> {
        if self.peek() != Some(b'"') {
            return Err(StrictJsonError::Syntax);
        }
        let key = self.parse_string()?;
        self.skip_whitespace();
        self.expect(b':')?;
        self.skip_whitespace();
        Ok(key)
    }

    fn is_nonfinite_literal(&self) -> bool {
        let Some(rest) = self.bytes.get(self.position..) else {
            return false;
        };
        [
            b"NaN".as_slice(),
            b"Infinity".as_slice(),
            b"-Infinity".as_slice(),
        ]
        .into_iter()
        .any(|token| {
            rest.starts_with(token)
                && matches!(
                    rest.get(token.len()),
                    None | Some(b' ' | b'\t' | b'\n' | b'\r' | b',' | b']' | b'}')
                )
        })
    }

    fn parse_scalar(&mut self) -> std::result::Result<StrictJsonValue, StrictJsonError> {
        if self.is_nonfinite_literal() {
            return Err(StrictJsonError::NonFinite);
        }
        match self.peek() {
            Some(b'"') => self.parse_string().map(StrictJsonValue::String),
            Some(b't') => {
                self.parse_literal(b"true")?;
                Ok(StrictJsonValue::Bool(true))
            }
            Some(b'f') => {
                self.parse_literal(b"false")?;
                Ok(StrictJsonValue::Bool(false))
            }
            Some(b'n') => {
                self.parse_literal(b"null")?;
                Ok(StrictJsonValue::Null)
            }
            _ => self.parse_number().map(StrictJsonValue::Number),
        }
    }

    fn parse_literal(&mut self, expected: &[u8]) -> std::result::Result<(), StrictJsonError> {
        let rest = self
            .bytes
            .get(self.position..)
            .ok_or(StrictJsonError::Syntax)?;
        if !rest.starts_with(expected) {
            return Err(StrictJsonError::Syntax);
        }
        self.position += expected.len();
        Ok(())
    }

    fn parse_number(&mut self) -> std::result::Result<StrictJsonNumber, StrictJsonError> {
        let start = self.position;
        if self.peek() == Some(b'-') {
            self.position += 1;
        }
        let integer_start = self.position;
        if self.peek() == Some(b'0') {
            self.position += 1;
        } else {
            self.require_digits()?;
        }
        let integer_digits = self.position - integer_start;
        let mut is_integer = true;
        if self.peek() == Some(b'.') {
            is_integer = false;
            self.position += 1;
            self.require_digits()?;
        }
        if matches!(self.peek(), Some(b'e' | b'E')) {
            is_integer = false;
            self.position += 1;
            if matches!(self.peek(), Some(b'+' | b'-')) {
                self.position += 1;
            }
            self.require_digits()?;
        }
        if is_integer && integer_digits > MAX_INTEGER_DIGITS {
            return Err(StrictJsonError::IntegerTooLong);
        }
        let raw_bytes = self
            .bytes
            .get(start..self.position)
            .ok_or(StrictJsonError::Syntax)?;
        let raw = std::str::from_utf8(raw_bytes)
            .map_err(|_| StrictJsonError::Syntax)?
            .to_owned();
        let float_value = raw.parse::<f64>().map_err(|_| StrictJsonError::Syntax)?;
        if !is_integer && self.float_mode == FloatMode::Finite && !float_value.is_finite() {
            return Err(StrictJsonError::NonFinite);
        }
        Ok(StrictJsonNumber {
            raw,
            is_integer,
            float_value,
        })
    }

    fn skip_digits(&mut self) {
        while self.peek().is_some_and(|byte| byte.is_ascii_digit()) {
            self.position += 1;
        }
    }

    fn require_digits(&mut self) -> std::result::Result<(), StrictJsonError> {
        if !self.peek().is_some_and(|byte| byte.is_ascii_digit()) {
            return Err(StrictJsonError::Syntax);
        }
        self.skip_digits();
        Ok(())
    }

    fn parse_string(&mut self) -> std::result::Result<String, StrictJsonError> {
        self.position += 1;
        let mut buffer = Vec::new();
        loop {
            let byte = self.peek().ok_or(StrictJsonError::Syntax)?;
            self.position += 1;
            match byte {
                b'"' => return String::from_utf8(buffer).map_err(|_| StrictJsonError::Encoding),
                b'\\' => self.parse_escape(&mut buffer)?,
                0x00..=0x1F => return Err(StrictJsonError::Syntax),
                _ => buffer.push(byte),
            }
        }
    }

    fn parse_escape(&mut self, buffer: &mut Vec<u8>) -> std::result::Result<(), StrictJsonError> {
        let byte = self.peek().ok_or(StrictJsonError::Syntax)?;
        self.position += 1;
        let replacement = match byte {
            b'"' => Some(b'"'),
            b'\\' => Some(b'\\'),
            b'/' => Some(b'/'),
            b'b' => Some(0x08),
            b'f' => Some(0x0C),
            b'n' => Some(0x0A),
            b'r' => Some(0x0D),
            b't' => Some(0x09),
            _ => None,
        };
        if let Some(ch) = replacement {
            buffer.push(ch);
            return Ok(());
        }
        if byte != b'u' {
            return Err(StrictJsonError::Syntax);
        }
        let ch = self.parse_unicode_escape()?;
        let mut scratch = [0_u8; 4];
        buffer.extend_from_slice(ch.encode_utf8(&mut scratch).as_bytes());
        Ok(())
    }

    fn parse_unicode_escape(&mut self) -> std::result::Result<char, StrictJsonError> {
        let unit = self.parse_hex4()?;
        match unit {
            0xD800..=0xDBFF => {
                let rest = self
                    .bytes
                    .get(self.position..)
                    .ok_or(StrictJsonError::Encoding)?;
                if !rest.starts_with(b"\\u") {
                    return Err(StrictJsonError::Encoding);
                }
                self.position += 2;
                let low = self.parse_hex4()?;
                decode_surrogate_pair(unit, low)
            }
            0xDC00..=0xDFFF => Err(StrictJsonError::Encoding),
            _ => char::from_u32(unit).ok_or(StrictJsonError::Encoding),
        }
    }

    fn parse_hex4(&mut self) -> std::result::Result<u32, StrictJsonError> {
        let end = self
            .position
            .checked_add(4)
            .ok_or(StrictJsonError::Syntax)?;
        let digits = self
            .bytes
            .get(self.position..end)
            .ok_or(StrictJsonError::Syntax)?;
        let mut value: u32 = 0;
        for &byte in digits {
            let digit = hex_digit(byte).ok_or(StrictJsonError::Syntax)?;
            value = (value << 4) | digit;
        }
        self.position = end;
        Ok(value)
    }
}

const fn hex_digit(byte: u8) -> Option<u32> {
    match byte {
        b'0'..=b'9' => Some((byte - b'0') as u32),
        b'a'..=b'f' => Some((byte - b'a' + 10) as u32),
        b'A'..=b'F' => Some((byte - b'A' + 10) as u32),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_duplicate_keys_at_root_and_nested_including_escapes() {
        assert_eq!(
            parse_json_str(r#"{"a":1,"a":2}"#, FloatMode::Finite).err(),
            Some(StrictJsonError::DuplicateKey)
        );
        assert_eq!(
            parse_json_str(r#"{"nested":{"a":1,"\u0061":2}}"#, FloatMode::Finite).err(),
            Some(StrictJsonError::DuplicateKey)
        );
        assert_eq!(
            parse_json_str(r#"{"\u0061":1,"a":2}"#, FloatMode::Finite).err(),
            Some(StrictJsonError::DuplicateKey)
        );
    }

    #[test]
    fn rejects_trailing_tokens_control_chars_non_finite_and_bom() {
        assert_eq!(
            parse_json_str("{} []", FloatMode::Finite).err(),
            Some(StrictJsonError::Syntax)
        );
        assert_eq!(
            parse_json_str("\"\x00\"", FloatMode::Finite).err(),
            Some(StrictJsonError::Syntax)
        );
        assert_eq!(
            parse_json_str("\"\n\"", FloatMode::Finite).err(),
            Some(StrictJsonError::Syntax)
        );
        assert_eq!(
            parse_json_str("\u{FEFF}{}", FloatMode::Finite).err(),
            Some(StrictJsonError::Syntax)
        );
        assert_eq!(
            parse_json_str("NaN", FloatMode::Finite).err(),
            Some(StrictJsonError::NonFinite)
        );
        assert_eq!(
            parse_json_str("Infinity", FloatMode::Finite).err(),
            Some(StrictJsonError::NonFinite)
        );
        assert_eq!(
            parse_json_str("-Infinity", FloatMode::Finite).err(),
            Some(StrictJsonError::NonFinite)
        );
        assert_eq!(
            parse_json_str("[NaN]", FloatMode::Finite).err(),
            Some(StrictJsonError::NonFinite)
        );
        assert_eq!(
            parse_json_str(r#"{"a":-Infinity}"#, FloatMode::Finite).err(),
            Some(StrictJsonError::NonFinite)
        );
        for invalid in [
            "Nope",
            "Invalid",
            "-Id",
            "NaNfoo",
            "Infinity1",
            "-InfinityBar",
        ] {
            assert_eq!(
                parse_json_str(invalid, FloatMode::Finite).err(),
                Some(StrictJsonError::Syntax),
                "expected syntax error for {invalid}"
            );
        }
        assert_eq!(
            parse_json_str("1e309", FloatMode::Finite).err(),
            Some(StrictJsonError::NonFinite)
        );
        let overflowed = parse_json_str("1e309", FloatMode::AllowOverflow);
        assert!(matches!(
            overflowed,
            Ok(StrictJsonValue::Number(ref n)) if n.float_value.is_infinite()
        ));
    }

    #[test]
    fn rejects_unpaired_surrogates_and_accepts_valid_pairs() {
        for bad in [
            r#""\uD800""#,
            r#""\uDC00""#,
            r#""\uD800x""#,
            r#""\uD800\u0041""#,
            r#""\uD800\uD800\uDC00""#,
        ] {
            assert_eq!(
                parse_json_str(bad, FloatMode::Finite).err(),
                Some(StrictJsonError::Encoding),
                "expected encoding error for {bad}"
            );
        }
        let ok = parse_json_str(r#""\uD83D\uDE00""#, FloatMode::Finite);
        assert!(matches!(ok, Ok(StrictJsonValue::String(ref s)) if s == "😀"));
    }

    fn assert_number_one(bytes: &[u8]) {
        assert!(matches!(
            parse_json_bytes(bytes, FloatMode::Finite),
            Ok(StrictJsonValue::Number(ref n)) if n.raw == "1"
        ));
    }

    #[test]
    fn decodes_utf8_utf16_and_utf32_encodings_safely() {
        let utf8_bom = [0xEF, 0xBB, 0xBF, b'{', b'"', b'k', b'"', b':', b'1', b'}'];
        let parsed = parse_json_object_bytes(&utf8_bom, FloatMode::Finite);
        assert!(parsed.is_ok_and(|obj| {
            !obj.is_empty()
                && obj.len() == 1
                && obj.contains_key("k")
                && obj.iter().next().is_some_and(|(key, _)| key == "k")
        }));

        let wide_be_object: Vec<u8> = std::iter::once(0xFEFF_u16)
            .chain("{\"a\":1}".encode_utf16())
            .flat_map(u16::to_be_bytes)
            .collect();
        assert!(parse_json_object_bytes(&wide_be_object, FloatMode::Finite).is_ok());

        let cases: [Vec<u8>; 7] = [
            std::iter::once(0xFEFF_u16)
                .chain("1".encode_utf16())
                .flat_map(u16::to_le_bytes)
                .collect(),
            std::iter::once(0xFEFF_u32)
                .chain("1".chars().map(u32::from))
                .flat_map(u32::to_be_bytes)
                .collect(),
            std::iter::once(0xFEFF_u32)
                .chain("1".chars().map(u32::from))
                .flat_map(u32::to_le_bytes)
                .collect(),
            "1".encode_utf16().flat_map(u16::to_be_bytes).collect(),
            "1".encode_utf16().flat_map(u16::to_le_bytes).collect(),
            "1".chars()
                .map(u32::from)
                .flat_map(u32::to_be_bytes)
                .collect(),
            "1".chars()
                .map(u32::from)
                .flat_map(u32::to_le_bytes)
                .collect(),
        ];
        for encoded in &cases {
            assert_number_one(encoded);
        }

        let wide_emoji: Vec<u8> = std::iter::once(0xFEFF_u16)
            .chain("\"😀\"".encode_utf16())
            .flat_map(u16::to_le_bytes)
            .collect();
        assert!(matches!(
            parse_json_bytes(&wide_emoji, FloatMode::Finite),
            Ok(StrictJsonValue::String(ref s)) if s == "😀"
        ));

        for empty_or_short in [
            &[][..],
            &[0x00][..],
            &[0xFE, 0xFF][..],
            &[0xFF, 0xFE][..],
            &[0xEF, 0xBB, 0xBF][..],
            &[0xFF, 0xFE, 0x00, 0x00][..],
            &[0x00, 0x00, 0xFE, 0xFF][..],
        ] {
            assert_eq!(
                parse_json_bytes(empty_or_short, FloatMode::Finite).err(),
                Some(StrictJsonError::Syntax)
            );
        }
    }

    #[test]
    fn rejects_byte_decoding_errors_and_double_boms() {
        let double_boms: [Vec<u8>; 5] = [
            vec![0xEF, 0xBB, 0xBF, 0xEF, 0xBB, 0xBF, b'{', b'}'],
            [0xFEFF_u16, 0xFEFF_u16]
                .into_iter()
                .chain("{}".encode_utf16())
                .flat_map(u16::to_be_bytes)
                .collect(),
            [0xFEFF_u16, 0xFEFF_u16]
                .into_iter()
                .chain("{}".encode_utf16())
                .flat_map(u16::to_le_bytes)
                .collect(),
            [0xFEFF_u32, 0xFEFF_u32]
                .into_iter()
                .chain("{}".chars().map(u32::from))
                .flat_map(u32::to_be_bytes)
                .collect(),
            [0xFEFF_u32, 0xFEFF_u32]
                .into_iter()
                .chain("{}".chars().map(u32::from))
                .flat_map(u32::to_le_bytes)
                .collect(),
        ];
        for bytes in &double_boms {
            assert_eq!(
                parse_json_bytes(bytes, FloatMode::Finite).err(),
                Some(StrictJsonError::Syntax)
            );
        }

        assert_eq!(
            parse_json_bytes(&[0x00, 0x00], FloatMode::Finite).err(),
            Some(StrictJsonError::Syntax)
        );

        for invalid_encoding in [
            &[0xFF][..],
            &[b'"', 0xFF, b'"'][..],
            &[0xFE, 0xFF, 0x00, b'1', 0x00][..],
            &[0xFF, 0xFE, b'1'][..],
            &[0x00, b'{', 0x00, b'}', 0x00][..],
            &[0x00, 0x00, 0xFE, 0xFF, 0x00, 0x00][..],
            &[0xFF, 0xFE, 0x00, 0x00, b'1', 0x00][..],
            &[0x00, 0x00, 0x00, b'1', 0x00][..],
            &[0xFE, 0xFF, 0xD8, 0x00][..],
            &[0xFE, 0xFF, 0xD8, 0x00, 0x00, 0x41][..],
            &[0xFF, 0xFE, 0x00, 0xDC][..],
            &[0x00, 0x00, 0xFE, 0xFF, 0x00, 0x00, 0xD8, 0x00][..],
            &[0xFF, 0xFE, 0x00, 0x00, 0x00, 0x00, 0x11, 0x00][..],
            &[0xFF, 0xFE, 0x00][..],
        ] {
            assert_eq!(
                parse_json_bytes(invalid_encoding, FloatMode::Finite).err(),
                Some(StrictJsonError::Encoding),
                "expected encoding error for {invalid_encoding:02X?}"
            );
        }
    }

    #[test]
    fn enforces_depth_and_integer_digit_limits_without_stack_overflow() -> Result<()> {
        let depth_1000 = format!("{}{}", "[".repeat(1000), "]".repeat(1000));
        let depth_1001 = format!("{}{}", "[".repeat(1001), "]".repeat(1001));
        assert_eq!(
            parse_json_str(&depth_1001, FloatMode::Finite).err(),
            Some(StrictJsonError::Depth)
        );

        let deep_obj = format!("{}1{}", r#"{"a":"#.repeat(1000), "}".repeat(1000));
        let handle = std::thread::Builder::new()
            .stack_size(2 * 1024 * 1024)
            .spawn(move || -> Result<()> {
                let parsed = parse_json_str(&depth_1000, FloatMode::Finite)
                    .map_err(|_| CamlockError::new(ErrorCode::InvalidRequest))?;
                let cloned = parsed.clone();
                let formatted = format!("{cloned:?}");
                assert!(formatted.starts_with("Array(["));
                let converted = to_serde_value(&cloned)?;
                let mut cursor = &converted;
                for _ in 0..999 {
                    cursor = cursor
                        .as_array()
                        .and_then(|items| items.first())
                        .ok_or_else(|| CamlockError::new(ErrorCode::InvalidStructuredOutput))?;
                }
                let leaf = cursor
                    .as_array()
                    .ok_or_else(|| CamlockError::new(ErrorCode::InvalidStructuredOutput))?;
                let empty: [serde_json::Value; 0] = [];
                assert_eq!(leaf.as_slice(), empty);
                drop(cloned);
                drop(parsed);

                let parsed_obj = parse_json_str(&deep_obj, FloatMode::Finite)
                    .map_err(|_| CamlockError::new(ErrorCode::InvalidRequest))?;
                let cloned_obj = parsed_obj.clone();
                let formatted_obj = format!("{cloned_obj:?}");
                assert!(formatted_obj.starts_with("Object({\"a\": "));
                let converted_obj = to_serde_value(&cloned_obj)?;
                let mut obj_cursor = &converted_obj;
                for _ in 0..1000 {
                    obj_cursor = obj_cursor
                        .as_object()
                        .and_then(|map| map.get("a"))
                        .ok_or_else(|| CamlockError::new(ErrorCode::InvalidStructuredOutput))?;
                }
                assert_eq!(obj_cursor.as_i64(), Some(1));
                drop(cloned_obj);
                drop(parsed_obj);
                Ok(())
            })
            .map_err(|_| CamlockError::new(ErrorCode::ValidationUnavailable))?;
        let outcome = handle
            .join()
            .map_err(|_| CamlockError::new(ErrorCode::ValidationUnavailable))?;
        assert_eq!(outcome, Ok(()));

        let too_deep_obj = format!("{}1{}", r#"{"a":"#.repeat(1001), "}".repeat(1001));
        assert_eq!(
            parse_json_str(&too_deep_obj, FloatMode::Finite).err(),
            Some(StrictJsonError::Depth)
        );

        let int_4300 = "9".repeat(4300);
        let int_4301 = "9".repeat(4301);
        assert!(matches!(
            parse_json_str(&int_4300, FloatMode::Finite),
            Ok(StrictJsonValue::Number(ref n)) if n.is_integer && n.raw.len() == 4300
        ));
        assert_eq!(
            parse_json_str(&int_4301, FloatMode::Finite).err(),
            Some(StrictJsonError::IntegerTooLong)
        );
        Ok(())
    }

    #[test]
    fn to_serde_value_preserves_exact_integers_and_rejects_non_finite() -> Result<()> {
        let i64_min = parse_json_str("-9223372036854775808", FloatMode::Finite)
            .map_err(|_| CamlockError::new(ErrorCode::InvalidRequest))?;
        assert_eq!(to_serde_value(&i64_min)?.as_i64(), Some(i64::MIN));

        let u64_max = parse_json_str("18446744073709551615", FloatMode::Finite)
            .map_err(|_| CamlockError::new(ErrorCode::InvalidRequest))?;
        assert_eq!(to_serde_value(&u64_max)?.as_u64(), Some(u64::MAX));

        let above_u64_max = parse_json_str("18446744073709551616", FloatMode::Finite)
            .map_err(|_| CamlockError::new(ErrorCode::InvalidRequest))?;
        let above_u64_value = to_serde_value(&above_u64_max)?;
        assert_eq!(above_u64_value.as_u64(), None);
        assert_eq!(above_u64_value.as_i64(), None);
        assert_eq!(above_u64_value.as_f64(), Some(18_446_744_073_709_551_616.0));

        let below_i64_min = parse_json_str("-9223372036854775809", FloatMode::Finite)
            .map_err(|_| CamlockError::new(ErrorCode::InvalidRequest))?;
        let below_i64_value = to_serde_value(&below_i64_min)?;
        assert_eq!(below_i64_value.as_i64(), None);
        assert_eq!(below_i64_value.as_u64(), None);
        assert_eq!(below_i64_value.as_f64(), Some(-9_223_372_036_854_775_809.0));

        let finite_float = parse_json_str("1.25", FloatMode::Finite)
            .map_err(|_| CamlockError::new(ErrorCode::InvalidRequest))?;
        assert_eq!(to_serde_value(&finite_float)?.as_f64(), Some(1.25));

        let structured = parse_json_str(
            r#"{"first":1,"second":[true,null,"hi",1.25],"third":{"nested":42}}"#,
            FloatMode::Finite,
        )
        .map_err(|_| CamlockError::new(ErrorCode::InvalidRequest))?;
        assert_eq!(
            to_serde_value(&structured)?,
            serde_json::json!({
                "first": 1,
                "second": [true, null, "hi", 1.25],
                "third": {"nested": 42}
            })
        );

        let huge_int = parse_json_str(&"1".repeat(311), FloatMode::Finite)
            .map_err(|_| CamlockError::new(ErrorCode::InvalidRequest))?;
        assert_eq!(
            to_serde_value(&huge_int),
            Err(CamlockError::new(ErrorCode::InvalidStructuredOutput))
        );

        let overflow_float = parse_json_str("1e309", FloatMode::AllowOverflow)
            .map_err(|_| CamlockError::new(ErrorCode::InvalidRequest))?;
        assert_eq!(
            to_serde_value(&overflow_float),
            Err(CamlockError::new(ErrorCode::InvalidStructuredOutput))
        );
        Ok(())
    }

    #[test]
    fn value_accessors_match_variants() -> std::result::Result<(), StrictJsonError> {
        let parsed = parse_json_str(
            r#"{"n":null,"b":true,"num":1,"s":"x","a":[2],"o":{}}"#,
            FloatMode::Finite,
        )?;
        let obj = parsed.as_object().ok_or(StrictJsonError::NotObject)?;
        assert!(obj.get("n").is_some_and(StrictJsonValue::is_null));
        assert_eq!(obj.get("b").and_then(StrictJsonValue::as_bool), Some(true));
        assert_eq!(
            obj.get("num")
                .and_then(StrictJsonValue::as_number)
                .map(|n| n.raw.as_str()),
            Some("1")
        );
        assert_eq!(obj.get("s").and_then(StrictJsonValue::as_str), Some("x"));
        assert_eq!(
            obj.get("a")
                .and_then(StrictJsonValue::as_array)
                .map(<[_]>::len),
            Some(1)
        );
        assert_eq!(
            obj.get("o")
                .and_then(StrictJsonValue::as_object)
                .map(StrictJsonObject::len),
            Some(0)
        );
        assert_eq!(obj.get("s").and_then(StrictJsonValue::as_bool), None);
        assert_eq!(obj.get("n").and_then(StrictJsonValue::as_number), None);
        assert!(obj.get("n").and_then(StrictJsonValue::as_array).is_none());
        assert!(obj.get("n").and_then(StrictJsonValue::as_object).is_none());
        Ok(())
    }
}
