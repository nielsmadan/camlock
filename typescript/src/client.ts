import {
  CredentialSource,
  Privacy,
  Provider,
  providers,
  ReasoningEffort,
  RequestKind,
  Settings,
  Task,
  type AbortSignalLike,
  type BatchJob,
  type BatchRequest,
  type BatchResultsPage,
  type Choice,
  type Completion,
  type ConnectionStatus,
  type Decision,
  type Embeddings,
  type FetchLike,
  type JSONObject,
  type KeyStatus,
  type KeyStore,
  type Message,
  type ModelInfo,
  type Ranking,
} from './contracts.js';
import { CamlockError, ErrorCode } from './errors.js';
import { readProcessEnv } from './internal/env.js';
import { snapshotCallerJsonValue, type StrictJsonValue } from './internal/json.js';
import { OpenRouter } from './internal/openrouter.js';
import type { BatchItem, ProviderAdapter, ProviderOperation } from './internal/provider-http.js';
import { isPlainRecord } from './internal/record.js';
import { Requesty } from './internal/requesty.js';
import type { PreparedSchema } from './internal/schema/index.js';
import { hasLoneSurrogate, isAsciiPrintableNoSpace, isBlank } from './internal/text.js';
import { Vercel } from './internal/vercel.js';

export type EnvironmentLookup =
  Readonly<Record<string, string | undefined>> | ((name: string) => string | undefined);

export interface ClientOptions {
  readonly keyStore?: KeyStore | null | undefined;
  readonly environment?: EnvironmentLookup | null | undefined;
  readonly fetch?: FetchLike | null | undefined;
}

export interface SignalOptions {
  readonly signal?: AbortSignalLike | undefined;
}

export interface TimeoutOptions extends SignalOptions {
  readonly timeout?: number | undefined;
}

export interface KeyOptions extends SignalOptions {
  readonly apiKey?: string | null | undefined;
}

export interface ListModelsOptions extends TimeoutOptions {
  readonly privacy?: Exclude<Privacy, typeof Privacy.NO_TRAINING> | undefined;
}

export interface CompleteOptions extends TimeoutOptions {
  readonly schema?: JSONObject | null | undefined;
  readonly reasoningEffort?: ReasoningEffort | null | undefined;
  readonly maxOutputTokens?: number | null | undefined;
}

export interface DecideParams extends TimeoutOptions {
  readonly state: string;
  readonly questions: Readonly<Record<string, string>> | ReadonlyMap<string, string>;
}

export interface ChooseParams extends TimeoutOptions {
  readonly state: string;
  readonly instructions: string;
  readonly options: Readonly<Record<string, string>> | ReadonlyMap<string, string>;
}

export interface EmbedOptions extends TimeoutOptions {
  readonly dimensions?: number | null | undefined;
  readonly inputType?: string | null | undefined;
}

export interface RerankParams extends TimeoutOptions {
  readonly query: string;
  readonly documents: readonly string[];
  readonly topN?: number | null | undefined;
}

export type SubmitBatchOptions = CompleteOptions;

export interface BatchResultsOptions extends TimeoutOptions {
  readonly schema?: JSONObject | null | undefined;
  readonly cursor?: string | null | undefined;
  readonly limit?: number | null | undefined;
}

type Fields = Readonly<Record<string, unknown>>;

const QUESTION_KEY = /^[A-Za-z0-9_-]{1,64}$/;
const MESSAGE_ROLES: ReadonlySet<unknown> = /* @__PURE__ */ new Set([
  'system',
  'user',
  'assistant',
]);

function invalidRequest(): CamlockError {
  return new CamlockError(ErrorCode.INVALID_REQUEST);
}

function fields(options: unknown): Fields {
  if (options === undefined || options === null) return {};
  if (typeof options !== 'object') throw invalidRequest();
  return options as Fields;
}

function optionalFields(options: unknown): Fields {
  return typeof options === 'object' && options !== null ? (options as Fields) : {};
}

function field(options: Fields, key: string): unknown {
  try {
    return options[key];
  } catch {
    throw invalidRequest();
  }
}

function buildTaskRegistry(tasks: Iterable<Task>): Map<string, Task> {
  const registry = new Map<string, Task>();
  if (tasks === null || tasks === undefined || typeof tasks[Symbol.iterator] !== 'function') {
    throw new CamlockError(ErrorCode.INVALID_TASK);
  }
  for (const task of tasks) {
    if (!(task instanceof Task) || registry.has(task.name)) {
      throw new CamlockError(ErrorCode.INVALID_TASK);
    }
    registry.set(task.name, task);
  }
  return registry;
}

function isMember<T extends string>(
  table: Readonly<Record<string, T>>,
  value: unknown,
): value is T {
  return typeof value === 'string' && Object.values(table).some((member) => member === value);
}

function validateSettings(settings: unknown): asserts settings is Settings {
  if (!(settings instanceof Settings)) throw new CamlockError(ErrorCode.INVALID_SETTINGS);
}

function validateProvider(provider: unknown): asserts provider is Provider {
  if (!isMember(Provider, provider)) throw invalidRequest();
}

function isKeyStore(value: unknown): value is KeyStore {
  if (typeof value !== 'object' || value === null) return false;
  const store = value as Partial<KeyStore>;
  try {
    return typeof store.getKey === 'function' && typeof store.setKey === 'function';
  } catch {
    return false;
  }
}

function validateTimeout(value: unknown, fallback: number): number {
  if (value === undefined) return fallback;
  if (typeof value !== 'number' || !Number.isFinite(value) || value <= 0) throw invalidRequest();
  return value;
}

function validateSignal(value: unknown): AbortSignalLike | undefined {
  if (value === undefined || value === null) return undefined;
  const signal = value as Partial<AbortSignalLike>;
  if (
    typeof value !== 'object' ||
    typeof signal.aborted !== 'boolean' ||
    typeof signal.addEventListener !== 'function' ||
    typeof signal.removeEventListener !== 'function'
  ) {
    throw invalidRequest();
  }
  return value as AbortSignalLike;
}

function throwIfAborted(signal: AbortSignalLike | undefined): void {
  if (signal?.aborted === true) throw signal.reason;
}

function raceAbort<T>(work: T | Promise<T>, signal: AbortSignalLike | undefined): Promise<T> {
  const pending = Promise.resolve(work);
  if (signal === undefined) return pending;
  let onAbort: (() => void) | undefined;
  const result = new Promise<T>((resolve, reject) => {
    void pending.then(resolve, reject);
    if (signal.aborted) {
      reject(signal.reason);
      return;
    }
    onAbort = () => reject(signal.reason);
    signal.addEventListener('abort', onAbort, { once: true });
  });
  return result.finally(() => {
    if (onAbort !== undefined) signal.removeEventListener('abort', onAbort);
  });
}

function requireKey(key: unknown, signal?: AbortSignalLike): string {
  throwIfAborted(signal);
  if (key === null || key === undefined || (typeof key === 'string' && isBlank(key))) {
    throw new CamlockError(ErrorCode.MISSING_KEY);
  }
  if (typeof key !== 'string' || !isAsciiPrintableNoSpace(key)) {
    throw new CamlockError(ErrorCode.MALFORMED_KEY);
  }
  return key;
}

function wireString(value: unknown): value is string {
  return typeof value === 'string' && !hasLoneSurrogate(value);
}

function requireString(value: unknown): string {
  if (!wireString(value)) throw invalidRequest();
  return value;
}

function requireNonblank(value: unknown): string {
  if (!wireString(value) || isBlank(value)) throw invalidRequest();
  return value;
}

function optionalNonblank(value: unknown): string | null {
  return value === undefined || value === null ? null : requireNonblank(value);
}

function reasoningEffort(value: unknown): ReasoningEffort | null {
  if (value === undefined || value === null) return null;
  if (!isMember(ReasoningEffort, value)) throw invalidRequest();
  return value;
}

function boundedInt(value: unknown, maximum = Number.MAX_SAFE_INTEGER): number | null {
  if (value === undefined || value === null) return null;
  if (typeof value !== 'number' || !Number.isSafeInteger(value) || value < 1 || value > maximum) {
    throw invalidRequest();
  }
  return value;
}

function arraySnapshot(value: unknown): readonly unknown[] {
  if (!Array.isArray(value) || value.length === 0) throw invalidRequest();
  return Array.from(value as readonly unknown[]);
}

function messageSnapshot(messages: unknown): readonly Message[] {
  return Object.freeze(
    arraySnapshot(messages).map((item) => {
      if (typeof item !== 'object' || item === null) throw invalidRequest();
      const role = field(item as Fields, 'role');
      const content = field(item as Fields, 'content');
      if (!MESSAGE_ROLES.has(role)) throw invalidRequest();
      return Object.freeze({ role: role as Message['role'], content: requireString(content) });
    }),
  );
}

function textSnapshot(texts: unknown): readonly string[] {
  return Object.freeze(
    arraySnapshot(texts).map((text) => {
      if (!wireString(text) || text.length === 0) throw invalidRequest();
      return text;
    }),
  );
}

function isMapLike(value: unknown): value is ReadonlyMap<unknown, unknown> {
  if (typeof value !== 'object' || value === null) return false;
  const candidate = value as { entries?: unknown; get?: unknown; has?: unknown; size?: unknown };
  return (
    typeof candidate.entries === 'function' &&
    typeof candidate.get === 'function' &&
    typeof candidate.has === 'function' &&
    typeof candidate.size === 'number'
  );
}

function mappingSnapshot(value: unknown): Map<unknown, unknown> {
  try {
    if (value instanceof Map) return new Map(value as Map<unknown, unknown>);
    if (isMapLike(value)) return new Map(value.entries());
    if (isPlainRecord(value)) {
      return new Map(
        Object.keys(value).map((key) => {
          const descriptor = Object.getOwnPropertyDescriptor(value, key);
          const member: unknown = descriptor?.value;
          return [key, member];
        }),
      );
    }
  } catch {
    throw invalidRequest();
  }
  throw invalidRequest();
}

function decisionQuestions(questions: unknown): ReadonlyMap<string, string> {
  const snapshot = mappingSnapshot(questions);
  if (snapshot.size === 0) throw invalidRequest();
  const validated = new Map<string, string>();
  for (const [name, instructions] of snapshot) {
    if (typeof name !== 'string' || !QUESTION_KEY.test(name)) throw invalidRequest();
    validated.set(name, requireNonblank(instructions));
  }
  return validated;
}

function choiceOptions(options: unknown): ReadonlyMap<string, string> {
  const snapshot = mappingSnapshot(options);
  if (snapshot.size < 2) throw invalidRequest();
  const validated = new Map<string, string>();
  for (const [name, description] of snapshot) {
    validated.set(requireNonblank(name), requireNonblank(description));
  }
  return validated;
}

function toBatchId(value: unknown): string {
  const id = requireNonblank(value);
  if (id.includes('/') || id === '.' || id === '..') throw invalidRequest();
  return id;
}

function batchItems(
  requests: unknown,
  defaultEffort: ReasoningEffort | null,
  defaultMaxTokens: number | null,
): readonly BatchItem[] {
  const seen = new Set<string>();
  return arraySnapshot(requests).map((request) => {
    if (typeof request !== 'object' || request === null) throw invalidRequest();
    const item = request as Fields;
    const id = requireNonblank(field(item, 'id'));
    if (seen.has(id)) throw invalidRequest();
    seen.add(id);
    const messages = messageSnapshot(field(item, 'messages'));
    return Object.freeze({
      id,
      messages,
      reasoningEffort: reasoningEffort(field(item, 'reasoningEffort')) ?? defaultEffort,
      maxTokens: boundedInt(field(item, 'maxOutputTokens')) ?? defaultMaxTokens,
    });
  });
}

async function prepare(schema: unknown): Promise<PreparedSchema | null> {
  if (schema === undefined || schema === null) return null;
  let snapshot: StrictJsonValue;
  try {
    snapshot = snapshotCallerJsonValue(schema);
  } catch {
    throw new CamlockError(ErrorCode.INVALID_SCHEMA);
  }
  let load: typeof import('./internal/schema/index.js');
  try {
    load = await import('./internal/schema/index.js');
  } catch {
    throw new CamlockError(ErrorCode.VALIDATION_UNAVAILABLE);
  }
  return load.prepareSchemaSnapshot(snapshot);
}

function lookupEnvironment(environment: EnvironmentLookup | null, name: string): unknown {
  if (environment === null) return readProcessEnv(name);
  try {
    if (typeof environment === 'function') return environment(name);
    return Object.hasOwn(environment, name) ? environment[name] : undefined;
  } catch {
    return undefined;
  }
}

function isEnvironmentLookup(value: unknown): value is EnvironmentLookup {
  if (typeof value === 'function') return true;
  try {
    return Object.prototype.toString.call(value) === '[object Object]';
  } catch {
    return false;
  }
}

export class Client {
  readonly #tasks: ReadonlyMap<string, Task>;
  readonly #keyStore: KeyStore | null;
  readonly #environment: EnvironmentLookup | null;
  readonly #adapters: ReadonlyMap<Provider, ProviderAdapter>;

  constructor(tasks: Iterable<Task> = [], options?: ClientOptions) {
    this.#tasks = buildTaskRegistry(tasks);
    const settings = fields(options);
    const keyStore = field(settings, 'keyStore');
    const environment = field(settings, 'environment');
    const fetch = field(settings, 'fetch');
    if (keyStore !== undefined && keyStore !== null && !isKeyStore(keyStore)) {
      throw invalidRequest();
    }
    if (environment !== undefined && environment !== null && !isEnvironmentLookup(environment)) {
      throw invalidRequest();
    }
    if (fetch !== undefined && fetch !== null && typeof fetch !== 'function') {
      throw invalidRequest();
    }
    this.#keyStore = keyStore ?? null;
    this.#environment = environment ?? null;
    const fetchFn = (fetch as FetchLike | null | undefined) ?? null;
    this.#adapters = new Map<Provider, ProviderAdapter>([
      [Provider.OPENROUTER, new OpenRouter({ fetch: fetchFn })],
      [Provider.VERCEL, new Vercel({ fetch: fetchFn })],
      [Provider.REQUESTY, new Requesty({ fetch: fetchFn })],
    ]);
  }

  get canSaveKeys(): boolean {
    return this.#keyStore !== null;
  }

  async status(settings?: Settings | null, options?: SignalOptions): Promise<ConnectionStatus> {
    const signal = validateSignal(field(fields(options), 'signal'));
    throwIfAborted(signal);
    if (settings === null || settings === undefined) {
      return Object.freeze({ settings: null, keyAvailable: false });
    }
    validateSettings(settings);
    const key = await this.#selectedKey(settings, signal);
    throwIfAborted(signal);
    return Object.freeze({
      settings,
      keyAvailable: typeof key === 'string' && !isBlank(key),
    });
  }

  async testConnection(settings: Settings, options?: KeyOptions): Promise<void> {
    validateSettings(settings);
    const opts = fields(options);
    const signal = validateSignal(field(opts, 'signal'));
    const apiKey = field(opts, 'apiKey');
    const supplied = apiKey !== undefined && apiKey !== null;
    if (supplied && settings.credentialSource !== CredentialSource.APP_KEY) throw invalidRequest();
    throwIfAborted(signal);
    const key = requireKey(supplied ? apiKey : await this.#selectedKey(settings, signal), signal);
    await this.#requireAdapter(settings.provider, 'verifyKey').verifyKey(key, signal);
  }

  async keyStatus(settings: Settings, options?: SignalOptions): Promise<KeyStatus> {
    validateSettings(settings);
    const adapter = this.#requireAdapter(settings.provider, 'keyStatus');
    const signal = validateSignal(field(fields(options), 'signal'));
    throwIfAborted(signal);
    const key = requireKey(await this.#selectedKey(settings, signal), signal);
    return adapter.keyStatus(key, signal);
  }

  async configure(settings: Settings, options?: KeyOptions): Promise<Settings> {
    validateSettings(settings);
    if (settings.credentialSource === CredentialSource.ENVIRONMENT) {
      await this.testConnection(settings, options);
      return settings;
    }
    const opts = fields(options);
    const signal = validateSignal(field(opts, 'signal'));
    const store = this.#requireStore();
    const key = requireKey(field(opts, 'apiKey'));
    await this.#requireAdapter(settings.provider, 'verifyKey').verifyKey(key, signal);
    throwIfAborted(signal);
    try {
      await store.setKey(settings.provider, key);
    } catch {
      throw new CamlockError(ErrorCode.STORE_UNAVAILABLE);
    }
    return settings;
  }

  async modelInfo(provider: Provider, task: string, options?: TimeoutOptions): Promise<ModelInfo> {
    validateProvider(provider);
    const registered = this.#requireTask(task);
    const opts = fields(options);
    const timeout = validateTimeout(field(opts, 'timeout'), 10);
    const signal = validateSignal(field(opts, 'signal'));
    const model = requireString(registered.resolveModel(provider));
    return this.#requireAdapter(provider, 'modelInfo').modelInfo(
      model,
      timeout,
      registered.privacy,
      signal,
    );
  }

  async listModels(
    provider: Provider,
    kind: RequestKind,
    options?: ListModelsOptions,
  ): Promise<readonly ModelInfo[]> {
    validateProvider(provider);
    if (!isMember(RequestKind, kind)) throw invalidRequest();
    const opts = fields(options);
    const requestedPrivacy = field(opts, 'privacy');
    const privacy = requestedPrivacy === undefined ? Privacy.STANDARD : requestedPrivacy;
    if (privacy !== Privacy.STANDARD && privacy !== Privacy.ZDR) throw invalidRequest();
    const timeout = validateTimeout(field(opts, 'timeout'), 30);
    const signal = validateSignal(field(opts, 'signal'));
    return this.#requireAdapter(provider, 'listModels').listModels(kind, privacy, timeout, signal);
  }

  complete(
    settings: Settings,
    task: string,
    messages: readonly Message[],
    options: CompleteOptions & { readonly schema: JSONObject },
  ): Promise<Completion & { readonly parsed: JSONObject }>;
  complete(
    settings: Settings,
    task: string,
    messages: readonly Message[],
    options?: CompleteOptions,
  ): Promise<Completion>;
  async complete(
    settings: Settings,
    task: string,
    messages: readonly Message[],
    options?: CompleteOptions,
  ): Promise<Completion> {
    validateSettings(settings);
    const adapter = this.#requireAdapter(settings.provider, 'complete');
    const registered = this.#requireTask(task);
    const opts = fields(options);
    const timeout = validateTimeout(field(opts, 'timeout'), 60);
    const signal = validateSignal(field(opts, 'signal'));
    const effort = reasoningEffort(field(opts, 'reasoningEffort'));
    const maxTokens = boundedInt(field(opts, 'maxOutputTokens'));
    const model = requireString(registered.resolveModel(settings.provider));
    if (settings.provider === Provider.REQUESTY && registered.privacy !== Privacy.STANDARD) {
      throw invalidRequest();
    }
    const payload = messageSnapshot(messages);
    const prepared = await prepare(field(opts, 'schema'));
    throwIfAborted(signal);
    const key = requireKey(await this.#selectedKey(settings, signal), signal);
    return adapter.complete(
      { apiKey: key, model, timeout, privacy: registered.privacy, signal },
      payload,
      prepared,
      effort,
      maxTokens,
    );
  }

  async decide(settings: Settings, task: string, params: DecideParams): Promise<Decision> {
    validateSettings(settings);
    const adapter = this.#requireAdapter(settings.provider, 'decide');
    const registered = this.#requireTask(task, false);
    const model = requireString(registered.resolveModel(settings.provider));
    const opts = optionalFields(params);
    const timeout = validateTimeout(field(opts, 'timeout'), 10);
    const signal = validateSignal(field(opts, 'signal'));
    const state = requireString(field(opts, 'state'));
    const questions = decisionQuestions(field(opts, 'questions'));
    throwIfAborted(signal);
    const key = requireKey(await this.#selectedKey(settings, signal), signal);
    return adapter.decide(
      { apiKey: key, model, timeout, privacy: registered.privacy, signal },
      state,
      questions,
    );
  }

  async choose(settings: Settings, task: string, params: ChooseParams): Promise<Choice> {
    validateSettings(settings);
    const adapter = this.#requireAdapter(settings.provider, 'choose');
    const registered = this.#requireTask(task, false);
    const model = requireString(registered.resolveModel(settings.provider));
    const opts = optionalFields(params);
    const timeout = validateTimeout(field(opts, 'timeout'), 10);
    const signal = validateSignal(field(opts, 'signal'));
    const state = requireString(field(opts, 'state'));
    const instructions = requireNonblank(field(opts, 'instructions'));
    const choices = choiceOptions(field(opts, 'options'));
    throwIfAborted(signal);
    const key = requireKey(await this.#selectedKey(settings, signal), signal);
    return adapter.choose(
      { apiKey: key, model, timeout, privacy: registered.privacy, signal },
      state,
      instructions,
      choices,
    );
  }

  async embed(
    settings: Settings,
    task: string,
    texts: readonly string[],
    options?: EmbedOptions,
  ): Promise<Embeddings> {
    validateSettings(settings);
    const adapter = this.#requireAdapter(settings.provider, 'embed');
    const registered = this.#requireTask(task, false);
    const model = requireString(registered.resolveModel(settings.provider));
    if (settings.provider === Provider.REQUESTY && registered.privacy !== Privacy.STANDARD) {
      throw invalidRequest();
    }
    const opts = fields(options);
    const timeout = validateTimeout(field(opts, 'timeout'), 60);
    const signal = validateSignal(field(opts, 'signal'));
    const snapshot = textSnapshot(texts);
    const dimensions = boundedInt(field(opts, 'dimensions'), 65536);
    const inputType = optionalNonblank(field(opts, 'inputType'));
    throwIfAborted(signal);
    const key = requireKey(await this.#selectedKey(settings, signal), signal);
    return adapter.embed(
      { apiKey: key, model, timeout, privacy: registered.privacy, signal },
      snapshot,
      dimensions,
      inputType,
    );
  }

  async rerank(settings: Settings, task: string, params: RerankParams): Promise<Ranking> {
    validateSettings(settings);
    const adapter = this.#requireAdapter(settings.provider, 'rerank');
    const registered = this.#requireTask(task, false);
    const model = requireString(registered.resolveModel(settings.provider));
    const opts = optionalFields(params);
    const timeout = validateTimeout(field(opts, 'timeout'), 30);
    const signal = validateSignal(field(opts, 'signal'));
    const query = requireNonblank(field(opts, 'query'));
    const documents = textSnapshot(field(opts, 'documents'));
    const topN = boundedInt(field(opts, 'topN'));
    throwIfAborted(signal);
    const key = requireKey(await this.#selectedKey(settings, signal), signal);
    return adapter.rerank(
      { apiKey: key, model, timeout, privacy: registered.privacy, signal },
      query,
      documents,
      topN,
    );
  }

  async submitBatch(
    settings: Settings,
    task: string,
    requests: readonly BatchRequest[],
    options?: SubmitBatchOptions,
  ): Promise<BatchJob> {
    validateSettings(settings);
    const adapter = this.#requireAdapter(settings.provider, 'submitBatch');
    const registered = this.#requireTask(task);
    const opts = fields(options);
    const timeout = validateTimeout(field(opts, 'timeout'), 60);
    const signal = validateSignal(field(opts, 'signal'));
    const effort = reasoningEffort(field(opts, 'reasoningEffort'));
    const maxTokens = boundedInt(field(opts, 'maxOutputTokens'));
    const model = requireString(registered.resolveModel(settings.provider));
    adapter.validateBatchPrivacy(registered.privacy);
    const items = batchItems(requests, effort, maxTokens);
    const prepared = await prepare(field(opts, 'schema'));
    throwIfAborted(signal);
    const key = requireKey(await this.#selectedKey(settings, signal), signal);
    return adapter.submitBatch(
      { apiKey: key, model, timeout, privacy: registered.privacy, signal },
      items,
      prepared,
    );
  }

  async batchStatus(
    settings: Settings,
    batchId: string,
    options?: TimeoutOptions,
  ): Promise<BatchJob> {
    validateSettings(settings);
    const adapter = this.#requireAdapter(settings.provider, 'batchStatus');
    const call = await this.#batchCall(settings, batchId, options);
    return adapter.batchStatus(call.key, call.id, call.timeout, call.signal);
  }

  async batchResults(
    settings: Settings,
    batchId: string,
    options?: BatchResultsOptions,
  ): Promise<BatchResultsPage> {
    validateSettings(settings);
    const adapter = this.#requireAdapter(settings.provider, 'batchResults');
    const validated = toBatchId(batchId);
    const opts = fields(options);
    const timeout = validateTimeout(field(opts, 'timeout'), 60);
    const signal = validateSignal(field(opts, 'signal'));
    const cursor = optionalNonblank(field(opts, 'cursor'));
    const limit = boundedInt(field(opts, 'limit'), 1000);
    const prepared = await prepare(field(opts, 'schema'));
    throwIfAborted(signal);
    const key = requireKey(await this.#selectedKey(settings, signal), signal);
    return adapter.batchResults(key, validated, prepared, timeout, { cursor, limit }, signal);
  }

  async cancelBatch(
    settings: Settings,
    batchId: string,
    options?: TimeoutOptions,
  ): Promise<BatchJob> {
    validateSettings(settings);
    const adapter = this.#requireAdapter(settings.provider, 'cancelBatch');
    const call = await this.#batchCall(settings, batchId, options);
    return adapter.cancelBatch(call.key, call.id, call.timeout, call.signal);
  }

  async deleteBatch(settings: Settings, batchId: string, options?: TimeoutOptions): Promise<void> {
    validateSettings(settings);
    const adapter = this.#requireAdapter(settings.provider, 'deleteBatch');
    const call = await this.#batchCall(settings, batchId, options);
    await adapter.deleteBatch(call.key, call.id, call.timeout, call.signal);
  }

  #requireAdapter(provider: Provider, operation: ProviderOperation): ProviderAdapter {
    const adapter = this.#adapters.get(provider);
    if (adapter === undefined || !adapter.supportedOperations.has(operation)) {
      throw invalidRequest();
    }
    return adapter;
  }

  async #batchCall(
    settings: Settings,
    id: string,
    options: TimeoutOptions | undefined,
  ): Promise<{ key: string; id: string; timeout: number; signal: AbortSignalLike | undefined }> {
    validateSettings(settings);
    const validated = toBatchId(id);
    const opts = fields(options);
    const timeout = validateTimeout(field(opts, 'timeout'), 10);
    const signal = validateSignal(field(opts, 'signal'));
    throwIfAborted(signal);
    const key = requireKey(await this.#selectedKey(settings, signal), signal);
    return { key, id: validated, timeout, signal };
  }

  #requireTask(name: unknown, allowSize = true): Task {
    if (typeof name !== 'string' || isBlank(name)) throw new CamlockError(ErrorCode.INVALID_TASK);
    const task = this.#tasks.get(name);
    if (task === undefined) throw new CamlockError(ErrorCode.UNKNOWN_TASK);
    if (!allowSize && typeof task.model === 'string') {
      throw new CamlockError(ErrorCode.INVALID_TASK);
    }
    return task;
  }

  #requireStore(): KeyStore {
    if (this.#keyStore === null) throw new CamlockError(ErrorCode.STORE_UNAVAILABLE);
    return this.#keyStore;
  }

  async #selectedKey(settings: Settings, signal?: AbortSignalLike): Promise<unknown> {
    throwIfAborted(signal);
    if (settings.credentialSource === CredentialSource.ENVIRONMENT) {
      const info = providers().find(({ provider }) => provider === settings.provider);
      return info === undefined ? undefined : lookupEnvironment(this.#environment, info.envVar);
    }
    const store = this.#requireStore();
    let key: unknown;
    try {
      key = await raceAbort(store.getKey(settings.provider), signal);
    } catch {
      throwIfAborted(signal);
      throw new CamlockError(ErrorCode.STORE_UNAVAILABLE);
    }
    throwIfAborted(signal);
    if (key === undefined || key === null || typeof key === 'string') return key;
    throw new CamlockError(ErrorCode.STORE_UNAVAILABLE);
  }
}
