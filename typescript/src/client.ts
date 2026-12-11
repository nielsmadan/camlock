import {
  buildTaskRegistry,
  CredentialSource,
  Privacy,
  Provider,
  providers,
  ReasoningEffort,
  RequestKind,
  Settings,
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
  type Task,
} from './contracts.js';
import { CamlockError, ErrorCode } from './errors.js';
import { readProcessEnv } from './internal/env.js';
import { OpenRouter, validateBatchPrivacy, type BatchItem } from './internal/openrouter.js';
import type { PreparedSchema } from './internal/schema/index.js';
import { hasLoneSurrogate, isAsciiPrintableNoSpace, isBlank } from './internal/text.js';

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
  readonly privacy?: Privacy | undefined;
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
  if (provider !== Provider.OPENROUTER) throw invalidRequest();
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
  return new Promise<T>((resolve, reject) => {
    const onAbort = (): void => reject(signal.reason);
    if (signal.aborted) return onAbort();
    signal.addEventListener('abort', onAbort, { once: true });
    pending.then(resolve, reject).finally(() => signal.removeEventListener('abort', onAbort));
  });
}

function requireKey(key: unknown): string {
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
      const { role, content } = item as Fields;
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

function isPlainRecord(value: unknown): value is Fields {
  if (typeof value !== 'object' || value === null || Array.isArray(value)) return false;
  const proto: unknown = Object.getPrototypeOf(value);
  return proto === Object.prototype || proto === null;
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
  if (value instanceof Map) return new Map(value as Map<unknown, unknown>);
  if (isMapLike(value)) return new Map(value.entries());
  if (!isPlainRecord(value)) throw invalidRequest();
  const snapshot = new Map<unknown, unknown>();
  for (const key of Object.keys(value)) {
    const descriptor = Object.getOwnPropertyDescriptor(value, key);
    snapshot.set(key, descriptor?.value);
  }
  return snapshot;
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
    const id = requireNonblank(item['id']);
    if (seen.has(id)) throw invalidRequest();
    seen.add(id);
    const messages = messageSnapshot(item['messages']);
    return Object.freeze({
      id,
      messages,
      reasoningEffort: reasoningEffort(item['reasoningEffort']) ?? defaultEffort,
      maxTokens: boundedInt(item['maxOutputTokens']) ?? defaultMaxTokens,
    });
  });
}

async function prepare(schema: unknown, openRouter: OpenRouter): Promise<PreparedSchema | null> {
  if (schema === undefined || schema === null) return null;
  let load: typeof import('./internal/schema/index.js');
  try {
    load = await import('./internal/schema/index.js');
  } catch {
    throw new CamlockError(ErrorCode.VALIDATION_UNAVAILABLE);
  }
  return load.prepareSchema(schema, openRouter.limits);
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

export class Client {
  readonly #tasks: ReadonlyMap<string, Task>;
  readonly #keyStore: KeyStore | null;
  readonly #environment: EnvironmentLookup | null;
  readonly #openRouter: OpenRouter;

  constructor(tasks: Iterable<Task> = [], options?: ClientOptions) {
    this.#tasks = buildTaskRegistry(tasks);
    const settings = fields(options);
    const { keyStore, environment, fetch } = settings;
    if (keyStore !== undefined && keyStore !== null && typeof keyStore !== 'object') {
      throw invalidRequest();
    }
    if (
      environment !== undefined &&
      environment !== null &&
      typeof environment !== 'object' &&
      typeof environment !== 'function'
    ) {
      throw invalidRequest();
    }
    if (fetch !== undefined && fetch !== null && typeof fetch !== 'function') {
      throw invalidRequest();
    }
    this.#keyStore = (keyStore as KeyStore | null | undefined) ?? null;
    this.#environment = (environment as EnvironmentLookup | null | undefined) ?? null;
    this.#openRouter = new OpenRouter({ fetch: (fetch as FetchLike | null | undefined) ?? null });
  }

  get canSaveKeys(): boolean {
    return this.#keyStore !== null;
  }

  async status(settings: Settings | null): Promise<ConnectionStatus> {
    if (settings === null || settings === undefined) {
      return Object.freeze({ settings: null, keyAvailable: false });
    }
    validateSettings(settings);
    const key = await this.#selectedKey(settings);
    return Object.freeze({
      settings,
      keyAvailable: typeof key === 'string' && !isBlank(key),
    });
  }

  async testConnection(settings: Settings, options?: KeyOptions): Promise<void> {
    validateSettings(settings);
    const opts = fields(options);
    const signal = validateSignal(opts['signal']);
    const apiKey = opts['apiKey'];
    const supplied = apiKey !== undefined && apiKey !== null;
    if (supplied && settings.credentialSource !== CredentialSource.APP_KEY) throw invalidRequest();
    throwIfAborted(signal);
    const key = requireKey(supplied ? apiKey : await this.#selectedKey(settings, signal));
    await this.#openRouter.verifyKey(key, signal);
  }

  async keyStatus(settings: Settings, options?: SignalOptions): Promise<KeyStatus> {
    validateSettings(settings);
    const signal = validateSignal(fields(options)['signal']);
    throwIfAborted(signal);
    const key = requireKey(await this.#selectedKey(settings, signal));
    return this.#openRouter.keyStatus(key, signal);
  }

  async configure(settings: Settings, options?: KeyOptions): Promise<Settings> {
    validateSettings(settings);
    if (settings.credentialSource === CredentialSource.ENVIRONMENT) {
      await this.testConnection(settings, options);
      return settings;
    }
    const opts = fields(options);
    const signal = validateSignal(opts['signal']);
    const store = this.#requireStore();
    const key = requireKey(opts['apiKey']);
    await this.#openRouter.verifyKey(key, signal);
    try {
      await raceAbort(store.setKey(settings.provider, key), signal);
    } catch {
      throwIfAborted(signal);
      throw new CamlockError(ErrorCode.STORE_UNAVAILABLE);
    }
    return settings;
  }

  async modelInfo(provider: Provider, task: string, options?: TimeoutOptions): Promise<ModelInfo> {
    validateProvider(provider);
    const registered = this.#requireTask(task);
    const opts = fields(options);
    const timeout = validateTimeout(opts['timeout'], 10);
    const signal = validateSignal(opts['signal']);
    const model = registered.resolveModel(provider);
    return this.#openRouter.modelInfo(model, timeout, registered.privacy, signal);
  }

  async listModels(
    provider: Provider,
    kind: RequestKind,
    options?: ListModelsOptions,
  ): Promise<readonly ModelInfo[]> {
    validateProvider(provider);
    if (!isMember(RequestKind, kind)) throw invalidRequest();
    const opts = fields(options);
    const privacy = opts['privacy'] === undefined ? Privacy.STANDARD : opts['privacy'];
    if (!isMember(Privacy, privacy)) throw invalidRequest();
    const timeout = validateTimeout(opts['timeout'], 30);
    const signal = validateSignal(opts['signal']);
    return this.#openRouter.listModels(kind, privacy, timeout, signal);
  }

  async complete(
    settings: Settings,
    task: string,
    messages: readonly Message[],
    options?: CompleteOptions,
  ): Promise<Completion> {
    validateSettings(settings);
    const registered = this.#requireTask(task);
    const opts = fields(options);
    const timeout = validateTimeout(opts['timeout'], 60);
    const signal = validateSignal(opts['signal']);
    const effort = reasoningEffort(opts['reasoningEffort']);
    const maxTokens = boundedInt(opts['maxOutputTokens']);
    const model = registered.resolveModel(settings.provider);
    const payload = messageSnapshot(messages);
    const prepared = await prepare(opts['schema'], this.#openRouter);
    throwIfAborted(signal);
    const key = requireKey(await this.#selectedKey(settings, signal));
    return this.#openRouter.complete(
      { apiKey: key, model, timeout, privacy: registered.privacy, signal },
      payload,
      prepared,
      effort,
      maxTokens,
    );
  }

  async decide(settings: Settings, task: string, params: DecideParams): Promise<Decision> {
    validateSettings(settings);
    const registered = this.#requireTask(task, false);
    const model = registered.resolveModel(settings.provider);
    const opts = optionalFields(params);
    const timeout = validateTimeout(opts['timeout'], 10);
    const signal = validateSignal(opts['signal']);
    const state = requireString(opts['state']);
    const questions = decisionQuestions(opts['questions']);
    throwIfAborted(signal);
    const key = requireKey(await this.#selectedKey(settings, signal));
    return this.#openRouter.decide(
      { apiKey: key, model, timeout, privacy: registered.privacy, signal },
      state,
      questions,
    );
  }

  async choose(settings: Settings, task: string, params: ChooseParams): Promise<Choice> {
    validateSettings(settings);
    const registered = this.#requireTask(task, false);
    const model = registered.resolveModel(settings.provider);
    const opts = optionalFields(params);
    const timeout = validateTimeout(opts['timeout'], 10);
    const signal = validateSignal(opts['signal']);
    const state = requireString(opts['state']);
    const instructions = requireNonblank(opts['instructions']);
    const choices = choiceOptions(opts['options']);
    throwIfAborted(signal);
    const key = requireKey(await this.#selectedKey(settings, signal));
    return this.#openRouter.choose(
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
    const registered = this.#requireTask(task, false);
    const model = registered.resolveModel(settings.provider);
    const opts = fields(options);
    const timeout = validateTimeout(opts['timeout'], 60);
    const signal = validateSignal(opts['signal']);
    const snapshot = textSnapshot(texts);
    const dimensions = boundedInt(opts['dimensions'], 65536);
    const inputType = optionalNonblank(opts['inputType']);
    throwIfAborted(signal);
    const key = requireKey(await this.#selectedKey(settings, signal));
    return this.#openRouter.embed(
      { apiKey: key, model, timeout, privacy: registered.privacy, signal },
      snapshot,
      dimensions,
      inputType,
    );
  }

  async rerank(settings: Settings, task: string, params: RerankParams): Promise<Ranking> {
    validateSettings(settings);
    const registered = this.#requireTask(task, false);
    const model = registered.resolveModel(settings.provider);
    const opts = optionalFields(params);
    const timeout = validateTimeout(opts['timeout'], 30);
    const signal = validateSignal(opts['signal']);
    const query = requireNonblank(opts['query']);
    const documents = textSnapshot(opts['documents']);
    const topN = boundedInt(opts['topN']);
    throwIfAborted(signal);
    const key = requireKey(await this.#selectedKey(settings, signal));
    return this.#openRouter.rerank(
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
    const registered = this.#requireTask(task);
    const opts = fields(options);
    const timeout = validateTimeout(opts['timeout'], 60);
    const signal = validateSignal(opts['signal']);
    const effort = reasoningEffort(opts['reasoningEffort']);
    const maxTokens = boundedInt(opts['maxOutputTokens']);
    const model = registered.resolveModel(settings.provider);
    validateBatchPrivacy(registered.privacy);
    const items = batchItems(requests, effort, maxTokens);
    const prepared = await prepare(opts['schema'], this.#openRouter);
    throwIfAborted(signal);
    const key = requireKey(await this.#selectedKey(settings, signal));
    return this.#openRouter.submitBatch(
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
    const call = await this.#batchCall(settings, batchId, options);
    return this.#openRouter.batchStatus(call.key, call.id, call.timeout, call.signal);
  }

  async batchResults(
    settings: Settings,
    batchId: string,
    options?: BatchResultsOptions,
  ): Promise<BatchResultsPage> {
    validateSettings(settings);
    const validated = toBatchId(batchId);
    const opts = fields(options);
    const timeout = validateTimeout(opts['timeout'], 60);
    const signal = validateSignal(opts['signal']);
    const cursor = optionalNonblank(opts['cursor']);
    const limit = boundedInt(opts['limit'], 1000);
    const prepared = await prepare(opts['schema'], this.#openRouter);
    throwIfAborted(signal);
    const key = requireKey(await this.#selectedKey(settings, signal));
    return this.#openRouter.batchResults(
      key,
      validated,
      prepared,
      timeout,
      { cursor, limit },
      signal,
    );
  }

  async cancelBatch(
    settings: Settings,
    batchId: string,
    options?: TimeoutOptions,
  ): Promise<BatchJob> {
    const call = await this.#batchCall(settings, batchId, options);
    return this.#openRouter.cancelBatch(call.key, call.id, call.timeout, call.signal);
  }

  async deleteBatch(settings: Settings, batchId: string, options?: TimeoutOptions): Promise<void> {
    const call = await this.#batchCall(settings, batchId, options);
    await this.#openRouter.deleteBatch(call.key, call.id, call.timeout, call.signal);
  }

  async #batchCall(
    settings: Settings,
    id: string,
    options: TimeoutOptions | undefined,
  ): Promise<{ key: string; id: string; timeout: number; signal: AbortSignalLike | undefined }> {
    validateSettings(settings);
    const validated = toBatchId(id);
    const opts = fields(options);
    const timeout = validateTimeout(opts['timeout'], 10);
    const signal = validateSignal(opts['signal']);
    throwIfAborted(signal);
    const key = requireKey(await this.#selectedKey(settings, signal));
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
    if (settings.credentialSource === CredentialSource.ENVIRONMENT) {
      const info = providers()[0];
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
    if (key === undefined || key === null || typeof key === 'string') return key;
    throw new CamlockError(ErrorCode.STORE_UNAVAILABLE);
  }
}
