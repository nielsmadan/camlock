import {
  BatchStatus,
  Privacy,
  Provider,
  RequestKind,
  type AbortSignalLike,
  type BatchCounts,
  type BatchJob,
  type BatchResult,
  type BatchResultsPage,
  type Choice,
  type Completion,
  type Decision,
  type Embeddings,
  type FetchLike,
  type JSONObject,
  type KeyStatus,
  type Message,
  type ModelInfo,
  type ModelPricing,
  type RankedDocument,
  type Ranking,
  type ReasoningEffort,
  type Usage,
} from '../contracts.js';
import { CamlockError, ErrorCode } from '../errors.js';
import { ExactDecimal } from './decimal.js';
import {
  decodeBase64,
  littleEndianFloat32s,
  parseRetryAfter,
  requestURL,
  sendHttp,
} from './http.js';
import type { HttpMethod, QueryItems } from './http.js';
import {
  decodeUtf8JsonBytes,
  isStrictJsonArray,
  isStrictJsonNumber,
  isStrictJsonObject,
  parseStrictJsonObject,
  serializeStrictJson,
  type FloatParseMode,
  type StrictJsonNumber,
  type StrictJsonObject,
  type StrictJsonValue,
} from './json.js';
import { freezeMap } from './readonly-map.js';
import { freezeSet } from './readonly-set.js';
import type { BatchSchemaValidator, PreparedSchema, ValidationLimits } from './schema/index.js';
import { copyString, isBlank } from './text.js';

export const API_URL = 'https://openrouter.ai/api';
export const CONNECTION_TIMEOUT = 10;

type Json = StrictJsonValue | undefined;

const STATUS_ERRORS: ReadonlyMap<number, ErrorCode> = /* @__PURE__ */ new Map<number, ErrorCode>([
  [400, ErrorCode.INVALID_REQUEST],
  [401, ErrorCode.KEY_REJECTED],
  [402, ErrorCode.CREDITS_REQUIRED],
  [403, ErrorCode.FORBIDDEN],
  [408, ErrorCode.TIMEOUT],
  [422, ErrorCode.INVALID_REQUEST],
  [429, ErrorCode.RATE_LIMITED],
  [504, ErrorCode.TIMEOUT],
]);

const KEY_ERRORS: ReadonlySet<ErrorCode> = /* @__PURE__ */ new Set<ErrorCode>([
  ErrorCode.KEY_REJECTED,
  ErrorCode.FORBIDDEN,
  ErrorCode.CREDITS_REQUIRED,
]);

const PROVIDER_ERROR_ENTRIES: readonly (readonly [string, ErrorCode])[] = [
  ['authentication', ErrorCode.KEY_REJECTED],
  ['permission_denied', ErrorCode.FORBIDDEN],
  ['payment_required', ErrorCode.CREDITS_REQUIRED],
  ['rate_limit_exceeded', ErrorCode.RATE_LIMITED],
  ['timeout', ErrorCode.TIMEOUT],
  ['invalid_request', ErrorCode.INVALID_REQUEST],
  ['content_policy_violation', ErrorCode.CONTENT_FILTERED],
  ['refusal', ErrorCode.CONTENT_FILTERED],
];

const PROVIDER_ERRORS: ReadonlyMap<string, ErrorCode> = /* @__PURE__ */ new Map(
  PROVIDER_ERROR_ENTRIES,
);

const BATCH_ITEM_ERRORS: ReadonlyMap<string, ErrorCode> = /* @__PURE__ */ new Map([
  ...PROVIDER_ERROR_ENTRIES,
  ...[
    'context_length_exceeded',
    'max_tokens_exceeded',
    'token_limit_exceeded',
    'string_too_long',
    'invalid_prompt',
    'payload_too_large',
    'unprocessable',
    'invalid_image',
    'image_too_large',
    'image_too_small',
    'unsupported_image_format',
    'image_not_found',
    'image_download_failed',
    'precondition_failed',
    'not_found',
  ].map((name) => [name, ErrorCode.INVALID_REQUEST] as const),
]);

const BATCH_STATUSES: ReadonlyMap<string, BatchStatus> = /* @__PURE__ */ new Map<
  string,
  BatchStatus
>([
  ['validating', BatchStatus.PENDING],
  ['in_progress', BatchStatus.IN_PROGRESS],
  ['finalizing', BatchStatus.IN_PROGRESS],
  ['cancelling', BatchStatus.CANCELLING],
  ['completed', BatchStatus.COMPLETED],
  ['failed', BatchStatus.FAILED],
  ['expired', BatchStatus.EXPIRED],
  ['cancelled', BatchStatus.CANCELLED],
]);

type Remap = ReadonlyMap<number, ErrorCode>;

const SUBMIT_REMAP: Remap = /* @__PURE__ */ new Map<number, ErrorCode>([
  [413, ErrorCode.INVALID_REQUEST],
]);
const STATUS_REMAP: Remap = /* @__PURE__ */ new Map<number, ErrorCode>([
  [404, ErrorCode.BATCH_NOT_FOUND],
  [410, ErrorCode.BATCH_EXPIRED],
]);
const RESULTS_REMAP: Remap = /* @__PURE__ */ new Map<number, ErrorCode>([
  [404, ErrorCode.BATCH_NOT_FOUND],
  [409, ErrorCode.BATCH_NOT_READY],
  [410, ErrorCode.BATCH_EXPIRED],
  [413, ErrorCode.INVALID_RESPONSE],
]);
const CANCEL_REMAP: Remap = /* @__PURE__ */ new Map<number, ErrorCode>([
  [404, ErrorCode.BATCH_NOT_FOUND],
  [409, ErrorCode.INVALID_REQUEST],
]);
const DELETE_REMAP: Remap = /* @__PURE__ */ new Map<number, ErrorCode>([
  [404, ErrorCode.BATCH_NOT_FOUND],
  [409, ErrorCode.BATCH_NOT_READY],
]);

const KIND_ROUTES = {
  [RequestKind.COMPLETION]: { path: 'v1/chat/completions', modality: 'text' },
  [RequestKind.DECISION]: { path: 'alpha/decisions', modality: 'decisions' },
  [RequestKind.EMBEDDING]: { path: 'v1/embeddings', modality: 'embeddings' },
  [RequestKind.RERANK]: { path: 'v1/rerank', modality: 'rerank' },
} as const;

function objectValue(value: Json): StrictJsonObject | null {
  return value !== undefined && isStrictJsonObject(value) ? value : null;
}

function arrayValue(value: Json): readonly StrictJsonValue[] | null {
  return value !== undefined && isStrictJsonArray(value) ? value : null;
}

function numberValue(value: Json): StrictJsonNumber | null {
  return value !== undefined && isStrictJsonNumber(value) ? value : null;
}

function stringValue(value: Json): string | null {
  return typeof value === 'string' ? value : null;
}

function member(object: StrictJsonObject | null, key: string): Json {
  return object?.entries.get(key);
}

function isPresent(value: Json): value is StrictJsonValue {
  return value !== undefined && value !== null;
}

function isTruthy(value: Json): boolean {
  if (value === undefined || value === null) return false;
  if (typeof value === 'boolean') return value;
  if (typeof value === 'string') return value.length > 0;
  if (isStrictJsonArray(value)) return value.length > 0;
  if (isStrictJsonNumber(value)) return value.value !== 0;
  return value.entries.size > 0;
}

function integerValue(value: Json): number | null {
  const number = numberValue(value);
  return number !== null && number.isInteger && Number.isSafeInteger(number.value)
    ? number.value
    : null;
}

function nonnegativeInt(value: Json): number | null {
  const number = integerValue(value);
  return number !== null && number >= 0 ? number : null;
}

function finiteFloat(value: Json): number | null {
  const number = numberValue(value);
  return number !== null && Number.isFinite(number.value) ? number.value : null;
}

function nonnegativeFloat(value: Json): number | null {
  const number = finiteFloat(value);
  return number !== null && number >= 0 ? number : null;
}

function nonblankString(value: Json): string | null {
  const text = stringValue(value);
  return text !== null && !isBlank(text) ? copyString(text) : null;
}

function jsonObject(entries: Iterable<readonly [string, StrictJsonValue]>): StrictJsonObject {
  return { kind: 'object', entries: new Map(entries) };
}

function jsonInteger(value: number): StrictJsonNumber {
  return { kind: 'number', lexeme: String(value), isInteger: true, value };
}

function invalidResponse(status: number): CamlockError {
  return new CamlockError(ErrorCode.INVALID_RESPONSE, { statusCode: status });
}

function readObject(body: Uint8Array, floatMode: FloatParseMode): StrictJsonObject | null {
  try {
    return parseStrictJsonObject(decodeUtf8JsonBytes(body), { floatMode });
  } catch {
    return null;
  }
}

function encodePayload(payload: StrictJsonObject): string {
  try {
    return serializeStrictJson(payload);
  } catch {
    throw new CamlockError(ErrorCode.INVALID_REQUEST);
  }
}

export function providerError(
  status: number,
  details: Json,
  retryAfter: number | null = null,
): CamlockError {
  let code = STATUS_ERRORS.get(status) ?? ErrorCode.PROVIDER_ERROR;
  const object = objectValue(details);
  if (object !== null) {
    const successful = status >= 200 && status < 300;
    const numericCode = integerValue(member(object, 'code'));
    if (numericCode !== null && successful) code = STATUS_ERRORS.get(numericCode) ?? code;
    const metadata = objectValue(member(object, 'metadata'));
    if (metadata !== null) {
      const errorType = stringValue(member(metadata, 'error_type'));
      if (errorType !== null) code = PROVIDER_ERRORS.get(errorType) ?? code;
      if (
        (status === 404 || (successful && numericCode === 404)) &&
        member(metadata, 'failed_routing_step') === 'Filter by Data Policy'
      ) {
        code = ErrorCode.PRIVACY_UNAVAILABLE;
      }
    }
  }
  return new CamlockError(code, { statusCode: status, retryAfter });
}

function failure(
  status: number,
  details: Json,
  retryAfter: number | null,
  apiKey: string | null,
): CamlockError {
  const error = providerError(status, details, retryAfter);
  if (apiKey === null && KEY_ERRORS.has(error.code)) {
    return new CamlockError(ErrorCode.PROVIDER_ERROR, { statusCode: status, retryAfter });
  }
  return error;
}

function routing(privacy: Privacy, requireParameters = false): StrictJsonObject | null {
  const entries: [string, StrictJsonValue][] = [];
  if (requireParameters) entries.push(['require_parameters', true]);
  if (privacy === Privacy.NO_TRAINING) entries.push(['data_collection', 'deny']);
  else if (privacy === Privacy.ZDR) entries.push(['zdr', true]);
  return entries.length === 0 ? null : jsonObject(entries);
}

function withRouting(
  entries: [string, StrictJsonValue][],
  privacy: Privacy,
  requireParameters = false,
): StrictJsonObject {
  const provider = routing(privacy, requireParameters);
  if (provider !== null) entries.push(['provider', provider]);
  return jsonObject(entries);
}

function responseModel(result: StrictJsonObject, status: number): string {
  const model = nonblankString(member(result, 'model'));
  if (model === null) throw invalidResponse(status);
  return model;
}

function usage(
  result: StrictJsonObject,
  promptField: string,
  completionField: string | null,
): Usage | null {
  const fields = objectValue(member(result, 'usage'));
  if (fields === null) return null;
  let completion: number | null = null;
  let reasoning: number | null = null;
  if (completionField !== null) {
    completion = nonnegativeInt(member(fields, completionField));
    const details = objectValue(member(fields, `${completionField}_details`));
    reasoning = nonnegativeInt(member(details, 'reasoning_tokens'));
  }
  return Object.freeze({
    promptTokens: nonnegativeInt(member(fields, promptField)),
    completionTokens: completion,
    reasoningTokens: reasoning,
    cost: nonnegativeFloat(member(fields, 'cost')),
  });
}

function completionUsage(result: StrictJsonObject): Usage | null {
  return usage(result, 'prompt_tokens', 'completion_tokens');
}

function messagePayload(messages: readonly Message[]): StrictJsonValue {
  return messages.map((message) =>
    jsonObject([
      ['role', message.role],
      ['content', message.content],
    ]),
  );
}

function completionBody(
  model: string,
  messages: readonly Message[],
  schema: PreparedSchema | null,
  reasoningEffort: ReasoningEffort | null,
  maxTokens: number | null,
): [string, StrictJsonValue][] {
  const body: [string, StrictJsonValue][] = [
    ['model', model],
    ['messages', messagePayload(messages)],
    ['stream', false],
  ];
  if (reasoningEffort !== null) body.push(['reasoning', jsonObject([['effort', reasoningEffort]])]);
  if (maxTokens !== null) body.push(['max_tokens', jsonInteger(maxTokens)]);
  if (schema !== null) {
    const format = jsonObject([
      ['name', 'camlock_response'],
      ['strict', true],
      ['schema', schema.wire],
    ]);
    body.push([
      'response_format',
      jsonObject([
        ['type', 'json_schema'],
        ['json_schema', format],
      ]),
    ]);
  }
  return body;
}

function checkFinish(choice: StrictJsonObject, status: number): void {
  const finish = member(choice, 'finish_reason');
  if (finish === 'error') throw new CamlockError(ErrorCode.PROVIDER_ERROR, { statusCode: status });
  if (
    finish === 'content_filter' ||
    isTruthy(member(objectValue(member(choice, 'message')), 'refusal'))
  ) {
    throw new CamlockError(ErrorCode.CONTENT_FILTERED, { statusCode: status });
  }
  if (isPresent(finish) && typeof finish !== 'string') throw invalidResponse(status);
  if (finish !== 'stop') {
    throw new CamlockError(ErrorCode.INCOMPLETE_RESPONSE, { statusCode: status });
  }
}

function completionFields(
  result: StrictJsonObject,
  status: number,
): { readonly model: string; readonly text: string } {
  const choices = arrayValue(member(result, 'choices'));
  const objects = choices?.map(objectValue) ?? [];
  const first = objects[0];
  if (first === undefined || first === null || objects.some((choice) => choice === null)) {
    throw invalidResponse(status);
  }
  for (const choice of objects) {
    const error = member(choice, 'error');
    if (isPresent(error)) throw providerError(status, error);
  }
  checkFinish(first, status);
  const model = responseModel(result, status);
  const message = objectValue(member(first, 'message'));
  if (message === null) throw invalidResponse(status);
  const content = member(message, 'content');
  if (isPresent(content) && typeof content !== 'string') throw invalidResponse(status);
  if (
    typeof content !== 'string' ||
    isBlank(content) ||
    isTruthy(member(message, 'tool_calls')) ||
    isTruthy(member(message, 'function_call'))
  ) {
    throw new CamlockError(ErrorCode.INCOMPLETE_RESPONSE, { statusCode: status });
  }
  return { model, text: copyString(content) };
}

function probability(value: Json): number | null {
  const number = nonnegativeFloat(value);
  return number !== null && number <= 1 ? number : null;
}

function hasExactKeys(object: StrictJsonObject, names: readonly string[]): boolean {
  return object.entries.size === names.length && names.every((name) => object.entries.has(name));
}

function decisionAnswers(
  value: Json,
  names: readonly string[],
  status: number,
): ReadonlyMap<string, number> {
  const answers = objectValue(value);
  if (answers === null || !hasExactKeys(answers, names)) throw invalidResponse(status);
  const probabilities = new Map<string, number>();
  for (const [name, entry] of answers.entries) {
    const answer = objectValue(entry);
    if (answer === null) throw invalidResponse(status);
    const type = member(answer, 'type');
    if (type === 'refusal') {
      throw new CamlockError(ErrorCode.CONTENT_FILTERED, { statusCode: status });
    }
    const number = probability(member(answer, 'noul'));
    if (type !== 'noul' || number === null) throw invalidResponse(status);
    probabilities.set(name, number);
  }
  return freezeMap(names.map((name) => [name, probabilities.get(name) ?? 0] as const));
}

function choiceAnswer(
  value: Json,
  options: readonly string[],
  status: number,
): { readonly winner: string; readonly probabilities: ReadonlyMap<string, number> } {
  const answers = objectValue(value);
  const answer = answers !== null && hasExactKeys(answers, ['choice']) ? answers : null;
  const choice = objectValue(member(answer, 'choice'));
  if (choice === null) throw invalidResponse(status);
  const type = member(choice, 'type');
  if (type === 'refusal') {
    throw new CamlockError(ErrorCode.CONTENT_FILTERED, { statusCode: status });
  }
  const winner = stringValue(member(choice, 'choice'));
  const raw = objectValue(member(choice, 'probabilities'));
  if (
    type !== 'choice' ||
    winner === null ||
    !options.includes(winner) ||
    raw === null ||
    !hasExactKeys(raw, options)
  ) {
    throw invalidResponse(status);
  }
  const entries = options.map((option) => {
    const number = probability(member(raw, option));
    if (number === null) throw invalidResponse(status);
    return [option, number] as const;
  });
  return { winner: copyString(winner), probabilities: freezeMap(entries) };
}

function vector(value: Json, status: number): readonly number[] {
  let numbers: (number | null)[];
  if (typeof value === 'string') {
    const raw = decodeBase64(value);
    if (raw === null || raw.byteLength === 0 || raw.byteLength % 4 !== 0) {
      throw invalidResponse(status);
    }
    numbers = littleEndianFloat32s(raw);
  } else {
    numbers = arrayValue(value)?.map(finiteFloat) ?? [];
  }
  const values: number[] = [];
  for (const number of numbers) {
    if (number === null) throw invalidResponse(status);
    values.push(number);
  }
  if (values.length === 0) throw invalidResponse(status);
  return Object.freeze(values);
}

function embeddingVectors(
  value: Json,
  count: number,
  dimensions: number | null,
  status: number,
): readonly (readonly number[])[] {
  const data = arrayValue(value);
  if (data === null || data.length !== count) throw invalidResponse(status);
  const indexed = objectValue(data[0])?.entries.has('index') === true;
  const vectors = new Array<readonly number[]>(count);
  for (const [position, item] of data.entries()) {
    const object = objectValue(item);
    if (object === null || object.entries.has('index') !== indexed) throw invalidResponse(status);
    const index = indexed ? integerValue(member(object, 'index')) : position;
    if (index === null || index < 0 || index >= count || vectors[index] !== undefined) {
      throw invalidResponse(status);
    }
    vectors[index] = vector(member(object, 'embedding'), status);
  }
  const length = vectors[0]?.length ?? 0;
  if (
    vectors.some((entry) => entry.length !== length) ||
    (dimensions !== null && dimensions !== length)
  ) {
    throw invalidResponse(status);
  }
  return Object.freeze(vectors);
}

function rankedDocuments(
  value: Json,
  count: number,
  limit: number,
  status: number,
): readonly RankedDocument[] {
  const results = arrayValue(value);
  if (results === null || results.length === 0 || results.length > limit) {
    throw invalidResponse(status);
  }
  const seen = new Set<number>();
  const ranked: RankedDocument[] = [];
  for (const item of results) {
    const object = objectValue(item);
    const index = integerValue(member(object, 'index'));
    const score = finiteFloat(member(object, 'relevance_score'));
    if (index === null || index < 0 || index >= count || seen.has(index) || score === null) {
      throw invalidResponse(status);
    }
    seen.add(index);
    ranked.push(Object.freeze({ index, relevanceScore: score }));
  }
  ranked.sort((left, right) =>
    left.relevanceScore > right.relevanceScore
      ? -1
      : left.relevanceScore < right.relevanceScore
        ? 1
        : 0,
  );
  return Object.freeze(ranked);
}

function supportsStructuredOutput(entry: StrictJsonObject): boolean {
  return arrayValue(member(entry, 'supported_parameters'))?.includes('structured_outputs') ?? false;
}

function endpointPaths(entry: StrictJsonObject): string[] | null {
  const endpoints = arrayValue(member(entry, 'endpoints'));
  return endpoints === null
    ? null
    : endpoints.filter((path): path is string => typeof path === 'string');
}

function price(value: Json): string | null {
  const text = stringValue(value);
  return text === null ? null : ExactDecimal.validatePriceString(text);
}

function pricing(value: Json): ModelPricing {
  const prices = objectValue(value);
  return Object.freeze({
    prompt: price(member(prices, 'prompt')),
    completion: price(member(prices, 'completion')),
    request: price(member(prices, 'request')),
    inputCacheRead: price(member(prices, 'input_cache_read')),
    inputCacheWrite: price(member(prices, 'input_cache_write')),
  });
}

function catalogEntry(
  entry: StrictJsonObject,
  modelId: string,
  endpoints: readonly string[],
  requested: string,
  zdr: ReadonlyMap<string, boolean>,
  privacy: Privacy,
): ModelInfo {
  const zdrStructured = zdr.get(requested);
  const zdrAvailable = modelId === requested && zdrStructured !== undefined;
  let structured = supportsStructuredOutput(entry);
  if (privacy === Privacy.ZDR) structured = structured && zdrAvailable && zdrStructured === true;
  const contextLength = integerValue(member(entry, 'context_length'));
  return Object.freeze({
    provider: Provider.OPENROUTER,
    model: modelId,
    name: nonblankString(member(entry, 'name')),
    contextLength: contextLength !== null && contextLength > 0 ? contextLength : null,
    pricing: pricing(member(entry, 'pricing')),
    requestKinds: freezeSet(
      Object.values(RequestKind).filter((kind) =>
        endpoints.includes(`/api/${KIND_ROUTES[kind].path}`),
      ),
    ),
    structuredOutput: structured,
    zdrAvailable,
  });
}

function dataList(result: OpenRouterResult): readonly StrictJsonValue[] {
  const data = arrayValue(member(result.object, 'data'));
  if (data === null) throw invalidResponse(result.status);
  return data;
}

function isNonBatchError(result: StrictJsonObject): boolean {
  if (typeof member(result, 'id') === 'string' && member(result, 'status') === 'failed') {
    return false;
  }
  return isPresent(member(result, 'error'));
}

export function validateBatchPrivacy(privacy: Privacy): void {
  if (privacy === Privacy.ZDR) throw new CamlockError(ErrorCode.PRIVACY_UNAVAILABLE);
}

function batchCounts(value: Json): BatchCounts | null {
  const counts = objectValue(value);
  const total = nonnegativeInt(member(counts, 'total'));
  const completed = nonnegativeInt(member(counts, 'completed'));
  const failed = nonnegativeInt(member(counts, 'failed'));
  if (total === null || completed === null || failed === null) return null;
  return Object.freeze({ total, completed, failed });
}

function batchJob(result: StrictJsonObject, status: number): BatchJob {
  const id = nonblankString(member(result, 'id'));
  const rawStatus = stringValue(member(result, 'status'));
  const batchStatus = rawStatus === null ? undefined : BATCH_STATUSES.get(rawStatus);
  if (id === null || batchStatus === undefined) throw invalidResponse(status);
  return Object.freeze({
    provider: Provider.OPENROUTER,
    id,
    status: batchStatus,
    model: nonblankString(member(result, 'model')),
    counts: batchCounts(member(result, 'request_counts')),
    createdAt: nonnegativeInt(member(result, 'created_at')),
    expiresAt: nonnegativeInt(member(result, 'expires_at')),
    finalizedAt: nonnegativeInt(member(result, 'finalized_at')),
    usage: completionUsage(result),
  });
}

export function batchItemError(error: StrictJsonValue): ErrorCode {
  const details = objectValue(error);
  if (details === null) return ErrorCode.INVALID_RESPONSE;
  const type = stringValue(member(details, 'error_type'));
  const direct = type === null ? undefined : BATCH_ITEM_ERRORS.get(type);
  if (direct !== undefined) return direct;
  const nestedType = stringValue(member(objectValue(member(details, 'metadata')), 'error_type'));
  const nested = nestedType === null ? undefined : BATCH_ITEM_ERRORS.get(nestedType);
  if (nested !== undefined) return nested;
  const numeric = integerValue(member(details, 'code'));
  const mapped = numeric === null ? undefined : STATUS_ERRORS.get(numeric);
  if (mapped !== undefined) return mapped;
  if (member(details, 'type') === 'invalid_request_error') return ErrorCode.INVALID_REQUEST;
  return ErrorCode.PROVIDER_ERROR;
}

interface ResultsEnvelope {
  readonly entries: readonly (readonly [StrictJsonObject, string])[];
  readonly pagination:
    | { readonly hasMore: true; readonly nextCursor: string }
    | { readonly hasMore: false; readonly nextCursor: string | null };
}

function resultsEnvelope(
  result: StrictJsonObject,
  limit: number | null,
  status: number,
): ResultsEnvelope {
  const data = arrayValue(member(result, 'data'));
  if (data === null || (limit !== null && data.length > limit)) throw invalidResponse(status);
  const hasMore = member(result, 'has_more');
  if (typeof hasMore !== 'boolean') throw invalidResponse(status);
  const rawCursor = member(result, 'next_cursor');
  let nextCursor: string | null = null;
  if (isPresent(rawCursor)) {
    nextCursor = nonblankString(rawCursor);
    if (nextCursor === null) throw invalidResponse(status);
  }
  if (hasMore && nextCursor === null) throw invalidResponse(status);
  const seen = new Set<string>();
  const entries = data.map((item) => {
    const object = objectValue(item);
    const customId = nonblankString(member(object, 'custom_id'));
    if (object === null || customId === null || seen.has(customId)) {
      throw invalidResponse(status);
    }
    seen.add(customId);
    return [object, customId] as const;
  });
  const pagination: ResultsEnvelope['pagination'] =
    hasMore && nextCursor !== null ? { hasMore: true, nextCursor } : { hasMore: false, nextCursor };
  return { entries, pagination };
}

function batchItemFailure(id: string, error: ErrorCode, statusCode: number | null): BatchResult {
  return Object.freeze({ id, completion: null, error, statusCode });
}

function failsPage(error: CamlockError, validator: BatchSchemaValidator | null): boolean {
  return (
    error.code === ErrorCode.VALIDATION_UNAVAILABLE ||
    (error.code === ErrorCode.TIMEOUT && validator?.budgetExhausted === true)
  );
}

async function batchResult(
  item: StrictJsonObject,
  id: string,
  validator: BatchSchemaValidator | null,
  signal: AbortSignalLike | undefined,
): Promise<BatchResult> {
  const response = member(item, 'response');
  const error = member(item, 'error');
  if (isPresent(response) === isPresent(error)) {
    return batchItemFailure(id, ErrorCode.INVALID_RESPONSE, null);
  }
  if (isPresent(error)) return batchItemFailure(id, batchItemError(error), null);
  const itemResponse = objectValue(response);
  const status = integerValue(member(itemResponse, 'status_code'));
  if (status === null || status < 100 || status > 599) {
    return batchItemFailure(id, ErrorCode.INVALID_RESPONSE, null);
  }
  const rawBody = member(itemResponse, 'body');
  if (status < 200 || status >= 300) {
    const code = providerError(status, member(objectValue(rawBody), 'error')).code;
    return batchItemFailure(id, code, status);
  }
  const body = objectValue(rawBody);
  if (body === null) return batchItemFailure(id, ErrorCode.INVALID_RESPONSE, status);
  const bodyError = member(body, 'error');
  if (isPresent(bodyError)) {
    return batchItemFailure(id, providerError(status, bodyError).code, status);
  }
  try {
    const { model, text } = completionFields(body, status);
    const parsed = validator === null ? null : await validator.validate(text, status, signal);
    const completion: Completion = Object.freeze({
      provider: Provider.OPENROUTER,
      model,
      text,
      parsed,
      usage: completionUsage(body),
    });
    return Object.freeze({ id, completion, error: null, statusCode: status });
  } catch (caught) {
    if (signal?.aborted === true) throw signal.reason;
    if (!(caught instanceof CamlockError) || failsPage(caught, validator)) throw caught;
    return batchItemFailure(id, caught.code, status);
  }
}

function loadSchema(): Promise<typeof import('./schema/index.js')> {
  return import('./schema/index.js');
}

export interface OpenRouterResult {
  readonly object: StrictJsonObject;
  readonly status: number;
}

export interface OpenRouterRequest {
  readonly apiKey: string | null;
  readonly method: HttpMethod;
  readonly path: string;
  readonly timeout: number;
  readonly signal?: AbortSignalLike | undefined;
  readonly payload?: StrictJsonObject | undefined;
  readonly query?: QueryItems | undefined;
  readonly floatMode?: FloatParseMode | undefined;
  readonly isEmbeddedError?: ((result: StrictJsonObject) => boolean) | undefined;
}

export interface OpenRouterCall {
  readonly apiKey: string;
  readonly model: string;
  readonly timeout: number;
  readonly privacy: Privacy;
  readonly signal?: AbortSignalLike | undefined;
}

export interface BatchItem {
  readonly id: string;
  readonly messages: readonly Message[];
  readonly reasoningEffort: ReasoningEffort | null;
  readonly maxTokens: number | null;
}

export interface BatchPage {
  readonly cursor: string | null;
  readonly limit: number | null;
}

export interface OpenRouterOptions {
  readonly fetch?: FetchLike | null | undefined;
  readonly limits?: ValidationLimits | undefined;
}

export class OpenRouter {
  readonly #fetch: FetchLike | null;
  readonly limits: ValidationLimits | undefined;

  constructor(options: OpenRouterOptions = {}) {
    this.#fetch = options.fetch ?? null;
    this.limits = options.limits;
  }

  async request(spec: OpenRouterRequest): Promise<OpenRouterResult> {
    const headers: Record<string, string> = {
      Accept: 'application/json',
      'Accept-Encoding': 'identity',
    };
    if (spec.apiKey !== null) headers['Authorization'] = `Bearer ${spec.apiKey}`;
    const url = requestURL(API_URL, spec.path, spec.query);
    let body: string | undefined;
    if (spec.payload !== undefined) {
      body = encodePayload(spec.payload);
      headers['Content-Type'] = 'application/json';
    }
    const response = await sendHttp({
      method: spec.method,
      url,
      headers,
      body,
      timeout: spec.timeout,
      signal: spec.signal,
      fetch: this.#fetch,
    });
    if (spec.signal?.aborted === true) throw spec.signal.reason;
    const { status } = response;
    const successful = status >= 200 && status < 300;
    const result =
      response.body === null ? null : readObject(response.body, spec.floatMode ?? 'finite');
    let details: Json = member(result, 'error');
    if (!isPresent(details)) details = undefined;
    if (
      details !== undefined &&
      successful &&
      result !== null &&
      spec.isEmbeddedError !== undefined &&
      !spec.isEmbeddedError(result)
    ) {
      details = undefined;
    }
    if (!successful || details !== undefined) {
      const retryAfter = successful ? null : parseRetryAfter(response.headers);
      throw failure(status, details, retryAfter, spec.apiKey);
    }
    if (result === null) {
      throw new CamlockError(response.failure ?? ErrorCode.INVALID_RESPONSE, {
        statusCode: status,
      });
    }
    return { object: result, status };
  }

  async #regularKeyData(
    apiKey: string,
    floatMode: FloatParseMode,
    signal: AbortSignalLike | undefined,
  ): Promise<StrictJsonObject> {
    const result = await this.request({
      apiKey,
      method: 'GET',
      path: 'v1/key',
      timeout: CONNECTION_TIMEOUT,
      floatMode,
      signal,
    });
    const data = objectValue(member(result.object, 'data'));
    const management = member(data, 'is_management_key');
    if (data !== null && management === true) {
      throw new CamlockError(ErrorCode.MANAGEMENT_KEY, { statusCode: result.status });
    }
    if (data !== null && management === false) return data;
    throw invalidResponse(result.status);
  }

  async verifyKey(apiKey: string, signal?: AbortSignalLike): Promise<void> {
    await this.#regularKeyData(apiKey, 'finite', signal);
  }

  async keyStatus(apiKey: string, signal?: AbortSignalLike): Promise<KeyStatus> {
    const data = await this.#regularKeyData(apiKey, 'overflowToInfinity', signal);
    const rawLimit = member(data, 'limit');
    const remaining = rawLimit === null ? null : finiteFloat(member(data, 'limit_remaining'));
    return Object.freeze({
      provider: Provider.OPENROUTER,
      limit: nonnegativeFloat(rawLimit),
      remaining: remaining === null ? null : Math.max(remaining, 0),
      limitReset: nonblankString(member(data, 'limit_reset')),
      usage: nonnegativeFloat(member(data, 'usage')),
      expiresAt: nonblankString(member(data, 'expires_at')),
    });
  }

  async modelInfo(
    model: string,
    timeout: number,
    privacy: Privacy,
    signal?: AbortSignalLike,
  ): Promise<ModelInfo> {
    if (model.split('/').some((segment) => segment === '' || segment === '.' || segment === '..')) {
      throw new CamlockError(ErrorCode.INVALID_TASK);
    }
    let result: OpenRouterResult;
    try {
      result = await this.request({
        apiKey: null,
        method: 'GET',
        path: `v1/model/${model}`,
        timeout,
        signal,
      });
    } catch (error) {
      if (signal?.aborted === true) throw signal.reason;
      if (error instanceof CamlockError && error.statusCode === 404) {
        throw new CamlockError(ErrorCode.INVALID_TASK, {
          statusCode: 404,
          retryAfter: error.retryAfter,
        });
      }
      throw error;
    }
    const data = objectValue(member(result.object, 'data'));
    const modelId = nonblankString(member(data, 'id'));
    if (data === null || modelId === null) throw invalidResponse(result.status);
    const zdr = await this.#zdrEndpoints(timeout, signal);
    return catalogEntry(data, modelId, endpointPaths(data) ?? [], model, zdr, privacy);
  }

  async listModels(
    kind: RequestKind,
    privacy: Privacy,
    timeout: number,
    signal?: AbortSignalLike,
  ): Promise<readonly ModelInfo[]> {
    if (privacy !== Privacy.STANDARD && privacy !== Privacy.ZDR) {
      throw new CamlockError(ErrorCode.INVALID_REQUEST);
    }
    if (!Object.hasOwn(KIND_ROUTES, kind)) throw new CamlockError(ErrorCode.INVALID_REQUEST);
    const route = KIND_ROUTES[kind];
    const result = await this.request({
      apiKey: null,
      method: 'GET',
      path: 'v1/models',
      timeout,
      query: [['output_modalities', route.modality]],
      signal,
    });
    const entries: { entry: StrictJsonObject; modelId: string; endpoints: string[] }[] = [];
    for (const item of dataList(result)) {
      const entry = objectValue(item);
      const modelId = nonblankString(member(entry, 'id'));
      const endpoints = entry === null ? null : endpointPaths(entry);
      if (entry === null || modelId === null || endpoints === null) continue;
      if (!endpoints.includes(`/api/${route.path}`)) continue;
      entries.push({ entry, modelId, endpoints });
    }
    const zdr = await this.#zdrEndpoints(timeout, signal);
    const models = entries
      .map(({ entry, modelId, endpoints }) =>
        catalogEntry(entry, modelId, endpoints, modelId, zdr, privacy),
      )
      .filter((info) => privacy !== Privacy.ZDR || info.zdrAvailable);
    return Object.freeze(models);
  }

  async #zdrEndpoints(
    timeout: number,
    signal: AbortSignalLike | undefined,
  ): Promise<ReadonlyMap<string, boolean>> {
    const result = await this.request({
      apiKey: null,
      method: 'GET',
      path: 'v1/endpoints/zdr',
      timeout,
      signal,
    });
    const structured = new Map<string, boolean>();
    for (const item of dataList(result)) {
      const entry = objectValue(item);
      const modelId = stringValue(member(entry, 'model_id'));
      if (entry === null || member(entry, 'safety_retention') !== false || modelId === null) {
        continue;
      }
      structured.set(
        modelId,
        (structured.get(modelId) ?? false) || supportsStructuredOutput(entry),
      );
    }
    return structured;
  }

  async complete(
    call: OpenRouterCall,
    messages: readonly Message[],
    schema: PreparedSchema | null,
    reasoningEffort: ReasoningEffort | null,
    maxTokens: number | null,
  ): Promise<Completion> {
    const payload = withRouting(
      completionBody(call.model, messages, schema, reasoningEffort, maxTokens),
      call.privacy,
      schema !== null,
    );
    const result = await this.request({
      apiKey: call.apiKey,
      method: 'POST',
      path: KIND_ROUTES[RequestKind.COMPLETION].path,
      timeout: call.timeout,
      payload,
      signal: call.signal,
    });
    const { model, text } = completionFields(result.object, result.status);
    let parsed: JSONObject | null = null;
    if (schema !== null) {
      const { validateStructuredOutput } = await loadSchema();
      parsed = validateStructuredOutput(text, schema, result.status, call.signal, this.limits);
    }
    return Object.freeze({
      provider: Provider.OPENROUTER,
      model,
      text,
      parsed,
      usage: completionUsage(result.object),
    });
  }

  async #decisionRequest(
    call: OpenRouterCall,
    state: string,
    questions: StrictJsonObject,
  ): Promise<OpenRouterResult> {
    const payload = withRouting(
      [
        ['model', call.model],
        ['state', state],
        ['questions', questions],
      ],
      call.privacy,
    );
    return this.request({
      apiKey: call.apiKey,
      method: 'POST',
      path: KIND_ROUTES[RequestKind.DECISION].path,
      timeout: call.timeout,
      payload,
      signal: call.signal,
    });
  }

  async decide(
    call: OpenRouterCall,
    state: string,
    questions: ReadonlyMap<string, string>,
  ): Promise<Decision> {
    const names = [...questions.keys()];
    const questionPayload = jsonObject(
      [...questions].map(
        ([name, instructions]) =>
          [
            name,
            jsonObject([
              ['type', 'noul'],
              ['instructions', instructions],
            ]),
          ] as const,
      ),
    );
    const result = await this.#decisionRequest(call, state, questionPayload);
    const model = responseModel(result.object, result.status);
    const answers = decisionAnswers(member(result.object, 'answers'), names, result.status);
    return Object.freeze({
      provider: Provider.OPENROUTER,
      model,
      answers,
      usage: usage(result.object, 'input_tokens', 'output_tokens'),
    });
  }

  async choose(
    call: OpenRouterCall,
    state: string,
    instructions: string,
    options: ReadonlyMap<string, string>,
  ): Promise<Choice> {
    const question = jsonObject([
      ['type', 'choice'],
      ['instructions', instructions],
      ['criteria', jsonObject(options)],
    ]);
    const result = await this.#decisionRequest(call, state, jsonObject([['choice', question]]));
    const model = responseModel(result.object, result.status);
    const { winner, probabilities } = choiceAnswer(
      member(result.object, 'answers'),
      [...options.keys()],
      result.status,
    );
    return Object.freeze({
      provider: Provider.OPENROUTER,
      model,
      winner,
      probabilities,
      usage: usage(result.object, 'input_tokens', 'output_tokens'),
    });
  }

  async embed(
    call: OpenRouterCall,
    texts: readonly string[],
    dimensions: number | null,
    inputType: string | null,
  ): Promise<Embeddings> {
    const entries: [string, StrictJsonValue][] = [
      ['model', call.model],
      ['input', [...texts]],
      ['encoding_format', 'base64'],
    ];
    if (dimensions !== null) entries.push(['dimensions', jsonInteger(dimensions)]);
    if (inputType !== null) entries.push(['input_type', inputType]);
    const result = await this.request({
      apiKey: call.apiKey,
      method: 'POST',
      path: KIND_ROUTES[RequestKind.EMBEDDING].path,
      timeout: call.timeout,
      payload: withRouting(entries, call.privacy),
      signal: call.signal,
    });
    const model = responseModel(result.object, result.status);
    const vectors = embeddingVectors(
      member(result.object, 'data'),
      texts.length,
      dimensions,
      result.status,
    );
    return Object.freeze({
      provider: Provider.OPENROUTER,
      model,
      vectors,
      dimensions: vectors[0]?.length ?? 0,
      usage: usage(result.object, 'prompt_tokens', null),
    });
  }

  async rerank(
    call: OpenRouterCall,
    query: string,
    documents: readonly string[],
    topN: number | null,
  ): Promise<Ranking> {
    const limit = topN === null ? documents.length : Math.min(topN, documents.length);
    const entries: [string, StrictJsonValue][] = [
      ['model', call.model],
      ['query', query],
      ['documents', [...documents]],
    ];
    if (topN !== null) entries.push(['top_n', jsonInteger(limit)]);
    const result = await this.request({
      apiKey: call.apiKey,
      method: 'POST',
      path: KIND_ROUTES[RequestKind.RERANK].path,
      timeout: call.timeout,
      payload: withRouting(entries, call.privacy),
      signal: call.signal,
    });
    const model = responseModel(result.object, result.status);
    const results = rankedDocuments(
      member(result.object, 'results'),
      documents.length,
      limit,
      result.status,
    );
    return Object.freeze({
      provider: Provider.OPENROUTER,
      model,
      results,
      usage: usage(result.object, 'total_tokens', null),
    });
  }

  async #batchRequest(spec: OpenRouterRequest, remap: Remap): Promise<OpenRouterResult> {
    try {
      return await this.request(spec);
    } catch (error) {
      if (spec.signal?.aborted === true) throw spec.signal.reason;
      if (!(error instanceof CamlockError)) throw error;
      const mapped = remap.get(error.statusCode ?? 0);
      if (mapped === undefined) throw error;
      throw new CamlockError(mapped, {
        statusCode: error.statusCode,
        retryAfter: error.retryAfter,
      });
    }
  }

  async submitBatch(
    call: OpenRouterCall,
    items: readonly BatchItem[],
    schema: PreparedSchema | null,
  ): Promise<BatchJob> {
    validateBatchPrivacy(call.privacy);
    const requests = items.map((item) =>
      jsonObject([
        ['custom_id', item.id],
        [
          'body',
          jsonObject(
            completionBody(call.model, item.messages, schema, item.reasoningEffort, item.maxTokens),
          ),
        ],
      ]),
    );
    const payload = jsonObject([
      ['endpoint', `/${KIND_ROUTES[RequestKind.COMPLETION].path}`],
      ['model', call.model],
      ['requests', requests],
    ]);
    const result = await this.#batchRequest(
      {
        apiKey: call.apiKey,
        method: 'POST',
        path: 'v1/batches',
        timeout: call.timeout,
        payload,
        isEmbeddedError: isNonBatchError,
        signal: call.signal,
      },
      SUBMIT_REMAP,
    );
    return batchJob(result.object, result.status);
  }

  async batchStatus(
    apiKey: string,
    batchId: string,
    timeout: number,
    signal?: AbortSignalLike,
  ): Promise<BatchJob> {
    const result = await this.#batchRequest(
      {
        apiKey,
        method: 'GET',
        path: `v1/batches/${batchId}`,
        timeout,
        isEmbeddedError: isNonBatchError,
        signal,
      },
      STATUS_REMAP,
    );
    return batchJob(result.object, result.status);
  }

  async cancelBatch(
    apiKey: string,
    batchId: string,
    timeout: number,
    signal?: AbortSignalLike,
  ): Promise<BatchJob> {
    const result = await this.#batchRequest(
      {
        apiKey,
        method: 'POST',
        path: `v1/batches/${batchId}/cancel`,
        timeout,
        isEmbeddedError: isNonBatchError,
        signal,
      },
      CANCEL_REMAP,
    );
    return batchJob(result.object, result.status);
  }

  async deleteBatch(
    apiKey: string,
    batchId: string,
    timeout: number,
    signal?: AbortSignalLike,
  ): Promise<void> {
    const result = await this.#batchRequest(
      { apiKey, method: 'DELETE', path: `v1/batches/${batchId}`, timeout, signal },
      DELETE_REMAP,
    );
    if (nonblankString(member(result.object, 'id')) === null) {
      throw invalidResponse(result.status);
    }
  }

  async batchResults(
    apiKey: string,
    batchId: string,
    schema: PreparedSchema | null,
    timeout: number,
    page: BatchPage,
    signal?: AbortSignalLike,
  ): Promise<BatchResultsPage> {
    const query: [string, string][] = [];
    if (page.cursor !== null) query.push(['cursor', page.cursor]);
    if (page.limit !== null) query.push(['limit', String(page.limit)]);
    const result = await this.#batchRequest(
      {
        apiKey,
        method: 'GET',
        path: `v1/batches/${batchId}/results`,
        timeout,
        query,
        signal,
      },
      RESULTS_REMAP,
    );
    const { status } = result;
    const envelope = resultsEnvelope(result.object, page.limit, status);
    let validator: BatchSchemaValidator | null = null;
    if (schema !== null) {
      const { BatchSchemaValidator: Validator } = await loadSchema();
      validator = new Validator(schema, timeout, this.limits);
    }
    const results: BatchResult[] = [];
    for (const [item, customId] of envelope.entries) {
      if (signal?.aborted === true) throw signal.reason;
      validator?.checkBudget(status);
      results.push(await batchResult(item, customId, validator, signal));
    }
    if (signal?.aborted === true) throw signal.reason;
    validator?.checkBudget(status);
    return Object.freeze({
      provider: Provider.OPENROUTER,
      batchId,
      results: Object.freeze(results),
      ...envelope.pagination,
    });
  }
}
