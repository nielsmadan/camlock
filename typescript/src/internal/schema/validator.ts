import type { AbortSignalLike, JSONObject } from '../../contracts.js';
import { CamlockError, ErrorCode } from '../../errors.js';
import {
  isStrictJsonObject,
  parseStrictJsonObject,
  snapshotCallerJsonValue,
  strictJsonToPlainObject,
  StrictJsonError,
  type StrictJsonObject,
  type StrictJsonValue,
} from '../json.js';
import {
  DEFAULT_REGEX_DEADLINE_MS,
  DEFAULT_REGEX_MAX_STEPS,
  ValidationBudget,
} from '../regex/budget.js';
import type { RegexEngine } from '../regex/engine.js';
import { RegexCache, SchemaEvaluator } from './evaluator.js';
import {
  DRAFT_2020_12_SCHEMA_URI,
  invalidSchema,
  schemaID,
  SchemaRegistry,
  subresourceBase,
  subresources,
} from './registry.js';
import { hasExactNumbers, mentionsRegex } from './values.js';

export const DEFAULT_SCHEMA_MAX_DEPTH = 256;
export const MAXIMUM_PAGE_TIMEOUT = 1e9;

export interface ValidationLimits {
  readonly regexTimeoutMs: number;
  readonly maxDepth: number;
  readonly maxSteps: number;
  readonly now: () => number;
}

export const STANDARD_LIMITS: ValidationLimits = Object.freeze({
  regexTimeoutMs: DEFAULT_REGEX_DEADLINE_MS,
  maxDepth: DEFAULT_SCHEMA_MAX_DEPTH,
  maxSteps: DEFAULT_REGEX_MAX_STEPS,
  now: () => performance.now(),
});

export interface PreparedSchema {
  readonly wire: StrictJsonObject;
  readonly usesRegex: boolean;
  readonly base: string;
  readonly registry: SchemaRegistry;
  readonly regexes: ReadonlyMap<string, RegexEngine>;
}

function isStackOverflow(error: unknown): boolean {
  return error instanceof RangeError;
}

function evaluatePrepared(
  prepared: PreparedSchema,
  instance: StrictJsonObject,
  budget: ValidationBudget,
  limits: ValidationLimits,
): boolean {
  const evaluator = new SchemaEvaluator({
    registry: prepared.registry,
    budget,
    regexes: new RegexCache(prepared.regexes),
    maxDepth: limits.maxDepth,
  });
  return evaluator.isValid(instance, prepared.wire, prepared.base);
}

export function prepareSchema(
  schema: unknown,
  limits: ValidationLimits = STANDARD_LIMITS,
): PreparedSchema {
  let snapshot: StrictJsonValue;
  try {
    snapshot = snapshotCallerJsonValue(schema);
  } catch {
    throw invalidSchema();
  }
  return prepareSchemaSnapshot(snapshot, limits);
}

export function prepareSchemaSnapshot(
  snapshot: StrictJsonValue,
  limits: ValidationLimits = STANDARD_LIMITS,
): PreparedSchema {
  if (
    !isStrictJsonObject(snapshot) ||
    snapshot.entries.get('type') !== 'object' ||
    !hasExactNumbers(snapshot)
  ) {
    throw invalidSchema();
  }
  try {
    const budget = new ValidationBudget(
      DEFAULT_REGEX_DEADLINE_MS,
      DEFAULT_REGEX_MAX_STEPS,
      undefined,
      limits.now,
    );
    return new SchemaPreparation(snapshot, budget, limits).run();
  } catch (error) {
    if (error instanceof CamlockError || isStackOverflow(error)) throw invalidSchema();
    throw error;
  }
}

function parseStructuredOutput(text: string, statusCode: number | null): StrictJsonObject {
  let parsed: StrictJsonObject;
  try {
    parsed = parseStrictJsonObject(text);
  } catch {
    throw new CamlockError(ErrorCode.INVALID_STRUCTURED_OUTPUT, { statusCode });
  }
  if (!hasExactNumbers(parsed)) {
    throw new CamlockError(ErrorCode.INVALID_STRUCTURED_OUTPUT, { statusCode });
  }
  return parsed;
}

function evaluateStructuredOutput(
  parsed: StrictJsonObject,
  prepared: PreparedSchema,
  statusCode: number | null,
  limits: ValidationLimits,
  budget: ValidationBudget,
  signal: AbortSignalLike | undefined,
): void {
  let valid: boolean;
  try {
    valid = evaluatePrepared(prepared, parsed, budget, limits);
  } catch (error) {
    if (signal?.aborted === true && error === signal.reason) throw error;
    if (error instanceof CamlockError) throw new CamlockError(error.code, { statusCode });
    if (isStackOverflow(error)) throw new CamlockError(ErrorCode.INVALID_SCHEMA, { statusCode });
    throw error;
  }
  if (!valid) throw new CamlockError(ErrorCode.INVALID_STRUCTURED_OUTPUT, { statusCode });
}

export function validateStructuredJson(
  text: string,
  prepared: PreparedSchema,
  statusCode: number | null,
  signal?: AbortSignalLike,
  limits: ValidationLimits = STANDARD_LIMITS,
): StrictJsonObject {
  const budget = new ValidationBudget(limits.regexTimeoutMs, limits.maxSteps, signal, limits.now);
  throwIfAborted(signal);
  const parsed = parseStructuredOutput(text, statusCode);
  evaluateStructuredOutput(parsed, prepared, statusCode, limits, budget, signal);
  return parsed;
}

function toStructuredOutput(parsed: StrictJsonObject, statusCode: number | null): JSONObject {
  try {
    return strictJsonToPlainObject(parsed);
  } catch (error) {
    if (error instanceof StrictJsonError && error.reason === 'nonFinite') {
      throw new CamlockError(ErrorCode.INVALID_STRUCTURED_OUTPUT, { statusCode });
    }
    throw error;
  }
}

export function validateStructuredOutput(
  text: string,
  prepared: PreparedSchema,
  statusCode: number | null,
  signal?: AbortSignalLike,
  limits: ValidationLimits = STANDARD_LIMITS,
): JSONObject {
  return toStructuredOutput(
    validateStructuredJson(text, prepared, statusCode, signal, limits),
    statusCode,
  );
}

function throwIfAborted(signal: AbortSignalLike | undefined): void {
  if (signal?.aborted === true) throw signal.reason;
}

function nextMacrotask(): Promise<void> {
  return new Promise((resolve) => {
    setTimeout(resolve, 0);
  });
}

export class BatchSchemaValidator {
  readonly #prepared: PreparedSchema;
  readonly #limits: ValidationLimits;
  readonly #deadline: number;
  #nextYieldAt = -Infinity;

  constructor(
    prepared: PreparedSchema,
    pageTimeout: number,
    limits: ValidationLimits = STANDARD_LIMITS,
  ) {
    this.#prepared = prepared;
    this.#limits = limits;
    const seconds = Number.isNaN(pageTimeout)
      ? 0
      : Math.max(0, Math.min(pageTimeout, MAXIMUM_PAGE_TIMEOUT));
    this.#deadline = limits.now() + seconds * 1000;
  }

  get budgetExhausted(): boolean {
    return this.#limits.now() >= this.#deadline;
  }

  checkBudget(statusCode: number | null): void {
    if (this.budgetExhausted) throw new CamlockError(ErrorCode.TIMEOUT, { statusCode });
  }

  async validate(
    text: string,
    statusCode: number | null,
    signal?: AbortSignalLike,
  ): Promise<JSONObject> {
    throwIfAborted(signal);
    this.checkBudget(statusCode);
    if (this.#limits.now() >= this.#nextYieldAt) {
      await nextMacrotask();
      this.#nextYieldAt = this.#limits.now() + 8;
      throwIfAborted(signal);
      this.checkBudget(statusCode);
    }
    const result = this.#validateNow(text, statusCode, signal);
    throwIfAborted(signal);
    this.checkBudget(statusCode);
    return result;
  }

  #validateNow(
    text: string,
    statusCode: number | null,
    signal: AbortSignalLike | undefined,
  ): JSONObject {
    const prepared = this.#prepared;
    const limits = this.#limits;
    const remaining = this.#deadline - limits.now();
    const budget = new ValidationBudget(
      prepared.usesRegex ? Math.min(remaining, limits.regexTimeoutMs) : remaining,
      limits.maxSteps,
      signal,
      limits.now,
    );
    const parsed = parseStructuredOutput(text, statusCode);
    evaluateStructuredOutput(parsed, prepared, statusCode, limits, budget, signal);
    return toStructuredOutput(parsed, statusCode);
  }
}

interface Pending {
  readonly contents: StrictJsonValue;
  readonly base: string;
  readonly scope: readonly string[];
  readonly checksSchema: boolean;
}

class SchemaPreparation {
  readonly #schema: StrictJsonObject;
  readonly #base: string;
  readonly #registry: SchemaRegistry;
  readonly #budget: ValidationBudget;
  readonly #metaValidator: SchemaEvaluator;
  readonly #visited = new WeakMap<StrictJsonObject, Set<string>>();
  readonly #checked = new WeakSet<StrictJsonObject>();
  #usesRegex: boolean;

  constructor(schema: StrictJsonObject, budget: ValidationBudget, limits: ValidationLimits) {
    this.#schema = schema;
    this.#budget = budget;
    this.#base = schemaID(schema) ?? '';
    this.#registry = SchemaRegistry.metaSchemas().registering(schema, this.#base);
    this.#metaValidator = new SchemaEvaluator({
      registry: SchemaRegistry.metaSchemas(),
      budget,
      regexes: new RegexCache(),
      maxDepth: limits.maxDepth * 4,
      assertsRegexFormat: true,
    });
    this.#usesRegex = mentionsRegex(schema);
  }

  run(): PreparedSchema {
    const pending: Pending[] = [
      { contents: this.#schema, base: this.#base, scope: [], checksSchema: true },
    ];
    for (let item = pending.pop(); item !== undefined; item = pending.pop()) {
      this.#budget.consume();
      const object = item.contents;
      if (!isStrictJsonObject(object)) continue;
      this.#check(object, item);
      if (!this.#markVisited(object, item.base, item.scope)) continue;
      for (const keyword of ['$ref', '$dynamicRef']) {
        const reference = object.entries.get(keyword);
        if (reference === undefined) continue;
        if (typeof reference !== 'string') throw invalidSchema();
        const resolved = this.#registry.lookup(
          reference,
          item.base,
          item.scope,
          keyword === '$dynamicRef',
        );
        if (typeof resolved.contents !== 'boolean' && !isStrictJsonObject(resolved.contents)) {
          throw invalidSchema();
        }
        pending.push({
          contents: resolved.contents,
          base: resolved.base,
          scope: resolved.scope,
          checksSchema: true,
        });
      }
      for (const child of subresources(object)) {
        pending.push({
          contents: child,
          base: subresourceBase(child, item.base),
          scope: item.scope,
          checksSchema: false,
        });
      }
    }
    return Object.freeze({
      wire: this.#schema,
      usesRegex: this.#usesRegex,
      base: this.#base,
      registry: this.#registry,
      regexes: new Map(this.#metaValidator.regexes.compiled),
    });
  }

  #markVisited(contents: StrictJsonObject, base: string, scope: readonly string[]): boolean {
    const key = JSON.stringify([base, scope]);
    let seen = this.#visited.get(contents);
    if (seen === undefined) {
      seen = new Set();
      this.#visited.set(contents, seen);
    }
    if (seen.has(key)) return false;
    seen.add(key);
    return true;
  }

  #check(object: StrictJsonObject, item: Pending): void {
    const dialect = object.entries.get('$schema');
    if (
      dialect !== undefined &&
      dialect !== DRAFT_2020_12_SCHEMA_URI &&
      dialect !== `${DRAFT_2020_12_SCHEMA_URI}#`
    ) {
      throw invalidSchema();
    }
    if (!item.checksSchema || this.#checked.has(object)) return;
    this.#checked.add(object);
    if (
      !this.#metaValidator.isValid(
        item.contents,
        SchemaRegistry.metaSchema(),
        DRAFT_2020_12_SCHEMA_URI,
      )
    ) {
      throw invalidSchema();
    }
    this.#usesRegex = this.#usesRegex || mentionsRegex(item.contents);
  }
}
