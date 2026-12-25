import { CamlockError, ErrorCode } from './errors.js';
import { isPlainRecord } from './internal/record.js';
import { isBlank } from './internal/text.js';

export const REJECTS_DUPLICATE_JSON_KEYS = true as const;

export const Provider = /* @__PURE__ */ Object.freeze({
  OPENROUTER: 'openrouter',
  VERCEL: 'vercel',
  REQUESTY: 'requesty',
} as const);
export type Provider = (typeof Provider)[keyof typeof Provider];

export const CredentialSource = /* @__PURE__ */ Object.freeze({
  APP_KEY: 'app_key',
  ENVIRONMENT: 'environment',
} as const);
export type CredentialSource = (typeof CredentialSource)[keyof typeof CredentialSource];

export const ModelLevel = /* @__PURE__ */ Object.freeze({
  SMALL: 'small',
  STANDARD: 'standard',
  LARGE: 'large',
} as const);
export type ModelLevel = (typeof ModelLevel)[keyof typeof ModelLevel];

export const Privacy = /* @__PURE__ */ Object.freeze({
  STANDARD: 'standard',
  NO_TRAINING: 'no_training',
  ZDR: 'zdr',
} as const);
export type Privacy = (typeof Privacy)[keyof typeof Privacy];

export const ReasoningEffort = /* @__PURE__ */ Object.freeze({
  NONE: 'none',
  MINIMAL: 'minimal',
  LOW: 'low',
  MEDIUM: 'medium',
  HIGH: 'high',
  XHIGH: 'xhigh',
  MAX: 'max',
} as const);
export type ReasoningEffort = (typeof ReasoningEffort)[keyof typeof ReasoningEffort];

export const RequestKind = /* @__PURE__ */ Object.freeze({
  COMPLETION: 'completion',
  DECISION: 'decision',
  EMBEDDING: 'embedding',
  RERANK: 'rerank',
} as const);
export type RequestKind = (typeof RequestKind)[keyof typeof RequestKind];

export const BatchStatus = /* @__PURE__ */ Object.freeze({
  PENDING: 'pending',
  IN_PROGRESS: 'in_progress',
  CANCELLING: 'cancelling',
  COMPLETED: 'completed',
  FAILED: 'failed',
  EXPIRED: 'expired',
  CANCELLED: 'cancelled',
} as const);
export type BatchStatus = (typeof BatchStatus)[keyof typeof BatchStatus];

export function isTerminalBatchStatus(status: BatchStatus): boolean {
  return (
    status === BatchStatus.COMPLETED ||
    status === BatchStatus.FAILED ||
    status === BatchStatus.EXPIRED ||
    status === BatchStatus.CANCELLED
  );
}

export type JSONPrimitive = string | number | boolean | null;
export type JSONValue = JSONPrimitive | JSONArray | JSONObject;
export type JSONArray = readonly JSONValue[];
export type JSONObject = { readonly [key: string]: JSONValue };

function enumValue<T extends string>(table: Readonly<Record<string, T>>, value: unknown): T | null {
  if (typeof value !== 'string') return null;
  for (const member of Object.values(table)) {
    if (member === value) return member;
  }
  return null;
}

function isPlainObject(value: unknown): value is Readonly<Record<string, unknown>> {
  return isPlainRecord(value) && Object.getOwnPropertySymbols(value).length === 0;
}

export class Settings {
  declare private readonly settingsBrand: unknown;
  readonly provider: Provider;
  readonly credentialSource: CredentialSource;

  constructor(provider: Provider, credentialSource: CredentialSource) {
    const selectedProvider = enumValue(Provider, provider);
    const selectedSource = enumValue(CredentialSource, credentialSource);
    if (selectedProvider === null || selectedSource === null) {
      throw new CamlockError(ErrorCode.INVALID_SETTINGS);
    }
    this.provider = selectedProvider;
    this.credentialSource = selectedSource;
    Object.freeze(this);
  }

  static fromMapping(values: unknown): Settings {
    if (!isPlainObject(values)) throw new CamlockError(ErrorCode.INVALID_SETTINGS);
    const keys = Object.keys(values);
    if (
      keys.length !== 2 ||
      !Object.hasOwn(values, 'provider') ||
      !Object.hasOwn(values, 'credential_source')
    ) {
      throw new CamlockError(ErrorCode.INVALID_SETTINGS);
    }
    const provider = enumValue(Provider, values['provider']);
    const source = enumValue(CredentialSource, values['credential_source']);
    if (provider === null || source === null) throw new CamlockError(ErrorCode.INVALID_SETTINGS);
    return new Settings(provider, source);
  }

  toMapping(): { provider: Provider; credential_source: CredentialSource } {
    return { provider: this.provider, credential_source: this.credentialSource };
  }
}

export interface ProviderInfo {
  readonly provider: Provider;
  readonly label: string;
  readonly apiKeyUrl: string;
  readonly envVar: string;
  readonly instructions: string;
}

const PROVIDERS: readonly ProviderInfo[] = Object.freeze([
  Object.freeze({
    provider: Provider.OPENROUTER,
    label: 'OpenRouter',
    apiKeyUrl: 'https://openrouter.ai/settings/keys',
    envVar: 'OPENROUTER_API_KEY',
    instructions: 'Create a regular API key on your OpenRouter API Keys page.',
  }),
  Object.freeze({
    provider: Provider.VERCEL,
    label: 'Vercel AI Gateway',
    apiKeyUrl: 'https://vercel.com/d?to=%2F%5Bteam%5D%2F%7E%2Fai%2Fapi-keys',
    envVar: 'AI_GATEWAY_API_KEY',
    instructions: 'Create an API key on your Vercel AI Gateway API Keys page.',
  }),
  Object.freeze({
    provider: Provider.REQUESTY,
    label: 'Requesty',
    apiKeyUrl: 'https://app.requesty.ai/api-keys',
    envVar: 'REQUESTY_API_KEY',
    instructions: 'Create an inference API key on your Requesty API Keys page.',
  }),
]);

export function providers(): readonly ProviderInfo[] {
  return PROVIDERS;
}

export type ModelPolicy = ModelLevel | Readonly<Partial<Record<Provider, string>>>;

const DEFAULT_MODELS: ReadonlyMap<string, string> = new Map([
  [`${Provider.OPENROUTER}:${ModelLevel.SMALL}`, 'openai/gpt-5.6-luna'],
  [`${Provider.OPENROUTER}:${ModelLevel.STANDARD}`, 'openai/gpt-5.6-terra'],
  [`${Provider.OPENROUTER}:${ModelLevel.LARGE}`, 'openai/gpt-5.6-sol'],
  [`${Provider.VERCEL}:${ModelLevel.SMALL}`, 'openai/gpt-5.6-luna'],
  [`${Provider.VERCEL}:${ModelLevel.STANDARD}`, 'openai/gpt-5.6-terra'],
  [`${Provider.VERCEL}:${ModelLevel.LARGE}`, 'openai/gpt-5.6-sol'],
  [`${Provider.REQUESTY}:${ModelLevel.SMALL}`, 'openai/gpt-5.6-luna'],
  [`${Provider.REQUESTY}:${ModelLevel.STANDARD}`, 'openai/gpt-5.6-terra'],
  [`${Provider.REQUESTY}:${ModelLevel.LARGE}`, 'openai/gpt-5.6-sol'],
]);

function validateModelPolicy(model: unknown): ModelPolicy {
  const level = enumValue(ModelLevel, model);
  if (level !== null) return level;
  if (!isPlainObject(model)) throw new CamlockError(ErrorCode.INVALID_TASK);
  const entries: [Provider, string][] = [];
  for (const key of Object.keys(model)) {
    const provider = enumValue(Provider, key);
    const id = model[key];
    if (
      provider === null ||
      typeof id !== 'string' ||
      enumValue(ModelLevel, id) !== null ||
      isBlank(id)
    ) {
      throw new CamlockError(ErrorCode.INVALID_TASK);
    }
    entries.push([provider, id]);
  }
  if (entries.length === 0) throw new CamlockError(ErrorCode.INVALID_TASK);
  return Object.freeze(Object.fromEntries(entries) as Partial<Record<Provider, string>>);
}

export class Task {
  declare private readonly taskBrand: unknown;
  readonly name: string;
  readonly model: ModelPolicy;
  readonly privacy: Privacy;

  constructor(name: string, model: ModelPolicy, privacy?: Privacy) {
    if (typeof name !== 'string' || isBlank(name)) throw new CamlockError(ErrorCode.INVALID_TASK);
    const selectedPrivacy = privacy === undefined ? Privacy.STANDARD : enumValue(Privacy, privacy);
    if (selectedPrivacy === null) throw new CamlockError(ErrorCode.INVALID_TASK);
    this.name = name;
    this.model = validateModelPolicy(model);
    this.privacy = selectedPrivacy;
    Object.freeze(this);
  }

  resolveModel(provider: Provider): string {
    const selected = enumValue(Provider, provider);
    if (selected === null) throw new CamlockError(ErrorCode.INVALID_TASK);
    const modelId =
      typeof this.model === 'string'
        ? DEFAULT_MODELS.get(`${selected}:${this.model}`)
        : Object.hasOwn(this.model, selected)
          ? this.model[selected]
          : undefined;
    if (modelId === undefined) throw new CamlockError(ErrorCode.INVALID_TASK);
    return modelId;
  }
}

export type MessageRole = 'system' | 'user' | 'assistant';
export interface Message {
  readonly role: MessageRole;
  readonly content: string;
}
export interface Usage {
  readonly promptTokens: number | null;
  readonly completionTokens: number | null;
  readonly reasoningTokens: number | null;
  readonly cost: number | null;
}
export interface Completion {
  readonly provider: Provider;
  readonly model: string;
  readonly text: string;
  readonly parsed: JSONObject | null;
  readonly usage: Usage | null;
}
export interface Decision {
  readonly provider: Provider;
  readonly model: string;
  readonly answers: ReadonlyMap<string, number>;
  readonly usage: Usage | null;
}
export interface Choice {
  readonly provider: Provider;
  readonly model: string;
  readonly winner: string;
  readonly probabilities: ReadonlyMap<string, number>;
  readonly usage: Usage | null;
}
export interface Embeddings {
  readonly provider: Provider;
  readonly model: string;
  readonly vectors: readonly (readonly number[])[];
  readonly dimensions: number;
  readonly usage: Usage | null;
}
export interface RankedDocument {
  readonly index: number;
  readonly relevanceScore: number;
}
export interface Ranking {
  readonly provider: Provider;
  readonly model: string;
  readonly results: readonly RankedDocument[];
  readonly usage: Usage | null;
}
export interface BatchRequest {
  readonly id: string;
  readonly messages: readonly Message[];
  readonly reasoningEffort?: ReasoningEffort | null | undefined;
  readonly maxOutputTokens?: number | null | undefined;
}
export interface BatchCounts {
  readonly total: number;
  readonly completed: number;
  readonly failed: number;
}
export interface BatchJob {
  readonly provider: Provider;
  readonly id: string;
  readonly status: BatchStatus;
  readonly model: string | null;
  readonly counts: BatchCounts | null;
  readonly createdAt: number | null;
  readonly expiresAt: number | null;
  readonly finalizedAt: number | null;
  readonly usage: Usage | null;
}
export type BatchResult = {
  readonly id: string;
} & (
  | { readonly completion: Completion; readonly error: null; readonly statusCode: number }
  | { readonly completion: null; readonly error: ErrorCode; readonly statusCode: number | null }
);
export type BatchResultsPage = {
  readonly provider: Provider;
  readonly batchId: string;
  readonly results: readonly BatchResult[];
} & (
  | { readonly hasMore: true; readonly nextCursor: string }
  | { readonly hasMore: false; readonly nextCursor: string | null }
);
export interface ConnectionStatus {
  readonly settings: Settings | null;
  readonly keyAvailable: boolean;
}
export interface KeyLimitStatus {
  readonly kind: 'key_limit';
  readonly provider: Provider;
  readonly limit: number | null;
  readonly remaining: number | null;
  readonly limitReset: string | null;
  readonly usage: number | null;
  readonly expiresAt: string | null;
}
export interface AccountCreditsStatus {
  readonly kind: 'account_credits';
  readonly provider: Provider;
  readonly balance: number | null;
  readonly totalUsed: number | null;
}
export type KeyStatus = KeyLimitStatus | AccountCreditsStatus;
export interface ModelPricing {
  readonly prompt: string | null;
  readonly completion: string | null;
  readonly request: string | null;
  readonly inputCacheRead: string | null;
  readonly inputCacheWrite: string | null;
}
export interface ModelInfo {
  readonly provider: Provider;
  readonly model: string;
  readonly name: string | null;
  readonly contextLength: number | null;
  readonly pricing: ModelPricing;
  readonly requestKinds: ReadonlySet<RequestKind>;
  readonly structuredOutput: boolean;
  readonly zdrAvailable: boolean;
}
export interface KeyStore {
  getKey(provider: Provider): string | null | undefined | Promise<string | null | undefined>;
  setKey(provider: Provider, key: string): void | Promise<void>;
}

export interface AbortSignalLike {
  readonly aborted: boolean;
  readonly reason?: unknown;
  addEventListener(
    type: 'abort',
    listener: () => void,
    options?: { readonly once?: boolean },
  ): void;
  removeEventListener(type: 'abort', listener: () => void): void;
}
export interface HeadersLike {
  get(name: string): string | null;
  forEach?(callback: (value: string, key: string) => void): void;
}
export interface ReadableStreamReaderLike {
  read(): Promise<{ readonly done: boolean; readonly value?: Uint8Array | undefined }>;
  cancel?(reason?: unknown): Promise<unknown>;
  releaseLock?(): void;
}
export interface ReadableStreamLike {
  getReader(): ReadableStreamReaderLike;
  cancel?(reason?: unknown): Promise<unknown>;
}
interface ResponseMetadata {
  readonly status: number;
  readonly type?: string | undefined;
  readonly headers: HeadersLike;
}
export type ResponseLike = ResponseMetadata &
  (
    | { readonly body: ReadableStreamLike; arrayBuffer?(): Promise<ArrayBuffer> }
    | { readonly body?: ReadableStreamLike | null | undefined; arrayBuffer(): Promise<ArrayBuffer> }
  );
// Shaped so the platform fetch's RequestInit accepts it under exactOptionalPropertyTypes.
export interface FetchSignalLike {
  readonly aborted: boolean;
  readonly reason: unknown;
  readonly onabort: { handle(event: unknown): unknown }['handle'] | null;
  throwIfAborted(): void;
  addEventListener(type: string, listener: unknown, options?: unknown): void;
  removeEventListener(type: string, listener: unknown, options?: unknown): void;
  dispatchEvent(event: never): boolean;
}
export interface FetchRequestInit {
  readonly method: string;
  readonly headers: Readonly<Record<string, string>>;
  readonly body?: string;
  readonly redirect: 'manual';
  readonly signal?: FetchSignalLike;
}
export type FetchLike = {
  fetch(url: string, init?: FetchRequestInit): Promise<ResponseLike>;
}['fetch'];
