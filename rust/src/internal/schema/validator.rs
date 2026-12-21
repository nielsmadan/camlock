use std::collections::HashSet;
use std::mem;
use std::sync::{Arc, mpsc};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use crate::contracts::{Schema, SchemaSource};
use crate::error::{CamlockError, ErrorCode, Result};
use crate::internal::json::{
    FloatMode, MAX_INTEGER_DIGITS, MAX_JSON_DEPTH, StrictJsonNumber, StrictJsonObject,
    StrictJsonValue, parse_json_object_str,
};

use super::evaluator::{RegexCache, SchemaEvaluator};
use super::registry::{
    DRAFT_2020_12_SCHEMA_URI, SchemaRegistry, invalid_schema, schema_id, subresource_base,
    subresources,
};
use super::values::{has_exact_numbers, mentions_regex};

const DEFAULT_SCHEMA_MAX_DEPTH: usize = 256;
const DEFAULT_REGEX_TIMEOUT: Duration = Duration::from_secs(3);
const DEFAULT_MAX_STEPS: u64 = 50_000_000;
const MAX_PAGE_TIMEOUT: Duration = Duration::from_secs(1_000_000_000);
const VALIDATION_STACK_SIZE: usize = 8 * 1024 * 1024;

type ClockFn = Arc<dyn Fn() -> Instant + Send + Sync>;

#[derive(Clone)]
pub(super) struct ValidationLimits {
    pub(super) regex_timeout: Duration,
    pub(super) max_depth: usize,
    pub(super) max_steps: u64,
    pub(super) now: ClockFn,
}

impl ValidationLimits {
    pub(super) fn standard() -> Self {
        Self {
            regex_timeout: DEFAULT_REGEX_TIMEOUT,
            max_depth: DEFAULT_SCHEMA_MAX_DEPTH,
            max_steps: DEFAULT_MAX_STEPS,
            now: Arc::new(Instant::now),
        }
    }
}

pub(crate) struct ValidationBudget {
    deadline: Option<Instant>,
    max_steps: u64,
    steps: u64,
    now: ClockFn,
}

impl ValidationBudget {
    pub(crate) fn new(deadline: Option<Instant>, max_steps: u64, now: ClockFn) -> Self {
        Self {
            deadline,
            max_steps,
            steps: 0,
            now,
        }
    }

    pub(crate) fn check(&self) -> Result<()> {
        if self.steps > self.max_steps
            || self
                .deadline
                .is_some_and(|deadline| (self.now)() >= deadline)
        {
            return Err(CamlockError::new(ErrorCode::Timeout));
        }
        Ok(())
    }

    pub(crate) const fn record(&mut self, count: u64) {
        self.steps = self.steps.saturating_add(count);
    }

    pub(crate) fn consume(&mut self, count: u64) -> Result<()> {
        self.record(count);
        self.check()
    }
}

#[derive(Clone)]
pub(crate) struct PreparedSchema {
    root: Arc<StrictJsonValue>,
    uses_regex: bool,
    base: String,
    registry: Arc<SchemaRegistry>,
    regexes: Arc<RegexCache>,
}

impl PreparedSchema {
    pub(crate) fn wire(&self) -> &StrictJsonValue {
        &self.root
    }
}

fn error_with_status(code: ErrorCode, status_code: Option<u16>) -> CamlockError {
    CamlockError::with_http(code, status_code, None)
}

fn run_on_worker<T: Send>(work: impl FnOnce() -> Result<T> + Send) -> Result<T> {
    std::thread::scope(|scope| {
        let handle = std::thread::Builder::new()
            .name("camlock.schema-validation".to_owned())
            .stack_size(VALIDATION_STACK_SIZE)
            .spawn_scoped(scope, work)
            .map_err(|_| CamlockError::new(ErrorCode::ValidationUnavailable))?;
        handle
            .join()
            .map_err(|_| CamlockError::new(ErrorCode::ValidationUnavailable))?
    })
}

enum SerdeFrame<'a> {
    Array {
        items: &'a [serde_json::Value],
        next_index: usize,
        out: Vec<StrictJsonValue>,
    },
    Object {
        iter: serde_json::map::Iter<'a>,
        pending_key: Option<&'a str>,
        out: StrictJsonObject,
    },
}

fn from_serde_value(root: &serde_json::Value) -> Result<StrictJsonValue> {
    let mut frames: Vec<SerdeFrame<'_>> = Vec::new();
    let mut current = root;
    loop {
        let mut produced = match current {
            serde_json::Value::Null => StrictJsonValue::Null,
            serde_json::Value::Bool(flag) => StrictJsonValue::Bool(*flag),
            serde_json::Value::String(text) => StrictJsonValue::String(text.clone()),
            serde_json::Value::Number(number) => {
                StrictJsonValue::Number(from_serde_number(number)?)
            }
            serde_json::Value::Array(items) => {
                if let Some(first) = items.first() {
                    if frames.len() >= MAX_JSON_DEPTH {
                        return Err(invalid_schema());
                    }
                    frames.push(SerdeFrame::Array {
                        items: items.as_slice(),
                        next_index: 1,
                        out: Vec::with_capacity(items.len()),
                    });
                    current = first;
                    continue;
                }
                StrictJsonValue::Array(Vec::new())
            }
            serde_json::Value::Object(map) => {
                let mut iter = map.iter();
                if let Some((first_key, first_value)) = iter.next() {
                    if frames.len() >= MAX_JSON_DEPTH {
                        return Err(invalid_schema());
                    }
                    frames.push(SerdeFrame::Object {
                        iter,
                        pending_key: Some(first_key.as_str()),
                        out: StrictJsonObject::new(),
                    });
                    current = first_value;
                    continue;
                }
                StrictJsonValue::Object(StrictJsonObject::new())
            }
        };

        loop {
            let Some(frame) = frames.last_mut() else {
                return Ok(produced);
            };
            match frame {
                SerdeFrame::Array {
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
                    produced = StrictJsonValue::Array(finished);
                }
                SerdeFrame::Object {
                    iter,
                    pending_key,
                    out,
                } => {
                    if let Some(key) = pending_key.take() {
                        out.insert(key.to_owned(), produced)
                            .map_err(|_| invalid_schema())?;
                    }
                    if let Some((next_key, next_value)) = iter.next() {
                        *pending_key = Some(next_key.as_str());
                        current = next_value;
                        break;
                    }
                    let finished = mem::take(out);
                    frames.pop();
                    produced = StrictJsonValue::Object(finished);
                }
            }
        }
    }
}

fn from_serde_number(number: &serde_json::Number) -> Result<StrictJsonNumber> {
    let raw = number.to_string();
    let is_integer = !raw.contains(['.', 'e', 'E']);
    if is_integer {
        let digits = raw.strip_prefix('-').unwrap_or(&raw);
        if digits.len() > MAX_INTEGER_DIGITS {
            return Err(invalid_schema());
        }
    }
    let float_value = number
        .as_f64()
        .or_else(|| raw.parse::<f64>().ok())
        .ok_or_else(invalid_schema)?;
    if !is_integer && !float_value.is_finite() {
        return Err(invalid_schema());
    }
    Ok(StrictJsonNumber {
        raw,
        is_integer,
        float_value,
    })
}

fn load_schema_root(schema: &Schema) -> Result<StrictJsonValue> {
    match schema.source() {
        SchemaSource::Json(json) => parse_json_object_str(json, FloatMode::Finite)
            .map(StrictJsonValue::Object)
            .map_err(|_| invalid_schema()),
        SchemaSource::Value(value) => from_serde_value(value),
    }
}

pub(crate) fn prepare_schema(schema: &Schema) -> Result<PreparedSchema> {
    prepare_schema_with_limits(schema, &ValidationLimits::standard())
}

pub(super) fn prepare_schema_with_limits(
    schema: &Schema,
    limits: &ValidationLimits,
) -> Result<PreparedSchema> {
    let root = load_schema_root(schema)?;
    if root
        .as_object()
        .and_then(|object| object.get("type"))
        .and_then(StrictJsonValue::as_str)
        != Some("object")
        || !has_exact_numbers(&root)
    {
        return Err(invalid_schema());
    }
    let limits = limits.clone();
    run_on_worker(move || {
        let root_arc = Arc::new(root);
        let mut budget = ValidationBudget::new(None, limits.max_steps, limits.now.clone());
        match SchemaPreparation::run(root_arc, &mut budget, &limits) {
            Ok(prepared) => Ok(prepared),
            Err(err) if err.code() == ErrorCode::ValidationUnavailable => Err(err),
            Err(_) => Err(invalid_schema()),
        }
    })
}

fn parse_structured_output(text: &str, status_code: Option<u16>) -> Result<StrictJsonObject> {
    let parsed = parse_json_object_str(text, FloatMode::Finite)
        .map_err(|_| error_with_status(ErrorCode::InvalidStructuredOutput, status_code))?;
    let mut root = StrictJsonValue::Object(parsed);
    if !has_exact_numbers(&root) {
        return Err(error_with_status(
            ErrorCode::InvalidStructuredOutput,
            status_code,
        ));
    }
    match &mut root {
        StrictJsonValue::Object(object) => Ok(mem::take(object)),
        _ => Err(error_with_status(
            ErrorCode::InvalidStructuredOutput,
            status_code,
        )),
    }
}

fn evaluate_on_current_thread(
    text: &str,
    prepared: &PreparedSchema,
    status_code: Option<u16>,
    deadline: Option<Instant>,
    limits: &ValidationLimits,
) -> Result<StrictJsonObject> {
    let mut budget = ValidationBudget::new(deadline, limits.max_steps, limits.now.clone());
    budget
        .check()
        .map_err(|err| error_with_status(err.code(), status_code))?;
    let parsed = parse_structured_output(text, status_code)?;
    let mut instance = StrictJsonValue::Object(parsed);
    let mut regexes = (*prepared.regexes).clone();
    let mut evaluator = SchemaEvaluator::new(
        &prepared.registry,
        &mut budget,
        &mut regexes,
        limits.max_depth,
        false,
    );
    let valid = evaluator
        .is_valid(&instance, &prepared.root, &prepared.base)
        .map_err(|err| error_with_status(err.code(), status_code))?;
    if !valid {
        return Err(error_with_status(
            ErrorCode::InvalidStructuredOutput,
            status_code,
        ));
    }
    match &mut instance {
        StrictJsonValue::Object(object) => Ok(mem::take(object)),
        _ => Err(error_with_status(
            ErrorCode::InvalidStructuredOutput,
            status_code,
        )),
    }
}

pub(crate) fn validate_structured_json(
    text: &str,
    prepared: &PreparedSchema,
    status_code: Option<u16>,
) -> Result<StrictJsonObject> {
    validate_structured_json_with_limits(text, prepared, status_code, &ValidationLimits::standard())
}

pub(super) fn validate_structured_json_with_limits(
    text: &str,
    prepared: &PreparedSchema,
    status_code: Option<u16>,
    limits: &ValidationLimits,
) -> Result<StrictJsonObject> {
    run_on_worker(|| {
        let deadline = prepared
            .uses_regex
            .then(|| (limits.now)().checked_add(limits.regex_timeout))
            .flatten();
        evaluate_on_current_thread(text, prepared, status_code, deadline, limits)
    })
}

struct BatchWork {
    text: String,
    status_code: Option<u16>,
    deadline: Option<Instant>,
    reply: mpsc::Sender<Result<StrictJsonObject>>,
}

struct BatchWorker {
    tx: Option<mpsc::Sender<BatchWork>>,
    join: Option<JoinHandle<()>>,
}

impl BatchWorker {
    fn spawn(prepared: PreparedSchema, limits: ValidationLimits) -> Result<Self> {
        let (tx, rx) = mpsc::channel::<BatchWork>();
        let join = std::thread::Builder::new()
            .name("camlock.schema-batch".to_owned())
            .stack_size(VALIDATION_STACK_SIZE)
            .spawn(move || {
                while let Ok(job) = rx.recv() {
                    let result = evaluate_on_current_thread(
                        &job.text,
                        &prepared,
                        job.status_code,
                        job.deadline,
                        &limits,
                    );
                    let _ = job.reply.send(result);
                }
            })
            .map_err(|_| CamlockError::new(ErrorCode::ValidationUnavailable))?;
        Ok(Self {
            tx: Some(tx),
            join: Some(join),
        })
    }

    fn is_finished(&self) -> bool {
        self.join.as_ref().is_some_and(JoinHandle::is_finished)
    }

    fn execute(
        &self,
        text: String,
        status_code: Option<u16>,
        deadline: Option<Instant>,
    ) -> Result<StrictJsonObject> {
        let tx = self
            .tx
            .as_ref()
            .ok_or_else(|| error_with_status(ErrorCode::ValidationUnavailable, status_code))?;
        let (reply_tx, reply_rx) = mpsc::channel();
        tx.send(BatchWork {
            text,
            status_code,
            deadline,
            reply: reply_tx,
        })
        .map_err(|_| error_with_status(ErrorCode::ValidationUnavailable, status_code))?;
        reply_rx
            .recv()
            .map_err(|_| error_with_status(ErrorCode::ValidationUnavailable, status_code))?
    }
}

impl Drop for BatchWorker {
    fn drop(&mut self) {
        drop(self.tx.take());
        if let Some(join) = self.join.take() {
            let _ = join.join();
        }
    }
}

pub(crate) struct BatchSchemaValidator {
    prepared: PreparedSchema,
    limits: ValidationLimits,
    deadline: Option<Instant>,
    budget_hit: bool,
    worker: Option<BatchWorker>,
}

impl BatchSchemaValidator {
    pub(crate) fn new(prepared: PreparedSchema, page_timeout: Duration) -> Self {
        Self::with_limits(prepared, page_timeout, ValidationLimits::standard())
    }

    pub(super) fn with_limits(
        prepared: PreparedSchema,
        page_timeout: Duration,
        limits: ValidationLimits,
    ) -> Self {
        let clamped = page_timeout.min(MAX_PAGE_TIMEOUT);
        let deadline = (limits.now)().checked_add(clamped);
        Self {
            prepared,
            limits,
            deadline,
            budget_hit: false,
            worker: None,
        }
    }

    pub(crate) fn budget_exhausted(&self) -> bool {
        self.budget_hit
            || self
                .deadline
                .is_some_and(|deadline| (self.limits.now)() >= deadline)
    }

    pub(crate) fn check_budget(&self, status_code: Option<u16>) -> Result<()> {
        if self.budget_exhausted() {
            return Err(error_with_status(ErrorCode::Timeout, status_code));
        }
        Ok(())
    }

    pub(crate) fn validate(
        &mut self,
        text: &str,
        status_code: Option<u16>,
    ) -> Result<StrictJsonObject> {
        if self.budget_hit {
            return Err(error_with_status(ErrorCode::Timeout, status_code));
        }
        let now = (self.limits.now)();
        let (item_deadline, clipped) = match self.deadline {
            Some(page_deadline) => {
                let remaining = page_deadline.checked_duration_since(now);
                let Some(remaining) = remaining.filter(|duration| !duration.is_zero()) else {
                    self.budget_hit = true;
                    return Err(error_with_status(ErrorCode::Timeout, status_code));
                };
                if self.prepared.uses_regex {
                    if remaining < self.limits.regex_timeout {
                        (Some(page_deadline), true)
                    } else {
                        (now.checked_add(self.limits.regex_timeout), false)
                    }
                } else {
                    (Some(page_deadline), false)
                }
            }
            None => (
                self.prepared
                    .uses_regex
                    .then(|| now.checked_add(self.limits.regex_timeout))
                    .flatten(),
                false,
            ),
        };
        if self.worker.as_ref().is_some_and(BatchWorker::is_finished) {
            self.worker = None;
        }
        if self.worker.is_none() {
            let worker = BatchWorker::spawn(self.prepared.clone(), self.limits.clone())
                .map_err(|err| error_with_status(err.code(), status_code))?;
            self.worker = Some(worker);
        }
        let Some(worker) = self.worker.as_ref() else {
            return Err(error_with_status(
                ErrorCode::ValidationUnavailable,
                status_code,
            ));
        };
        let result = worker.execute(text.to_owned(), status_code, item_deadline);
        if let Err(ref err) = result {
            if err.code() == ErrorCode::ValidationUnavailable {
                self.worker = None;
            } else if err.code() == ErrorCode::Timeout
                && (clipped
                    || self
                        .deadline
                        .is_some_and(|deadline| (self.limits.now)() >= deadline))
            {
                self.budget_hit = true;
            }
        }
        let parsed = result?;
        self.check_budget(status_code)?;
        Ok(parsed)
    }
}

struct Pending<'a> {
    contents: &'a StrictJsonValue,
    base: String,
    scope: Vec<String>,
    checks_schema: bool,
}

struct SchemaPreparation {
    regexes: RegexCache,
    uses_regex: bool,
    checked: HashSet<usize>,
    visited: HashSet<(usize, String, Vec<String>)>,
}

impl SchemaPreparation {
    fn run(
        root: Arc<StrictJsonValue>,
        budget: &mut ValidationBudget,
        limits: &ValidationLimits,
    ) -> Result<PreparedSchema> {
        let base = schema_id(&root).unwrap_or("").to_owned();
        let registry = SchemaRegistry::with_user_schema(Arc::clone(&root), &base)?;
        let meta_registry = SchemaRegistry::meta_only()?;
        let meta_schema = meta_registry.meta_schema_value()?;
        let uses_regex = mentions_regex(&root);
        let mut preparation = Self {
            regexes: RegexCache::new(),
            uses_regex,
            checked: HashSet::new(),
            visited: HashSet::new(),
        };
        let mut pending = vec![Pending {
            contents: &root,
            base: base.clone(),
            scope: Vec::new(),
            checks_schema: true,
        }];
        while let Some(item) = pending.pop() {
            budget.consume(1)?;
            let Some(object) = item.contents.as_object() else {
                continue;
            };
            preparation.check(object, &item, &meta_registry, meta_schema, budget, limits)?;
            let node_id = std::ptr::from_ref(object).addr();
            if !preparation
                .visited
                .insert((node_id, item.base.clone(), item.scope.clone()))
            {
                continue;
            }
            for (keyword, is_dynamic) in [("$ref", false), ("$dynamicRef", true)] {
                let Some(raw_ref) = object.get(keyword) else {
                    continue;
                };
                let reference = raw_ref.as_str().ok_or_else(invalid_schema)?;
                let resolved = registry.lookup(reference, &item.base, &item.scope, is_dynamic)?;
                if resolved.contents.as_bool().is_none() && resolved.contents.as_object().is_none()
                {
                    return Err(invalid_schema());
                }
                pending.push(Pending {
                    contents: resolved.contents,
                    base: resolved.base,
                    scope: resolved.scope,
                    checks_schema: true,
                });
            }
            for child in subresources(object) {
                pending.push(Pending {
                    contents: child,
                    base: subresource_base(child, &item.base),
                    scope: item.scope.clone(),
                    checks_schema: false,
                });
            }
        }
        Ok(PreparedSchema {
            root,
            uses_regex: preparation.uses_regex,
            base,
            registry: Arc::new(registry),
            regexes: Arc::new(preparation.regexes),
        })
    }

    fn check(
        &mut self,
        object: &StrictJsonObject,
        item: &Pending<'_>,
        meta_registry: &SchemaRegistry,
        meta_schema: &StrictJsonValue,
        budget: &mut ValidationBudget,
        limits: &ValidationLimits,
    ) -> Result<()> {
        if let Some(dialect) = object.get("$schema") {
            let Some(dialect) = dialect.as_str() else {
                return Err(invalid_schema());
            };
            let draft_with_hash = format!("{DRAFT_2020_12_SCHEMA_URI}#");
            if dialect != DRAFT_2020_12_SCHEMA_URI && dialect != draft_with_hash {
                return Err(invalid_schema());
            }
        }
        if !item.checks_schema {
            return Ok(());
        }
        let node_id = std::ptr::from_ref(object).addr();
        if !self.checked.insert(node_id) {
            return Ok(());
        }
        let mut evaluator = SchemaEvaluator::new(
            meta_registry,
            budget,
            &mut self.regexes,
            limits.max_depth * 4,
            true,
        );
        if !evaluator.is_valid(item.contents, meta_schema, DRAFT_2020_12_SCHEMA_URI)? {
            return Err(invalid_schema());
        }
        self.uses_regex = self.uses_regex || mentions_regex(item.contents);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::*;

    fn ok_schema(json: &str) -> Result<PreparedSchema> {
        prepare_schema(&Schema::from_json_str(json))
    }

    #[test]
    fn regex_dialect_and_safety_limits() -> Result<()> {
        let unicode = ok_schema(
            r#"{"type":"object","properties":{"word":{"type":"string","pattern":"^\\p{L}+$"}}}"#,
        )?;
        assert!(validate_structured_json(r#"{"word":"café"}"#, &unicode, Some(200)).is_ok());
        assert_eq!(
            validate_structured_json(r#"{"word":"abc1"}"#, &unicode, Some(200))
                .err()
                .map(|e| e.code()),
            Some(ErrorCode::InvalidStructuredOutput)
        );

        assert_eq!(
            ok_schema(r#"{"type":"object","properties":{"a":{"pattern":"("}}}"#)
                .err()
                .map(|e| e.code()),
            Some(ErrorCode::InvalidSchema)
        );
        assert_eq!(
            ok_schema(r#"{"type":"object","properties":{"a":{"pattern":"(?=a)a"}}}"#)
                .err()
                .map(|e| e.code()),
            Some(ErrorCode::InvalidSchema)
        );
        assert_eq!(
            ok_schema(r#"{"type":"object","properties":{"a":{"pattern":"(a)\\1"}}}"#)
                .err()
                .map(|e| e.code()),
            Some(ErrorCode::InvalidSchema)
        );

        let redos = ok_schema(
            r#"{"type":"object","properties":{"a":{"type":"string","pattern":"^(a+)+b$"}}}"#,
        )?;
        let long_a = format!(r#"{{"a":"{}c"}}"#, "a".repeat(200));
        let start = Instant::now();
        assert_eq!(
            validate_structured_json(&long_a, &redos, Some(200))
                .err()
                .map(|e| e.code()),
            Some(ErrorCode::InvalidStructuredOutput)
        );
        assert!(start.elapsed() < Duration::from_secs(1));

        let mut many_props = String::from(r#"{"type":"object","properties":{"#);
        for index in 0..515 {
            if index > 0 {
                many_props.push(',');
            }
            let _ = std::fmt::Write::write_fmt(
                &mut many_props,
                format_args!(r#""p{index}":{{"pattern":"^x{index}$"}}"#),
            );
        }
        many_props.push_str("}}");
        assert_eq!(
            ok_schema(&many_props).err().map(|e| e.code()),
            Some(ErrorCode::InvalidSchema)
        );

        assert!(
            ok_schema(r#"{"type":"object","properties":{"h":{"pattern":"a{60000}"}}}"#).is_ok()
        );
        let mut heavy_props = String::from(r#"{"type":"object","properties":{"#);
        for index in 0..12 {
            if index > 0 {
                heavy_props.push(',');
            }
            let _ = std::fmt::Write::write_fmt(
                &mut heavy_props,
                format_args!(
                    r#""h{index}":{{"pattern":"a{{{count}}}"}}"#,
                    count = 60_000 + index
                ),
            );
        }
        heavy_props.push_str("}}");
        assert_eq!(
            ok_schema(&heavy_props).err().map(|e| e.code()),
            Some(ErrorCode::InvalidSchema)
        );

        let mut unicode_heavy = String::from(r#"{"type":"object","properties":{"#);
        for index in 0..400 {
            if index > 0 {
                unicode_heavy.push(',');
            }
            let _ = std::fmt::Write::write_fmt(
                &mut unicode_heavy,
                format_args!(r#""u{index}":{{"pattern":"^\\p{{L}}\\p{{N}}\\w\\d\\s{index}$"}}"#),
            );
        }
        unicode_heavy.push_str("}}");
        assert_eq!(
            ok_schema(&unicode_heavy).err().map(|e| e.code()),
            Some(ErrorCode::InvalidSchema)
        );
        Ok(())
    }

    #[test]
    fn scalar_length_and_unique_items_distinctions() -> Result<()> {
        let len_schema = ok_schema(
            r#"{"type":"object","properties":{"s":{"type":"string","minLength":2,"maxLength":2}}}"#,
        )?;
        assert!(validate_structured_json(r#"{"s":"e\u0301"}"#, &len_schema, Some(200)).is_ok());
        assert!(
            validate_structured_json(
                r#"{"s":"\ud83d\ude00\ud83d\ude01"}"#,
                &len_schema,
                Some(200)
            )
            .is_ok()
        );
        assert_eq!(
            validate_structured_json(r#"{"s":"\ud83d\ude00"}"#, &len_schema, Some(200))
                .err()
                .map(|e| e.code()),
            Some(ErrorCode::InvalidStructuredOutput)
        );

        let unique_schema =
            ok_schema(r#"{"type":"object","properties":{"a":{"uniqueItems":true}}}"#)?;
        assert_eq!(
            validate_structured_json(r#"{"a":[1,1.0]}"#, &unique_schema, Some(200))
                .err()
                .map(|e| e.code()),
            Some(ErrorCode::InvalidStructuredOutput)
        );
        assert!(
            validate_structured_json(r#"{"a":[1,true,0,false]}"#, &unique_schema, Some(200))
                .is_ok()
        );
        Ok(())
    }

    #[test]
    fn schema_from_value_and_deep_stack_safety() -> Result<()> {
        let value = serde_json::json!({
            "type": "object",
            "properties": { "name": { "type": "string" } },
            "required": ["name"]
        });
        let prepared = prepare_schema(&Schema::from_value(value))?;
        assert!(validate_structured_json(r#"{"name":"ok"}"#, &prepared, Some(200)).is_ok());
        assert_eq!(
            validate_structured_json("{}", &prepared, Some(200))
                .err()
                .map(|e| e.code()),
            Some(ErrorCode::InvalidStructuredOutput)
        );

        let recursive = ok_schema(
            r##"{"type":"object","$ref":"#/$defs/node","$defs":{"node":{"type":"object","properties":{"c":{"$ref":"#/$defs/node"}}}}}"##,
        )?;
        let depth_200 = format!("{}{}{}", r#"{"c":"#.repeat(100), "{}", "}".repeat(100));
        assert!(validate_structured_json(&depth_200, &recursive, Some(200)).is_ok());
        let depth_260 = format!("{}{}{}", r#"{"c":"#.repeat(260), "{}", "}".repeat(260));
        assert_eq!(
            validate_structured_json(&depth_260, &recursive, Some(200))
                .err()
                .map(|e| e.code()),
            Some(ErrorCode::InvalidSchema)
        );
        Ok(())
    }

    #[test]
    fn batch_validator_handles_duration_max_and_clipped_vs_unclipped_timeout() -> Result<()> {
        let regex_schema = ok_schema(
            r#"{"type":"object","properties":{"s":{"type":"string","pattern":"^[a-z]+$"}}}"#,
        )?;
        let mut max_validator = BatchSchemaValidator::new(regex_schema.clone(), Duration::MAX);
        assert!(!max_validator.budget_exhausted());
        assert!(max_validator.validate(r#"{"s":"abc"}"#, Some(200)).is_ok());

        let base_time = Instant::now();
        let clock_state = Arc::new(Mutex::new(base_time));
        let clock: ClockFn = {
            let state = Arc::clone(&clock_state);
            Arc::new(move || state.lock().map_or(base_time, |guard| *guard))
        };
        let limits = ValidationLimits {
            regex_timeout: Duration::from_secs(3),
            max_depth: DEFAULT_SCHEMA_MAX_DEPTH,
            max_steps: 5,
            now: clock,
        };
        // Remaining 10s >= 3s -> unclipped item timeout isolates without exhausting page budget.
        let mut unclipped = BatchSchemaValidator::with_limits(
            regex_schema.clone(),
            Duration::from_secs(10),
            limits.clone(),
        );
        assert_eq!(
            unclipped
                .validate(r#"{"s":"abc"}"#, Some(200))
                .err()
                .map(|e| e.code()),
            Some(ErrorCode::Timeout)
        );
        assert!(!unclipped.budget_exhausted());

        // Remaining 1s < 3s -> clipped timeout marks page budget exhausted.
        let mut clipped = BatchSchemaValidator::with_limits(
            regex_schema.clone(),
            Duration::from_secs(1),
            limits.clone(),
        );
        assert_eq!(
            clipped
                .validate(r#"{"s":"abc"}"#, Some(200))
                .err()
                .map(|e| e.code()),
            Some(ErrorCode::Timeout)
        );
        assert!(clipped.budget_exhausted());
        // Once budget_hit is latched, subsequent validate calls fail fast even before page_deadline.
        assert_eq!(
            clipped
                .validate(r#"{"s":"abc"}"#, Some(200))
                .err()
                .map(|e| e.code()),
            Some(ErrorCode::Timeout)
        );

        // Non-regex schema hitting max_steps while page budget remains isolates the item timeout.
        let plain_schema = ok_schema(r#"{"type":"object","properties":{"a":{"type":"integer"}}}"#)?;
        let mut plain =
            BatchSchemaValidator::with_limits(plain_schema, Duration::from_secs(60), limits);
        assert_eq!(
            plain
                .validate(r#"{"a":1}"#, Some(200))
                .err()
                .map(|e| e.code()),
            Some(ErrorCode::Timeout)
        );
        assert!(!plain.budget_exhausted());
        assert!(plain.check_budget(Some(200)).is_ok());

        // Crossing page deadline before or after an item fails with Timeout.
        let clock_after = Arc::new(Mutex::new(base_time));
        let clock_after_fn: ClockFn = {
            let state = Arc::clone(&clock_after);
            Arc::new(move || state.lock().map_or(base_time, |guard| *guard))
        };
        let mut expiring = BatchSchemaValidator::with_limits(
            regex_schema,
            Duration::from_secs(5),
            ValidationLimits {
                regex_timeout: Duration::from_secs(3),
                max_depth: DEFAULT_SCHEMA_MAX_DEPTH,
                max_steps: DEFAULT_MAX_STEPS,
                now: clock_after_fn,
            },
        );
        assert!(expiring.validate(r#"{"s":"ok"}"#, Some(200)).is_ok());
        if let Ok(mut guard) = clock_after.lock() {
            *guard = base_time + Duration::from_secs(5);
        }
        assert!(expiring.budget_exhausted());
        assert_eq!(
            expiring
                .validate(r#"{"s":"ok"}"#, Some(200))
                .err()
                .map(|e| e.code()),
            Some(ErrorCode::Timeout)
        );
        Ok(())
    }

    #[test]
    fn batch_validator_recovers_after_worker_panic() -> Result<()> {
        let plain_schema = ok_schema(r#"{"type":"object","properties":{"a":{"type":"integer"}}}"#)?;
        let base_time = Instant::now();
        let calls = Arc::new(AtomicUsize::new(0));
        let clock: ClockFn = {
            let calls = Arc::clone(&calls);
            Arc::new(move || {
                assert!(
                    !(std::thread::current().name() == Some("camlock.schema-batch")
                        && calls.fetch_add(1, Ordering::SeqCst) == 0),
                    "simulated worker panic"
                );
                base_time
            })
        };
        let limits = ValidationLimits {
            regex_timeout: Duration::from_secs(3),
            max_depth: DEFAULT_SCHEMA_MAX_DEPTH,
            max_steps: DEFAULT_MAX_STEPS,
            now: clock,
        };
        let mut validator =
            BatchSchemaValidator::with_limits(plain_schema, Duration::from_secs(10), limits);
        assert_eq!(
            validator
                .validate(r#"{"a":1}"#, Some(200))
                .err()
                .map(|e| e.code()),
            Some(ErrorCode::ValidationUnavailable)
        );
        assert!(validator.validate(r#"{"a":1}"#, Some(200)).is_ok());
        Ok(())
    }
}
