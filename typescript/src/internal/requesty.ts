import {
  Privacy,
  Provider,
  ReasoningEffort,
  RequestKind,
  type AbortSignalLike,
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
} from '../contracts.js';
import { CamlockError, ErrorCode } from '../errors.js';
import { ExactDecimal } from './decimal.js';
import type { StrictJsonObject, StrictJsonValue } from './json.js';
import {
  completionBody,
  completionResult,
  embeddingVectors,
  responseModel,
  usage,
} from './openai-compat.js';
import {
  arrayValue,
  CONNECTION_TIMEOUT,
  dataList,
  integerValue,
  jsonInteger,
  jsonObject,
  member,
  nonblankString,
  numberValue,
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

export const REQUESTY_API_URL = 'https://router.requesty.ai/v1';

const SUPPORTED_OPERATIONS: ReadonlySet<ProviderOperation> = /* @__PURE__ */ new Set([
  'verifyKey',
  'modelInfo',
  'listModels',
  'complete',
  'embed',
]);

const REQUESTY_STATUS_ERRORS: ReadonlyMap<number, ErrorCode> = /* @__PURE__ */ new Map([
  ...STATUS_ERRORS,
  [413, ErrorCode.INVALID_REQUEST],
]);

const API_KINDS: ReadonlyMap<string, RequestKind> = /* @__PURE__ */ new Map([
  ['chat', RequestKind.COMPLETION],
  ['embedding', RequestKind.EMBEDDING],
]);

export function providerError(
  status: number,
  _details: Json,
  retryAfter: number | null = null,
): CamlockError {
  const code = REQUESTY_STATUS_ERRORS.get(status) ?? ErrorCode.PROVIDER_ERROR;
  return new CamlockError(code, { statusCode: status, retryAfter });
}

function requestyPrice(value: Json): string | null {
  if (typeof value === 'string') return ExactDecimal.validatePriceString(value);
  const number = numberValue(value);
  return number === null ? null : ExactDecimal.validatePriceString(number.lexeme);
}

function isZeroThreshold(value: Json): boolean {
  const number = numberValue(value);
  return number !== null && number.isInteger && number.lexeme === '0';
}

function pricing(value: Json): ModelPricing {
  let tier: StrictJsonObject | null = null;
  const tiers = arrayValue(value);
  if (tiers !== null) {
    for (const item of tiers) {
      const candidate = objectValue(item);
      if (candidate !== null && isZeroThreshold(member(candidate, 'prompt_tokens_threshold'))) {
        tier = candidate;
        break;
      }
    }
  }
  return Object.freeze({
    prompt: requestyPrice(member(tier, 'input_price')),
    completion: requestyPrice(member(tier, 'output_price')),
    request: null,
    inputCacheRead: requestyPrice(member(tier, 'cached_price')),
    inputCacheWrite: requestyPrice(member(tier, 'caching_price')),
  });
}

function supportsStructuredOutput(entry: StrictJsonObject): boolean {
  return (
    member(entry, 'supports_structured_output') === true ||
    (arrayValue(member(entry, 'supported_parameters'))?.includes('structured_outputs') ?? false)
  );
}

function catalogEntry(entry: StrictJsonObject, modelId: string): ModelInfo {
  const contextWindow = integerValue(member(entry, 'context_window'));
  const modelApi = stringValue(member(entry, 'api'));
  const kind = modelApi === null ? undefined : API_KINDS.get(modelApi);
  return Object.freeze({
    provider: Provider.REQUESTY,
    model: modelId,
    name: nonblankString(member(entry, 'name')),
    contextLength: contextWindow !== null && contextWindow > 0 ? contextWindow : null,
    pricing: pricing(member(entry, 'pricing')),
    requestKinds: freezeSet(kind === undefined ? [] : [kind]),
    structuredOutput: supportsStructuredOutput(entry),
    zdrAvailable: false,
  });
}

function unsupported(): never {
  throw new CamlockError(ErrorCode.INVALID_REQUEST);
}

export interface RequestyOptions {
  readonly fetch?: FetchLike | null | undefined;
  readonly limits?: ValidationLimits | undefined;
}

export class Requesty implements ProviderAdapter {
  readonly supportedOperations = SUPPORTED_OPERATIONS;
  readonly #fetch: FetchLike | null;
  readonly #limits: ValidationLimits | undefined;

  constructor(options: RequestyOptions = {}) {
    this.#fetch = options.fetch ?? null;
    this.#limits = options.limits;
  }

  request(spec: ProviderRequest): Promise<ProviderResult> {
    return sendProviderRequest({
      baseUrl: REQUESTY_API_URL,
      fetch: this.#fetch,
      errorMapper: providerError,
      spec,
    });
  }

  async verifyKey(apiKey: string, signal?: AbortSignalLike): Promise<void> {
    let result: ProviderResult;
    try {
      result = await this.request({
        apiKey,
        method: 'GET',
        path: 'models',
        timeout: CONNECTION_TIMEOUT,
        signal,
      });
    } catch (error) {
      if (
        signal?.aborted !== true &&
        error instanceof CamlockError &&
        error.code === ErrorCode.FORBIDDEN
      ) {
        throw new CamlockError(ErrorCode.KEY_REJECTED, {
          statusCode: error.statusCode,
          retryAfter: error.retryAfter,
        });
      }
      throw error;
    }
    dataList(result);
  }

  async keyStatus(_apiKey: string, _signal?: AbortSignalLike): Promise<KeyStatus> {
    unsupported();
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
    if (call.privacy !== Privacy.STANDARD) throw new CamlockError(ErrorCode.INVALID_REQUEST);
    const entries = completionBody(call.model, messages, schema, null, maxTokens);
    if (reasoningEffort !== null) {
      entries.push([
        'reasoning_effort',
        reasoningEffort === ReasoningEffort.MINIMAL ? 'min' : reasoningEffort,
      ]);
    }
    const result = await this.request({
      apiKey: call.apiKey,
      method: 'POST',
      path: 'chat/completions',
      timeout: call.timeout,
      payload: jsonObject(entries),
      signal: call.signal,
    });
    return completionResult(
      Provider.REQUESTY,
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
    if (call.privacy !== Privacy.STANDARD) throw new CamlockError(ErrorCode.INVALID_REQUEST);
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
      provider: Provider.REQUESTY,
      model,
      vectors,
      dimensions: vectors[0]?.length ?? 0,
      usage: usage(result.object, 'prompt_tokens', null),
    });
  }

  async rerank(
    _call: ProviderCall,
    _query: string,
    _documents: readonly string[],
    _topN: number | null,
  ): Promise<Ranking> {
    unsupported();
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
