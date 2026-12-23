import {
  Privacy,
  Provider,
  RequestKind,
  type AbortSignalLike,
  type AccountCreditsStatus,
  type BatchJob,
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
import type { StrictJsonObject, StrictJsonValue } from './json.js';
import {
  completionBody,
  completionResult,
  embeddingVectors,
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
  jsonInteger,
  jsonObject,
  member,
  nonblankString,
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
import { freezeSet } from './readonly-set.js';
import type { PreparedSchema, ValidationLimits } from './schema/index.js';

export const VERCEL_API_URL = 'https://ai-gateway.vercel.sh/v1';

const SUPPORTED_OPERATIONS: ReadonlySet<ProviderOperation> = /* @__PURE__ */ new Set([
  'verifyKey',
  'keyStatus',
  'modelInfo',
  'listModels',
  'complete',
  'embed',
  'rerank',
]);

const VERCEL_STATUS_ERRORS: ReadonlyMap<number, ErrorCode> = /* @__PURE__ */ new Map([
  ...STATUS_ERRORS,
  [413, ErrorCode.INVALID_REQUEST],
]);

const TYPE_KINDS: ReadonlyMap<string, RequestKind> = /* @__PURE__ */ new Map([
  ['language', RequestKind.COMPLETION],
  ['embedding', RequestKind.EMBEDDING],
  ['reranking', RequestKind.RERANK],
]);

const CREDIT_DECIMAL = /^-?[0-9]+(?:\.[0-9]+)?(?:[eE][+-]?[0-9]+)?$/;

export function providerError(
  status: number,
  details: Json,
  retryAfter: number | null = null,
): CamlockError {
  let code = VERCEL_STATUS_ERRORS.get(status) ?? ErrorCode.PROVIDER_ERROR;
  const object = objectValue(details);
  if (object !== null) {
    if (status === 400 && member(object, 'type') === 'no_zdr_providers_available') {
      code = ErrorCode.PRIVACY_UNAVAILABLE;
    } else if (status >= 200 && status < 300) {
      const numericCode = integerValue(member(object, 'code'));
      if (numericCode !== null) code = VERCEL_STATUS_ERRORS.get(numericCode) ?? code;
    }
  }
  return new CamlockError(code, { statusCode: status, retryAfter });
}

function creditNumber(value: Json): number | null {
  let number: number | null;
  if (typeof value === 'string') {
    number = CREDIT_DECIMAL.test(value) ? Number(value) : null;
  } else {
    number = finiteFloat(value);
  }
  if (number === null || !Number.isFinite(number)) return null;
  return number === 0 ? 0 : number;
}

function pricing(value: Json): ModelPricing {
  const prices = objectValue(value);
  return Object.freeze({
    prompt: price(member(prices, 'input')),
    completion: price(member(prices, 'output')),
    request: null,
    inputCacheRead: price(member(prices, 'input_cache_read')),
    inputCacheWrite: price(member(prices, 'input_cache_write')),
  });
}

function supportsStructuredOutput(entry: StrictJsonObject): boolean {
  return (
    (arrayValue(member(entry, 'tags'))?.includes('structured-output') ?? false) ||
    (arrayValue(member(entry, 'supported_parameters'))?.includes('structured_outputs') ?? false)
  );
}

function catalogEntry(entry: StrictJsonObject, modelId: string): ModelInfo {
  const contextWindow = integerValue(member(entry, 'context_window'));
  const modelType = stringValue(member(entry, 'type'));
  const kind = modelType === null ? undefined : TYPE_KINDS.get(modelType);
  return Object.freeze({
    provider: Provider.VERCEL,
    model: modelId,
    name: nonblankString(member(entry, 'name')),
    contextLength: contextWindow !== null && contextWindow > 0 ? contextWindow : null,
    pricing: pricing(member(entry, 'pricing')),
    requestKinds: freezeSet(kind === undefined ? [] : [kind]),
    structuredOutput: supportsStructuredOutput(entry),
    zdrAvailable: false,
  });
}

function providerOptions(privacy: Privacy): StrictJsonObject | null {
  if (privacy === Privacy.NO_TRAINING) {
    return jsonObject([['gateway', jsonObject([['disallowPromptTraining', true]])]]);
  }
  if (privacy === Privacy.ZDR) {
    return jsonObject([['gateway', jsonObject([['zeroDataRetention', true]])]]);
  }
  return null;
}

function appendProviderOptions(entries: [string, StrictJsonValue][], privacy: Privacy): void {
  const options = providerOptions(privacy);
  if (options !== null) entries.push(['providerOptions', options]);
}

function unsupported(): never {
  throw new CamlockError(ErrorCode.INVALID_REQUEST);
}

export interface VercelOptions {
  readonly fetch?: FetchLike | null | undefined;
  readonly limits?: ValidationLimits | undefined;
}

export class Vercel implements ProviderAdapter {
  readonly supportedOperations = SUPPORTED_OPERATIONS;
  readonly #fetch: FetchLike | null;
  readonly #limits: ValidationLimits | undefined;

  constructor(options: VercelOptions = {}) {
    this.#fetch = options.fetch ?? null;
    this.#limits = options.limits;
  }

  request(spec: ProviderRequest): Promise<ProviderResult> {
    return sendProviderRequest({
      baseUrl: VERCEL_API_URL,
      fetch: this.#fetch,
      errorMapper: providerError,
      spec,
    });
  }

  async #creditsStatus(
    apiKey: string,
    signal: AbortSignalLike | undefined,
  ): Promise<AccountCreditsStatus> {
    const result = await this.request({
      apiKey,
      method: 'GET',
      path: 'credits',
      timeout: CONNECTION_TIMEOUT,
      floatMode: 'overflowToInfinity',
      signal,
    });
    const rawBalance = creditNumber(member(result.object, 'balance'));
    const rawUsed = creditNumber(member(result.object, 'total_used'));
    const balance = rawBalance === null ? null : Math.max(rawBalance, 0);
    const totalUsed = rawUsed !== null && rawUsed >= 0 ? rawUsed : null;
    if (balance === null && totalUsed === null) throw invalidResponse(result.status);
    return Object.freeze({
      kind: 'account_credits',
      provider: Provider.VERCEL,
      balance,
      totalUsed,
    });
  }

  async verifyKey(apiKey: string, signal?: AbortSignalLike): Promise<void> {
    await this.#creditsStatus(apiKey, signal);
  }

  async keyStatus(apiKey: string, signal?: AbortSignalLike): Promise<KeyStatus> {
    return this.#creditsStatus(apiKey, signal);
  }

  async modelInfo(
    model: string,
    timeout: number,
    _privacy: Privacy,
    signal?: AbortSignalLike,
  ): Promise<ModelInfo> {
    const result = await this.request({
      apiKey: null,
      method: 'GET',
      path: 'models',
      timeout,
      signal,
    });
    for (const item of dataList(result)) {
      const entry = objectValue(item);
      if (entry !== null && member(entry, 'id') === model) {
        return catalogEntry(entry, model);
      }
    }
    throw new CamlockError(ErrorCode.INVALID_TASK);
  }

  async listModels(
    kind: RequestKind,
    privacy: Privacy,
    timeout: number,
    signal?: AbortSignalLike,
  ): Promise<readonly ModelInfo[]> {
    if (privacy === Privacy.ZDR) return Object.freeze([]);
    if (privacy !== Privacy.STANDARD) throw new CamlockError(ErrorCode.INVALID_REQUEST);
    const result = await this.request({
      apiKey: null,
      method: 'GET',
      path: 'models',
      timeout,
      signal,
    });
    const models: ModelInfo[] = [];
    for (const item of dataList(result)) {
      const entry = objectValue(item);
      const modelId = nonblankString(member(entry, 'id'));
      if (entry === null || modelId === null) continue;
      const info = catalogEntry(entry, modelId);
      if (info.requestKinds.has(kind)) models.push(info);
    }
    return Object.freeze(models);
  }

  async complete(
    call: ProviderCall,
    messages: readonly Message[],
    schema: PreparedSchema | null,
    reasoningEffort: ReasoningEffort | null,
    maxTokens: number | null,
  ): Promise<Completion> {
    const entries = completionBody(call.model, messages, schema, reasoningEffort, maxTokens);
    appendProviderOptions(entries, call.privacy);
    const result = await this.request({
      apiKey: call.apiKey,
      method: 'POST',
      path: 'chat/completions',
      timeout: call.timeout,
      payload: jsonObject(entries),
      signal: call.signal,
    });
    return completionResult(
      Provider.VERCEL,
      result.object,
      schema,
      result.status,
      providerError,
      call.signal,
      this.#limits,
    );
  }

  async embed(
    call: ProviderCall,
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
    appendProviderOptions(entries, call.privacy);
    const result = await this.request({
      apiKey: call.apiKey,
      method: 'POST',
      path: 'embeddings',
      timeout: call.timeout,
      payload: jsonObject(entries),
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
      provider: Provider.VERCEL,
      model,
      vectors,
      dimensions: vectors[0]?.length ?? 0,
      usage: usage(result.object, 'prompt_tokens', null),
    });
  }

  async rerank(
    call: ProviderCall,
    query: string,
    documents: readonly string[],
    topN: number | null,
  ): Promise<Ranking> {
    const limit = topN === null ? documents.length : Math.min(topN, documents.length);
    const entries: [string, StrictJsonValue][] = [
      ['model', call.model],
      ['query', query],
      ['documents', [...documents]],
      ['return_documents', false],
    ];
    if (topN !== null) entries.push(['top_n', jsonInteger(limit)]);
    appendProviderOptions(entries, call.privacy);
    const result = await this.request({
      apiKey: call.apiKey,
      method: 'POST',
      path: 'rerank',
      timeout: call.timeout,
      payload: jsonObject(entries),
      signal: call.signal,
    });
    const rawModel = member(result.object, 'model');
    const model =
      rawModel === undefined || rawModel === null
        ? call.model
        : responseModel(result.object, result.status);
    const results = rankedDocuments(
      member(result.object, 'results'),
      documents.length,
      limit,
      result.status,
    );
    return Object.freeze({
      provider: Provider.VERCEL,
      model,
      results,
      usage: usage(result.object, 'total_tokens', null),
    });
  }

  async decide(
    _call: ProviderCall,
    _state: string,
    _questions: ReadonlyMap<string, string>,
  ): Promise<Decision> {
    unsupported();
  }

  async choose(
    _call: ProviderCall,
    _state: string,
    _instructions: string,
    _options: ReadonlyMap<string, string>,
  ): Promise<Choice> {
    unsupported();
  }

  validateBatchPrivacy(_privacy: Privacy): void {
    unsupported();
  }

  async submitBatch(
    _call: ProviderCall,
    _items: readonly BatchItem[],
    _schema: PreparedSchema | null,
  ): Promise<BatchJob> {
    unsupported();
  }

  async batchStatus(
    _apiKey: string,
    _batchId: string,
    _timeout: number,
    _signal?: AbortSignalLike,
  ): Promise<BatchJob> {
    unsupported();
  }

  async batchResults(
    _apiKey: string,
    _batchId: string,
    _schema: PreparedSchema | null,
    _timeout: number,
    _page: BatchPage,
    _signal?: AbortSignalLike,
  ): Promise<BatchResultsPage> {
    unsupported();
  }

  async cancelBatch(
    _apiKey: string,
    _batchId: string,
    _timeout: number,
    _signal?: AbortSignalLike,
  ): Promise<BatchJob> {
    unsupported();
  }

  async deleteBatch(
    _apiKey: string,
    _batchId: string,
    _timeout: number,
    _signal?: AbortSignalLike,
  ): Promise<void> {
    unsupported();
  }
}
