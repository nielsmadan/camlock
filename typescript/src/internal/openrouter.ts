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
  type KeyStatus,
  type Message,
  type ModelInfo,
  type ModelPricing,
  type Ranking,
  type ReasoningEffort,
} from '../contracts.js';
import { CamlockError, ErrorCode } from '../errors.js';
import type { FloatParseMode, StrictJsonObject, StrictJsonValue } from './json.js';
import {
  completionBody,
  completionFields,
  completionResult,
  completionUsage,
  embeddingVectors,
  loadSchema,
  price,
  rankedDocuments,
  responseModel,
  usage,
} from './openai-compat.js';
import {
  arrayValue,
  CONNECTION_TIMEOUT,
  dataList,
  finiteFloat,
  integerValue,
  invalidResponse,
  isPresent,
  jsonInteger,
  jsonObject,
  member,
  nonblankString,
  nonnegativeFloat,
  nonnegativeInt,
  objectValue,
  sendProviderRequest,
  STATUS_ERRORS,
  stringValue,
  type BatchItem,
  type BatchPage,
  type Json,
  type ProviderAdapter,
  type ProviderCall,
  type ProviderOperation,
  type ProviderRequest,
  type ProviderResult,
} from './provider-http.js';
import { freezeMap } from './readonly-map.js';
import { freezeSet } from './readonly-set.js';
import type { BatchSchemaValidator, PreparedSchema, ValidationLimits } from './schema/index.js';
import { copyString } from './text.js';

export const API_URL = 'https://openrouter.ai/api';
export { CONNECTION_TIMEOUT };
export type { BatchItem, BatchPage };
export type OpenRouterResult = ProviderResult;
export type OpenRouterRequest = ProviderRequest;
export type OpenRouterCall = ProviderCall;

const SUPPORTED_OPERATIONS: ReadonlySet<ProviderOperation> = /* @__PURE__ */ new Set([
  'verifyKey',
  'keyStatus',
  'modelInfo',
  'listModels',
  'complete',
  'decide',
  'choose',
  'embed',
  'rerank',
  'submitBatch',
  'batchStatus',
  'batchResults',
  'cancelBatch',
  'deleteBatch',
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

function supportsStructuredOutput(entry: StrictJsonObject): boolean {
  return arrayValue(member(entry, 'supported_parameters'))?.includes('structured_outputs') ?? false;
}

function endpointPaths(entry: StrictJsonObject): string[] | null {
  const endpoints = arrayValue(member(entry, 'endpoints'));
  return endpoints === null
    ? null
    : endpoints.filter((path): path is string => typeof path === 'string');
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
    const { model, text } = completionFields(body, status, providerError);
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

export interface OpenRouterOptions {
  readonly fetch?: FetchLike | null | undefined;
  readonly limits?: ValidationLimits | undefined;
}

export class OpenRouter implements ProviderAdapter {
  readonly supportedOperations = SUPPORTED_OPERATIONS;
  readonly #fetch: FetchLike | null;
  readonly limits: ValidationLimits | undefined;

  constructor(options: OpenRouterOptions = {}) {
    this.#fetch = options.fetch ?? null;
    this.limits = options.limits;
  }

  request(spec: OpenRouterRequest): Promise<OpenRouterResult> {
    return sendProviderRequest({
      baseUrl: API_URL,
      fetch: this.#fetch,
      errorMapper: providerError,
      spec,
    });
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
      kind: 'key_limit',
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
    return completionResult(
      Provider.OPENROUTER,
      result.object,
      schema,
      result.status,
      providerError,
      call.signal,
      this.limits,
    );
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

  validateBatchPrivacy(privacy: Privacy): void {
    validateBatchPrivacy(privacy);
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
