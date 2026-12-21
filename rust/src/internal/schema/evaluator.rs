use std::collections::{HashMap, HashSet};

use regex::{Regex, RegexBuilder};

use crate::error::Result;
use crate::internal::decimal::ExactDecimal;
use crate::internal::json::{StrictJsonObject, StrictJsonValue};

use super::registry::{SchemaRegistry, invalid_schema, subresource_base};
use super::validator::ValidationBudget;
use super::values::{count_code_points, decimal_of, schema_value_key, schema_values_equal};

const MAX_REGEX_SIZE_BYTES: usize = 2 * 1024 * 1024;
const MAX_REGEX_DFA_SIZE_BYTES: usize = 2 * 1024 * 1024;
const MAX_REGEX_NEST_LIMIT: u32 = 128;
const MAX_REGEX_CACHE_BYTES: usize = 16 * 1024 * 1024;
const MAX_REGEX_PATTERNS: usize = 512;
const BUDGET_INTERVAL: u64 = 64;

#[derive(Default)]
struct SchemaAnnotations {
    properties: HashSet<String>,
    all_items: bool,
    prefix_items: usize,
    items: HashSet<usize>,
}

impl SchemaAnnotations {
    fn merge(&mut self, other: &Self) {
        self.properties.extend(other.properties.iter().cloned());
        self.all_items = self.all_items || other.all_items;
        self.prefix_items = self.prefix_items.max(other.prefix_items);
        self.items.extend(other.items.iter().copied());
    }

    fn evaluated_item(&self, index: usize) -> bool {
        self.all_items || index < self.prefix_items || self.items.contains(&index)
    }
}

struct SchemaContext {
    base: String,
    scope: Vec<String>,
}

impl SchemaContext {
    fn entering(&self, schema: &StrictJsonValue) -> Self {
        Self {
            base: subresource_base(schema, &self.base),
            scope: self.scope.clone(),
        }
    }
}

#[derive(Clone, Default)]
pub(super) struct RegexCache {
    compiled: HashMap<String, Regex>,
    total_bytes: usize,
}

impl RegexCache {
    pub(super) fn new() -> Self {
        Self::default()
    }

    pub(super) fn regex(&mut self, pattern: &str) -> Result<Regex> {
        if let Some(cached) = self.compiled.get(pattern) {
            return Ok(cached.clone());
        }
        if self.compiled.len() >= MAX_REGEX_PATTERNS {
            return Err(invalid_schema());
        }
        let Some(remaining) = MAX_REGEX_CACHE_BYTES.checked_sub(self.total_bytes) else {
            return Err(invalid_schema());
        };
        if remaining == 0 {
            return Err(invalid_schema());
        }
        let estimated = estimate_regex_bytes(pattern).min(MAX_REGEX_SIZE_BYTES);
        let new_total = self.total_bytes.saturating_add(estimated);
        if new_total > MAX_REGEX_CACHE_BYTES {
            return Err(invalid_schema());
        }
        let regex = RegexBuilder::new(pattern)
            .size_limit(MAX_REGEX_SIZE_BYTES.min(remaining))
            .dfa_size_limit(MAX_REGEX_DFA_SIZE_BYTES.min(remaining))
            .nest_limit(MAX_REGEX_NEST_LIMIT)
            .build()
            .map_err(|_| invalid_schema())?;
        self.total_bytes = new_total;
        self.compiled.insert(pattern.to_owned(), regex.clone());
        Ok(regex)
    }

    fn compiles(&mut self, pattern: &str) -> bool {
        self.regex(pattern).is_ok()
    }
}

// Heuristic compiled-regex byte estimate covering Unicode classes, properties,
// case-folding, and repetition expansion so cumulative cache limits hold across
// many distinct patterns.
fn estimate_regex_bytes(pattern: &str) -> usize {
    let bytes = pattern.as_bytes();
    let mut total: usize = 0;
    let mut last_atom: usize = 0;
    let mut case_fold = false;
    let mut stack: Vec<(usize, bool)> = Vec::new();
    let mut idx = 0;
    while let Some(&byte) = bytes.get(idx) {
        match byte {
            b'\\' => {
                let (atom, next_idx) = estimate_escape_atom(bytes, idx);
                let weighted = apply_case_fold(atom, case_fold);
                last_atom = weighted;
                total = total.saturating_add(weighted);
                idx = next_idx;
            }
            b'[' => {
                let (atom, next_idx) = estimate_char_class_atom(bytes, idx);
                let weighted = apply_case_fold(atom, case_fold);
                last_atom = weighted;
                total = total.saturating_add(weighted);
                idx = next_idx;
            }
            b'(' => {
                if let Some((group_fold, is_flag_only, next_idx)) = parse_inline_flags(bytes, idx) {
                    if is_flag_only {
                        case_fold = group_fold;
                        last_atom = 0;
                    } else {
                        stack.push((total, case_fold));
                        total = 0;
                        last_atom = 0;
                        case_fold = group_fold;
                    }
                    idx = next_idx;
                } else {
                    stack.push((total, case_fold));
                    total = 0;
                    last_atom = 0;
                    idx += 1;
                }
            }
            b')' => {
                let group = total.max(1);
                let (prev, prev_fold) = stack.pop().unwrap_or((0, case_fold));
                case_fold = prev_fold;
                last_atom = group;
                total = prev.saturating_add(group);
                idx += 1;
            }
            b'{' => {
                if let Some((repeat, next_idx)) = parse_repeat_bound(bytes, idx) {
                    if repeat > 1 {
                        let extra = last_atom.saturating_mul(repeat - 1);
                        total = total.saturating_add(extra);
                        last_atom = last_atom.saturating_mul(repeat);
                    }
                    idx = next_idx;
                } else {
                    let atom = apply_case_fold(1, case_fold);
                    last_atom = atom;
                    total = total.saturating_add(atom);
                    idx += 1;
                }
            }
            _ => {
                let atom = apply_case_fold(1, case_fold);
                last_atom = atom;
                total = total.saturating_add(atom);
                idx += 1;
            }
        }
    }
    while let Some((prev, _)) = stack.pop() {
        total = prev.saturating_add(total);
    }
    total
        .saturating_mul(64)
        .max(pattern.len().saturating_mul(16))
        .max(256)
}

const fn apply_case_fold(atom: usize, case_fold: bool) -> usize {
    if case_fold {
        atom.saturating_mul(2)
    } else {
        atom
    }
}

fn estimate_escape_atom(bytes: &[u8], start: usize) -> (usize, usize) {
    const UNICODE_CLASS_WEIGHT: usize = 128;
    const UNICODE_PROPERTY_WEIGHT: usize = 512;

    let Some(&escaped) = bytes.get(start + 1) else {
        return (1, start + 1);
    };
    match escaped {
        b'w' | b'W' | b'd' | b'D' | b's' | b'S' => (UNICODE_CLASS_WEIGHT, start + 2),
        b'p' | b'P' => {
            if bytes.get(start + 2) == Some(&b'{')
                && let Some(close_offset) = bytes
                    .get(start + 3..)
                    .and_then(|rest| rest.iter().position(|byte| *byte == b'}'))
            {
                return (UNICODE_PROPERTY_WEIGHT, start + 4 + close_offset);
            }
            (UNICODE_PROPERTY_WEIGHT, (start + 3).min(bytes.len()))
        }
        _ => (1, start + 2),
    }
}

fn estimate_char_class_atom(bytes: &[u8], start: usize) -> (usize, usize) {
    let mut idx = start + 1;
    let mut weight: usize = 0;
    if bytes.get(idx) == Some(&b'^') {
        idx += 1;
    }
    if bytes.get(idx) == Some(&b']') {
        weight = 1;
        idx += 1;
    }
    while let Some(&class_byte) = bytes.get(idx) {
        if class_byte == b']' {
            idx += 1;
            break;
        }
        if class_byte == b'\\' {
            let (atom, next_idx) = estimate_escape_atom(bytes, idx);
            weight = weight.saturating_add(atom);
            idx = next_idx;
        } else {
            weight = weight.saturating_add(1);
            idx += 1;
        }
    }
    (weight.max(1), idx)
}

fn parse_inline_flags(bytes: &[u8], start: usize) -> Option<(bool, bool, usize)> {
    if bytes.get(start + 1) != Some(&b'?') {
        return None;
    }
    let mut idx = start + 2;
    let mut saw_flag = false;
    let mut negate = false;
    let mut case_fold = None;
    while let Some(&byte) = bytes.get(idx) {
        match byte {
            b'-' if !negate => {
                negate = true;
                idx += 1;
            }
            b'i' => {
                saw_flag = true;
                case_fold = Some(!negate);
                idx += 1;
            }
            b'm' | b's' | b'U' | b'x' | b'R' | b'u' => {
                saw_flag = true;
                idx += 1;
            }
            b')' if saw_flag => return case_fold.map(|fold| (fold, true, idx + 1)),
            b':' if saw_flag => return case_fold.map(|fold| (fold, false, idx + 1)),
            _ => return None,
        }
    }
    None
}

fn parse_repeat_bound(bytes: &[u8], start: usize) -> Option<(usize, usize)> {
    let mut idx = start + 1;
    let first = parse_usize_digits(bytes, &mut idx)?;
    match bytes.get(idx)? {
        b'}' => Some((first, idx + 1)),
        b',' => {
            idx += 1;
            if bytes.get(idx) == Some(&b'}') {
                return Some((first.max(1), idx + 1));
            }
            let second = parse_usize_digits(bytes, &mut idx)?;
            if bytes.get(idx) != Some(&b'}') {
                return None;
            }
            Some((first.max(second), idx + 1))
        }
        _ => None,
    }
}

fn parse_usize_digits(bytes: &[u8], idx: &mut usize) -> Option<usize> {
    let mut value: usize = 0;
    let mut saw_digit = false;
    while let Some(&byte) = bytes.get(*idx) {
        if !byte.is_ascii_digit() {
            break;
        }
        saw_digit = true;
        value = value
            .saturating_mul(10)
            .saturating_add(usize::from(byte - b'0'));
        *idx += 1;
    }
    saw_digit.then_some(value)
}

fn schema_decimal(value: &StrictJsonValue) -> Result<ExactDecimal> {
    value
        .as_number()
        .and_then(decimal_of)
        .ok_or_else(invalid_schema)
}

fn schema_array(value: &StrictJsonValue) -> Result<&[StrictJsonValue]> {
    value.as_array().ok_or_else(invalid_schema)
}

fn schema_object(value: &StrictJsonValue) -> Result<&StrictJsonObject> {
    value.as_object().ok_or_else(invalid_schema)
}

fn schema_strings(value: &StrictJsonValue) -> Result<Vec<&str>> {
    schema_array(value)?
        .iter()
        .map(|item| item.as_str().ok_or_else(invalid_schema))
        .collect()
}

fn integer_decimal(value: usize) -> ExactDecimal {
    ExactDecimal::from_u64(u64::try_from(value).unwrap_or(u64::MAX))
}

fn is_known_type_name(name: &str) -> bool {
    matches!(
        name,
        "null" | "boolean" | "object" | "array" | "string" | "number" | "integer"
    )
}

fn has_schema_type(instance: &StrictJsonValue, name: &str) -> bool {
    match name {
        "null" => instance.is_null(),
        "boolean" => instance.as_bool().is_some(),
        "string" => instance.as_str().is_some(),
        "object" => instance.as_object().is_some(),
        "array" => instance.as_array().is_some(),
        "number" => instance.as_number().is_some(),
        "integer" => instance
            .as_number()
            .and_then(decimal_of)
            .is_some_and(|decimal| decimal.is_integer()),
        _ => false,
    }
}

pub(super) struct SchemaEvaluator<'a> {
    registry: &'a SchemaRegistry,
    budget: &'a mut ValidationBudget,
    regexes: &'a mut RegexCache,
    max_depth: usize,
    asserts_regex_format: bool,
    depth: usize,
    work_since_check: u64,
}

impl<'a> SchemaEvaluator<'a> {
    pub(super) const fn new(
        registry: &'a SchemaRegistry,
        budget: &'a mut ValidationBudget,
        regexes: &'a mut RegexCache,
        max_depth: usize,
        asserts_regex_format: bool,
    ) -> Self {
        Self {
            registry,
            budget,
            regexes,
            max_depth,
            asserts_regex_format,
            depth: 0,
            work_since_check: 0,
        }
    }

    pub(super) fn is_valid(
        &mut self,
        instance: &StrictJsonValue,
        schema: &StrictJsonValue,
        base: &str,
    ) -> Result<bool> {
        self.budget.check()?;
        let context = SchemaContext {
            base: base.to_owned(),
            scope: Vec::new(),
        };
        let valid = self.evaluate(instance, schema, &context, false)?.is_some();
        self.budget.check()?;
        Ok(valid)
    }

    fn work(&mut self, steps: u64) -> Result<()> {
        self.budget.record(steps);
        self.work_since_check = self.work_since_check.saturating_add(steps);
        if self.work_since_check >= BUDGET_INTERVAL {
            self.work_since_check = 0;
            self.budget.check()?;
        }
        Ok(())
    }

    fn evaluate(
        &mut self,
        instance: &StrictJsonValue,
        schema: &StrictJsonValue,
        context: &SchemaContext,
        collect: bool,
    ) -> Result<Option<SchemaAnnotations>> {
        self.work(1)?;
        if let Some(allowed) = schema.as_bool() {
            return Ok(allowed.then(SchemaAnnotations::default));
        }
        let object = schema.as_object().ok_or_else(invalid_schema)?;
        self.depth += 1;
        let result = if self.depth > self.max_depth {
            Err(invalid_schema())
        } else {
            self.evaluate_object(instance, object, context, collect)
        };
        self.depth -= 1;
        result
    }

    fn descend(
        &mut self,
        instance: &StrictJsonValue,
        schema: &StrictJsonValue,
        context: &SchemaContext,
        collect: bool,
    ) -> Result<Option<SchemaAnnotations>> {
        let next_context = context.entering(schema);
        self.evaluate(instance, schema, &next_context, collect)
    }

    fn follow(
        &mut self,
        instance: &StrictJsonValue,
        reference: &StrictJsonValue,
        context: &SchemaContext,
        collect: bool,
        annotations: &mut SchemaAnnotations,
        is_dynamic: bool,
    ) -> Result<bool> {
        let reference = reference.as_str().ok_or_else(invalid_schema)?;
        let resolved =
            self.registry
                .lookup(reference, &context.base, &context.scope, is_dynamic)?;
        let next_context = SchemaContext {
            base: resolved.base,
            scope: resolved.scope,
        };
        let Some(result) = self.evaluate(instance, resolved.contents, &next_context, collect)?
        else {
            return Ok(false);
        };
        annotations.merge(&result);
        Ok(true)
    }

    #[allow(clippy::too_many_lines)]
    fn evaluate_object(
        &mut self,
        instance: &StrictJsonValue,
        schema: &StrictJsonObject,
        context: &SchemaContext,
        collect: bool,
    ) -> Result<Option<SchemaAnnotations>> {
        let unevaluated_items = schema.get("unevaluatedItems");
        let unevaluated_properties = schema.get("unevaluatedProperties");
        let needs_annotations =
            collect || unevaluated_items.is_some() || unevaluated_properties.is_some();
        let additional_properties = schema.get("additionalProperties");
        let mut patterned_properties = (additional_properties.is_some()
            && schema.contains_key("patternProperties"))
        .then(HashSet::new);
        let mut annotations = SchemaAnnotations::default();

        for (key, value) in schema.iter() {
            self.work(1)?;
            let passed = match key {
                "$ref" => self.follow(
                    instance,
                    value,
                    context,
                    needs_annotations,
                    &mut annotations,
                    false,
                )?,
                "$dynamicRef" => self.follow(
                    instance,
                    value,
                    context,
                    needs_annotations,
                    &mut annotations,
                    true,
                )?,
                "type" => apply_type(instance, value)?,
                "enum" => self.apply_enum(instance, value)?,
                "const" => schema_values_equal(instance, value, self.budget)?,
                "multipleOf" => apply_number(instance, value, ExactDecimal::is_multiple_of)?,
                "minimum" => apply_number(instance, value, |a, b| a >= b)?,
                "maximum" => apply_number(instance, value, |a, b| a <= b)?,
                "exclusiveMinimum" => apply_number(instance, value, |a, b| a > b)?,
                "exclusiveMaximum" => apply_number(instance, value, |a, b| a < b)?,
                "minLength" => self.apply_length(instance, value, |a, b| a >= b)?,
                "maxLength" => self.apply_length(instance, value, |a, b| a <= b)?,
                "pattern" => self.apply_pattern(instance, value)?,
                "format" => self.apply_format(instance, value),
                "minItems" => apply_item_count(instance, value, |a, b| a >= b)?,
                "maxItems" => apply_item_count(instance, value, |a, b| a <= b)?,
                "uniqueItems" => self.apply_unique_items(instance, value)?,
                "prefixItems" => {
                    self.apply_prefix_items(instance, value, context, &mut annotations)?
                }
                "items" => self.apply_items(instance, schema, value, context, &mut annotations)?,
                "contains" => {
                    self.apply_contains(instance, schema, value, context, &mut annotations)?
                }
                "properties" => {
                    self.apply_properties(instance, value, context, &mut annotations)?
                }
                "patternProperties" => self.apply_pattern_properties(
                    instance,
                    value,
                    context,
                    &mut annotations,
                    patterned_properties.as_mut(),
                )?,
                "propertyNames" => self.apply_property_names(instance, value, context)?,
                "required" => self.apply_required(instance, value)?,
                "minProperties" => apply_property_count(instance, value, |a, b| a >= b)?,
                "maxProperties" => apply_property_count(instance, value, |a, b| a <= b)?,
                "dependentRequired" => self.apply_dependent_required(instance, value)?,
                "dependentSchemas" => self.apply_dependent_schemas(
                    instance,
                    value,
                    context,
                    needs_annotations,
                    &mut annotations,
                )?,
                "allOf" => self.apply_all_of(
                    instance,
                    value,
                    context,
                    needs_annotations,
                    &mut annotations,
                )?,
                "anyOf" => self.apply_any_of(
                    instance,
                    value,
                    context,
                    needs_annotations,
                    &mut annotations,
                )?,
                "oneOf" => self.apply_one_of(
                    instance,
                    value,
                    context,
                    needs_annotations,
                    &mut annotations,
                )?,
                "not" => self.descend(instance, value, context, false)?.is_none(),
                "if" => self.apply_if(
                    instance,
                    schema,
                    value,
                    context,
                    needs_annotations,
                    &mut annotations,
                )?,
                _ => true,
            };
            if !passed {
                return Ok(None);
            }
        }

        if let Some(additional) = additional_properties
            && !self.apply_additional_properties(
                instance,
                schema,
                additional,
                context,
                &mut annotations,
                patterned_properties.as_ref(),
            )?
        {
            return Ok(None);
        }
        if let Some(unevaluated) = unevaluated_items
            && !self.apply_unevaluated_items(instance, unevaluated, context, &mut annotations)?
        {
            return Ok(None);
        }
        if let Some(unevaluated) = unevaluated_properties
            && !self.apply_unevaluated_properties(
                instance,
                unevaluated,
                context,
                &mut annotations,
            )?
        {
            return Ok(None);
        }
        Ok(Some(annotations))
    }

    fn apply_enum(&mut self, instance: &StrictJsonValue, value: &StrictJsonValue) -> Result<bool> {
        for item in schema_array(value)? {
            if schema_values_equal(item, instance, self.budget)? {
                return Ok(true);
            }
        }
        Ok(false)
    }

    fn apply_length(
        &mut self,
        instance: &StrictJsonValue,
        value: &StrictJsonValue,
        holds: fn(&ExactDecimal, &ExactDecimal) -> bool,
    ) -> Result<bool> {
        let Some(text) = instance.as_str() else {
            return Ok(true);
        };
        self.work(u64::try_from(text.len()).unwrap_or(u64::MAX))?;
        let actual = integer_decimal(count_code_points(text));
        let limit = schema_decimal(value)?;
        Ok(holds(&actual, &limit))
    }

    fn apply_pattern(
        &mut self,
        instance: &StrictJsonValue,
        value: &StrictJsonValue,
    ) -> Result<bool> {
        let Some(text) = instance.as_str() else {
            return Ok(true);
        };
        let pattern = value.as_str().ok_or_else(invalid_schema)?;
        self.work(u64::try_from(text.len()).unwrap_or(u64::MAX))?;
        let regex = self.regexes.regex(pattern)?;
        Ok(regex.is_match(text))
    }

    fn apply_format(&mut self, instance: &StrictJsonValue, value: &StrictJsonValue) -> bool {
        if !self.asserts_regex_format || value.as_str() != Some("regex") {
            return true;
        }
        let Some(pattern) = instance.as_str() else {
            return true;
        };
        self.regexes.compiles(pattern)
    }

    fn apply_unique_items(
        &mut self,
        instance: &StrictJsonValue,
        value: &StrictJsonValue,
    ) -> Result<bool> {
        if value.as_bool() != Some(true) {
            return Ok(true);
        }
        let Some(items) = instance.as_array() else {
            return Ok(true);
        };
        let mut seen = HashSet::with_capacity(items.len());
        for item in items {
            let key = schema_value_key(item, self.budget)?;
            if !seen.insert(key) {
                return Ok(false);
            }
        }
        Ok(true)
    }

    fn apply_prefix_items(
        &mut self,
        instance: &StrictJsonValue,
        value: &StrictJsonValue,
        context: &SchemaContext,
        annotations: &mut SchemaAnnotations,
    ) -> Result<bool> {
        let Some(items) = instance.as_array() else {
            return Ok(true);
        };
        let schemas = schema_array(value)?;
        for (item, schema) in items.iter().zip(schemas.iter()) {
            if self.descend(item, schema, context, false)?.is_none() {
                return Ok(false);
            }
        }
        annotations.prefix_items = annotations.prefix_items.max(schemas.len());
        Ok(true)
    }

    fn apply_items(
        &mut self,
        instance: &StrictJsonValue,
        schema: &StrictJsonObject,
        value: &StrictJsonValue,
        context: &SchemaContext,
        annotations: &mut SchemaAnnotations,
    ) -> Result<bool> {
        let Some(items) = instance.as_array() else {
            return Ok(true);
        };
        let prefix = match schema.get("prefixItems") {
            Some(prefix_items) => schema_array(prefix_items)?.len(),
            None => 0,
        };
        if let Some(tail) = items.get(prefix..) {
            for item in tail {
                if self.descend(item, value, context, false)?.is_none() {
                    return Ok(false);
                }
            }
        }
        annotations.all_items = true;
        Ok(true)
    }

    fn apply_contains(
        &mut self,
        instance: &StrictJsonValue,
        schema: &StrictJsonObject,
        value: &StrictJsonValue,
        context: &SchemaContext,
        annotations: &mut SchemaAnnotations,
    ) -> Result<bool> {
        let Some(items) = instance.as_array() else {
            return Ok(true);
        };
        let minimum = match schema.get("minContains") {
            Some(raw) => schema_decimal(raw)?,
            None => integer_decimal(1),
        };
        let maximum = match schema.get("maxContains") {
            Some(raw) => schema_decimal(raw)?,
            None => integer_decimal(items.len()),
        };
        let mut matches: usize = 0;
        for (index, item) in items.iter().enumerate() {
            if self.descend(item, value, context, false)?.is_none() {
                continue;
            }
            matches += 1;
            annotations.items.insert(index);
            if integer_decimal(matches) > maximum {
                return Ok(false);
            }
        }
        Ok(integer_decimal(matches) >= minimum)
    }

    fn apply_properties(
        &mut self,
        instance: &StrictJsonValue,
        value: &StrictJsonValue,
        context: &SchemaContext,
        annotations: &mut SchemaAnnotations,
    ) -> Result<bool> {
        let Some(object) = instance.as_object() else {
            return Ok(true);
        };
        for (key, prop_schema) in schema_object(value)?.iter() {
            self.work(1)?;
            let Some(member) = object.get(key) else {
                continue;
            };
            if self.descend(member, prop_schema, context, false)?.is_none() {
                return Ok(false);
            }
            annotations.properties.insert(key.to_owned());
        }
        Ok(true)
    }

    fn apply_pattern_properties(
        &mut self,
        instance: &StrictJsonValue,
        value: &StrictJsonValue,
        context: &SchemaContext,
        annotations: &mut SchemaAnnotations,
        mut patterned: Option<&mut HashSet<String>>,
    ) -> Result<bool> {
        let Some(object) = instance.as_object() else {
            return Ok(true);
        };
        for (pattern, prop_schema) in schema_object(value)?.iter() {
            let regex = self.regexes.regex(pattern)?;
            for (key, member) in object.iter() {
                self.work(u64::try_from(key.len()).unwrap_or(u64::MAX))?;
                if !regex.is_match(key) {
                    continue;
                }
                if self.descend(member, prop_schema, context, false)?.is_none() {
                    return Ok(false);
                }
                annotations.properties.insert(key.to_owned());
                if let Some(set) = patterned.as_deref_mut() {
                    set.insert(key.to_owned());
                }
            }
        }
        Ok(true)
    }

    fn apply_additional_properties(
        &mut self,
        instance: &StrictJsonValue,
        schema: &StrictJsonObject,
        value: &StrictJsonValue,
        context: &SchemaContext,
        annotations: &mut SchemaAnnotations,
        patterned: Option<&HashSet<String>>,
    ) -> Result<bool> {
        let Some(object) = instance.as_object() else {
            return Ok(true);
        };
        let named = match schema.get("properties") {
            Some(properties) => Some(schema_object(properties)?),
            None => None,
        };
        for (key, member) in object.iter() {
            self.work(1)?;
            if named.is_some_and(|props| props.contains_key(key)) {
                continue;
            }
            if patterned.is_some_and(|set| set.contains(key)) {
                continue;
            }
            if self.descend(member, value, context, false)?.is_none() {
                return Ok(false);
            }
            annotations.properties.insert(key.to_owned());
        }
        Ok(true)
    }

    fn apply_property_names(
        &mut self,
        instance: &StrictJsonValue,
        value: &StrictJsonValue,
        context: &SchemaContext,
    ) -> Result<bool> {
        let Some(object) = instance.as_object() else {
            return Ok(true);
        };
        for (key, _) in object.iter() {
            let key_value = StrictJsonValue::String(key.to_owned());
            if self.descend(&key_value, value, context, false)?.is_none() {
                return Ok(false);
            }
        }
        Ok(true)
    }

    fn apply_required(
        &mut self,
        instance: &StrictJsonValue,
        value: &StrictJsonValue,
    ) -> Result<bool> {
        let Some(object) = instance.as_object() else {
            return Ok(true);
        };
        let names = schema_strings(value)?;
        self.work(u64::try_from(names.len()).unwrap_or(u64::MAX))?;
        Ok(names.iter().all(|name| object.contains_key(name)))
    }

    fn apply_dependent_required(
        &mut self,
        instance: &StrictJsonValue,
        value: &StrictJsonValue,
    ) -> Result<bool> {
        let Some(object) = instance.as_object() else {
            return Ok(true);
        };
        for (key, raw_names) in schema_object(value)?.iter() {
            self.work(1)?;
            if !object.contains_key(key) {
                continue;
            }
            let names = schema_strings(raw_names)?;
            self.work(u64::try_from(names.len()).unwrap_or(u64::MAX))?;
            if !names.iter().all(|name| object.contains_key(name)) {
                return Ok(false);
            }
        }
        Ok(true)
    }

    fn apply_dependent_schemas(
        &mut self,
        instance: &StrictJsonValue,
        value: &StrictJsonValue,
        context: &SchemaContext,
        collect: bool,
        annotations: &mut SchemaAnnotations,
    ) -> Result<bool> {
        let Some(object) = instance.as_object() else {
            return Ok(true);
        };
        for (key, dep_schema) in schema_object(value)?.iter() {
            if !object.contains_key(key) {
                continue;
            }
            let Some(result) = self.descend(instance, dep_schema, context, collect)? else {
                return Ok(false);
            };
            annotations.merge(&result);
        }
        Ok(true)
    }

    fn apply_all_of(
        &mut self,
        instance: &StrictJsonValue,
        value: &StrictJsonValue,
        context: &SchemaContext,
        collect: bool,
        annotations: &mut SchemaAnnotations,
    ) -> Result<bool> {
        for subschema in schema_array(value)? {
            let Some(result) = self.descend(instance, subschema, context, collect)? else {
                return Ok(false);
            };
            annotations.merge(&result);
        }
        Ok(true)
    }

    fn apply_any_of(
        &mut self,
        instance: &StrictJsonValue,
        value: &StrictJsonValue,
        context: &SchemaContext,
        collect: bool,
        annotations: &mut SchemaAnnotations,
    ) -> Result<bool> {
        let mut matched = false;
        for subschema in schema_array(value)? {
            let Some(result) = self.descend(instance, subschema, context, collect)? else {
                continue;
            };
            matched = true;
            annotations.merge(&result);
            if !collect {
                break;
            }
        }
        Ok(matched)
    }

    fn apply_one_of(
        &mut self,
        instance: &StrictJsonValue,
        value: &StrictJsonValue,
        context: &SchemaContext,
        collect: bool,
        annotations: &mut SchemaAnnotations,
    ) -> Result<bool> {
        let mut matched: Option<SchemaAnnotations> = None;
        for subschema in schema_array(value)? {
            let Some(result) = self.descend(instance, subschema, context, collect)? else {
                continue;
            };
            if matched.is_some() {
                return Ok(false);
            }
            matched = Some(result);
        }
        let Some(winner) = matched else {
            return Ok(false);
        };
        annotations.merge(&winner);
        Ok(true)
    }

    fn apply_if(
        &mut self,
        instance: &StrictJsonValue,
        schema: &StrictJsonObject,
        value: &StrictJsonValue,
        context: &SchemaContext,
        collect: bool,
        annotations: &mut SchemaAnnotations,
    ) -> Result<bool> {
        let branch = self
            .descend(instance, value, context, collect)?
            .map_or_else(
                || schema.get("else"),
                |condition| {
                    annotations.merge(&condition);
                    schema.get("then")
                },
            );
        let Some(branch_schema) = branch else {
            return Ok(true);
        };
        let Some(result) = self.descend(instance, branch_schema, context, collect)? else {
            return Ok(false);
        };
        annotations.merge(&result);
        Ok(true)
    }

    fn apply_unevaluated_items(
        &mut self,
        instance: &StrictJsonValue,
        value: &StrictJsonValue,
        context: &SchemaContext,
        annotations: &mut SchemaAnnotations,
    ) -> Result<bool> {
        let Some(items) = instance.as_array() else {
            return Ok(true);
        };
        for (index, item) in items.iter().enumerate() {
            if annotations.evaluated_item(index) {
                continue;
            }
            if self.descend(item, value, context, false)?.is_none() {
                return Ok(false);
            }
        }
        annotations.all_items = true;
        Ok(true)
    }

    fn apply_unevaluated_properties(
        &mut self,
        instance: &StrictJsonValue,
        value: &StrictJsonValue,
        context: &SchemaContext,
        annotations: &mut SchemaAnnotations,
    ) -> Result<bool> {
        let Some(object) = instance.as_object() else {
            return Ok(true);
        };
        for (key, member) in object.iter() {
            if annotations.properties.contains(key) {
                continue;
            }
            if self.descend(member, value, context, false)?.is_none() {
                return Ok(false);
            }
        }
        for (key, _) in object.iter() {
            annotations.properties.insert(key.to_owned());
        }
        Ok(true)
    }
}

fn apply_type(instance: &StrictJsonValue, value: &StrictJsonValue) -> Result<bool> {
    let single;
    let names = if let Some(name) = value.as_str() {
        single = [name];
        single.as_slice()
    } else {
        return check_type_list(instance, &schema_strings(value)?);
    };
    check_type_list(instance, names)
}

fn check_type_list(instance: &StrictJsonValue, names: &[&str]) -> Result<bool> {
    for name in names {
        if !is_known_type_name(name) {
            return Err(invalid_schema());
        }
    }
    Ok(names.iter().any(|name| has_schema_type(instance, name)))
}

fn apply_number(
    instance: &StrictJsonValue,
    value: &StrictJsonValue,
    holds: fn(&ExactDecimal, &ExactDecimal) -> bool,
) -> Result<bool> {
    let Some(number) = instance.as_number() else {
        return Ok(true);
    };
    let actual = decimal_of(number).ok_or_else(invalid_schema)?;
    let limit = schema_decimal(value)?;
    Ok(holds(&actual, &limit))
}

fn apply_item_count(
    instance: &StrictJsonValue,
    value: &StrictJsonValue,
    holds: fn(&ExactDecimal, &ExactDecimal) -> bool,
) -> Result<bool> {
    let Some(items) = instance.as_array() else {
        return Ok(true);
    };
    let actual = integer_decimal(items.len());
    let limit = schema_decimal(value)?;
    Ok(holds(&actual, &limit))
}

fn apply_property_count(
    instance: &StrictJsonValue,
    value: &StrictJsonValue,
    holds: fn(&ExactDecimal, &ExactDecimal) -> bool,
) -> Result<bool> {
    let Some(object) = instance.as_object() else {
        return Ok(true);
    };
    let actual = integer_decimal(object.len());
    let limit = schema_decimal(value)?;
    Ok(holds(&actual, &limit))
}
