import type {
  AbortSignalLike,
  BatchJob,
  BatchResultsPage,
  Choice,
  Completion,
  Decision,
  Embeddings,
  FetchLike,
  KeyStatus,
  Message,
  ModelInfo,
  Privacy,
  Ranking,
  ReasoningEffort,
  RequestKind,
} from '../contracts.js';
import { CamlockError, ErrorCode } from '../errors.js';
import { parseRetryAfter, requestURL, sendHttp, type HttpMethod, type QueryItems } from './http.js';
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
import type { PreparedSchema } from './schema/index.js';
import { copyString, isBlank } from './text.js';

export const CONNECTION_TIMEOUT = 10;

export type Json = StrictJsonValue | undefined;

export const STATUS_ERRORS: ReadonlyMap<number, ErrorCode> = /* @__PURE__ */ new Map<
  number,
  ErrorCode
>([
  [400, ErrorCode.INVALID_REQUEST],
  [401, ErrorCode.KEY_REJECTED],
  [402, ErrorCode.CREDITS_REQUIRED],
  [403, ErrorCode.FORBIDDEN],
  [408, ErrorCode.TIMEOUT],
  [422, ErrorCode.INVALID_REQUEST],
  [429, ErrorCode.RATE_LIMITED],
  [504, ErrorCode.TIMEOUT],
]);

export const KEY_ERRORS: ReadonlySet<ErrorCode> = /* @__PURE__ */ new Set<ErrorCode>([
  ErrorCode.KEY_REJECTED,
  ErrorCode.FORBIDDEN,
  ErrorCode.CREDITS_REQUIRED,
]);

export type ProviderErrorMapper = (
  status: number,
  details: Json,
  retryAfter?: number | null,
) => CamlockError;

export interface ProviderResult {
  readonly object: StrictJsonObject;
  readonly status: number;
}

export interface ProviderRequest {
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

export interface ProviderCall {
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

export type ProviderOperation =
  | 'verifyKey'
  | 'keyStatus'
  | 'modelInfo'
  | 'listModels'
  | 'complete'
  | 'decide'
  | 'choose'
  | 'embed'
  | 'rerank'
  | 'submitBatch'
  | 'batchStatus'
  | 'batchResults'
  | 'cancelBatch'
  | 'deleteBatch';

export interface ProviderAdapter {
  readonly supportedOperations: ReadonlySet<ProviderOperation>;
  verifyKey(apiKey: string, signal?: AbortSignalLike): Promise<void>;
  keyStatus(apiKey: string, signal?: AbortSignalLike): Promise<KeyStatus>;
  modelInfo(
    model: string,
    timeout: number,
    privacy: Privacy,
    signal?: AbortSignalLike,
  ): Promise<ModelInfo>;
  listModels(
    kind: RequestKind,
    privacy: Privacy,
    timeout: number,
    signal?: AbortSignalLike,
  ): Promise<readonly ModelInfo[]>;
  complete(
    call: ProviderCall,
    messages: readonly Message[],
    schema: PreparedSchema | null,
    reasoningEffort: ReasoningEffort | null,
    maxTokens: number | null,
  ): Promise<Completion>;
  decide(
    call: ProviderCall,
    state: string,
    questions: ReadonlyMap<string, string>,
  ): Promise<Decision>;
  choose(
    call: ProviderCall,
    state: string,
    instructions: string,
    options: ReadonlyMap<string, string>,
  ): Promise<Choice>;
  embed(
    call: ProviderCall,
    texts: readonly string[],
    dimensions: number | null,
    inputType: string | null,
  ): Promise<Embeddings>;
  rerank(
    call: ProviderCall,
    query: string,
    documents: readonly string[],
    topN: number | null,
  ): Promise<Ranking>;
  validateBatchPrivacy(privacy: Privacy): void;
  submitBatch(
    call: ProviderCall,
    items: readonly BatchItem[],
    schema: PreparedSchema | null,
  ): Promise<BatchJob>;
  batchStatus(
    apiKey: string,
    batchId: string,
    timeout: number,
    signal?: AbortSignalLike,
  ): Promise<BatchJob>;
  batchResults(
    apiKey: string,
    batchId: string,
    schema: PreparedSchema | null,
    timeout: number,
    page: BatchPage,
    signal?: AbortSignalLike,
  ): Promise<BatchResultsPage>;
  cancelBatch(
    apiKey: string,
    batchId: string,
    timeout: number,
    signal?: AbortSignalLike,
  ): Promise<BatchJob>;
  deleteBatch(
    apiKey: string,
    batchId: string,
    timeout: number,
    signal?: AbortSignalLike,
  ): Promise<void>;
}

export function objectValue(value: Json): StrictJsonObject | null {
  return value !== undefined && isStrictJsonObject(value) ? value : null;
}

export function arrayValue(value: Json): readonly StrictJsonValue[] | null {
  return value !== undefined && isStrictJsonArray(value) ? value : null;
}

export function numberValue(value: Json): StrictJsonNumber | null {
  return value !== undefined && isStrictJsonNumber(value) ? value : null;
}

export function stringValue(value: Json): string | null {
  return typeof value === 'string' ? value : null;
}

export function member(object: StrictJsonObject | null, key: string): Json {
  return object?.entries.get(key);
}

export function isPresent(value: Json): value is StrictJsonValue {
  return value !== undefined && value !== null;
}

export function isTruthy(value: Json): boolean {
  if (value === undefined || value === null) return false;
  if (typeof value === 'boolean') return value;
  if (typeof value === 'string') return value.length > 0;
  if (isStrictJsonArray(value)) return value.length > 0;
  if (isStrictJsonNumber(value)) return value.value !== 0;
  return value.entries.size > 0;
}

export function integerValue(value: Json): number | null {
  const number = numberValue(value);
  return number !== null && number.isInteger && Number.isSafeInteger(number.value)
    ? number.value
    : null;
}

export function nonnegativeInt(value: Json): number | null {
  const number = integerValue(value);
  return number !== null && number >= 0 ? number : null;
}

export function finiteFloat(value: Json): number | null {
  const number = numberValue(value);
  return number !== null && Number.isFinite(number.value) ? number.value : null;
}

export function nonnegativeFloat(value: Json): number | null {
  const number = finiteFloat(value);
  return number !== null && number >= 0 ? number : null;
}

export function nonblankString(value: Json): string | null {
  const text = stringValue(value);
  return text !== null && !isBlank(text) ? copyString(text) : null;
}

export function jsonObject(
  entries: Iterable<readonly [string, StrictJsonValue]>,
): StrictJsonObject {
  return { kind: 'object', entries: new Map(entries) };
}

export function jsonInteger(value: number): StrictJsonNumber {
  return { kind: 'number', lexeme: String(value), isInteger: true, value };
}

export function invalidResponse(status: number): CamlockError {
  return new CamlockError(ErrorCode.INVALID_RESPONSE, { statusCode: status });
}

export function dataList(result: ProviderResult): readonly StrictJsonValue[] {
  const data = arrayValue(member(result.object, 'data'));
  if (data === null) throw invalidResponse(result.status);
  return data;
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

function mapFailure(
  errorMapper: ProviderErrorMapper,
  status: number,
  details: Json,
  retryAfter: number | null,
  apiKey: string | null,
): CamlockError {
  const error = errorMapper(status, details, retryAfter);
  if (apiKey === null && KEY_ERRORS.has(error.code)) {
    return new CamlockError(ErrorCode.PROVIDER_ERROR, { statusCode: status, retryAfter });
  }
  return error;
}

export interface SendProviderRequestOptions {
  readonly baseUrl: string;
  readonly fetch: FetchLike | null;
  readonly errorMapper: ProviderErrorMapper;
  readonly spec: ProviderRequest;
}

export async function sendProviderRequest({
  baseUrl,
  fetch,
  errorMapper,
  spec,
}: SendProviderRequestOptions): Promise<ProviderResult> {
  const headers: Record<string, string> = {
    Accept: 'application/json',
    'Accept-Encoding': 'identity',
  };
  if (spec.apiKey !== null) headers['Authorization'] = `Bearer ${spec.apiKey}`;
  const url = requestURL(baseUrl, spec.path, spec.query);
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
    fetch,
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
    throw mapFailure(errorMapper, status, details, retryAfter, spec.apiKey);
  }
  if (result === null) {
    throw new CamlockError(response.failure ?? ErrorCode.INVALID_RESPONSE, {
      statusCode: status,
    });
  }
  return { object: result, status };
}
