import { readFileSync } from 'node:fs';
import { expect } from 'vitest';
import type { FetchLike, KeyStore, Provider, ResponseLike, Usage } from '../../src/contracts.js';
import { CamlockError, type ErrorCode } from '../../src/errors.js';
import {
  isStrictJsonArray,
  isStrictJsonNumber,
  isStrictJsonObject,
  parseStrictJson,
  parseStrictJsonObject,
  serializeStrictJson,
  type StrictJsonObject,
  type StrictJsonValue,
} from '../../src/internal/json.js';

export type FixtureName = 'contracts' | 'openrouter' | 'vercel' | 'requesty';
export type Json = StrictJsonValue | undefined;

export const API = 'https://openrouter.ai/api';
export const VERCEL_API = 'https://ai-gateway.vercel.sh/v1';
export const REQUESTY_API = 'https://router.requesty.ai/v1';
export const SYNTHETIC_KEY = 'synthetic-sensitive-key';
export const SYNTHETIC_PROMPT = 'Synthetic prompt';
export const ENV_NAME = 'OPENROUTER_API_KEY';
export const VERCEL_ENV_NAME = 'AI_GATEWAY_API_KEY';
export const REQUESTY_ENV_NAME = 'REQUESTY_API_KEY';

const loaded = new Map<FixtureName, StrictJsonObject>();

export function loadFixture(name: FixtureName): StrictJsonObject {
  let fixture = loaded.get(name);
  if (fixture === undefined) {
    const url = new URL(`../../../spec/fixtures/${name}.json`, import.meta.url);
    fixture = parseStrictJsonObject(readFileSync(url, 'utf8'));
    loaded.set(name, fixture);
  }
  return fixture;
}

export function member(value: Json, key: string): Json {
  return value !== undefined && value !== null && isStrictJsonObject(value)
    ? value.entries.get(key)
    : undefined;
}

export function has(value: StrictJsonObject, key: string): boolean {
  return value.entries.has(key);
}

export function obj(value: Json): StrictJsonObject | null {
  return value !== undefined && value !== null && isStrictJsonObject(value) ? value : null;
}

export function arr(value: Json): readonly StrictJsonValue[] | null {
  return value !== undefined && value !== null && isStrictJsonArray(value) ? value : null;
}

export function str(value: Json): string | null {
  return typeof value === 'string' ? value : null;
}

export function int(value: Json): number | null {
  return value !== undefined &&
    value !== null &&
    isStrictJsonNumber(value) &&
    value.isInteger &&
    Number.isSafeInteger(value.value)
    ? value.value
    : null;
}

export function float(value: Json): number | null {
  return value !== undefined &&
    value !== null &&
    isStrictJsonNumber(value) &&
    Number.isFinite(value.value)
    ? value.value
    : null;
}

export function required<T>(value: T | null | undefined, label: string): T {
  if (value === null || value === undefined) throw new Error(`fixture is missing ${label}`);
  return value;
}

export function plain(value: Json): unknown {
  if (value === undefined || value === null || typeof value !== 'object') return value;
  if (isStrictJsonArray(value)) return value.map(plain);
  if (isStrictJsonNumber(value)) return value.value;
  const target: Record<string, unknown> = {};
  for (const [key, item] of value.entries) {
    Object.defineProperty(target, key, {
      value: plain(item),
      writable: true,
      enumerable: true,
      configurable: true,
    });
  }
  return target;
}

export function fixtureGroups(fixture: StrictJsonObject): Map<string, StrictJsonValue> {
  const groups = new Map<string, StrictJsonValue>();
  for (const [key, value] of fixture.entries) {
    if (arr(value) !== null) {
      groups.set(key, value);
      continue;
    }
    const child = obj(value);
    if (child === null) continue;
    const lists = [...child.entries].filter(([, item]) => arr(item) !== null);
    if (lists.length !== child.entries.size) groups.set(key, value);
    for (const [name, list] of lists) groups.set(`${key}.${name}`, list);
  }
  return groups;
}

export function caseIdentifier(item: StrictJsonObject): string | null {
  const name = str(member(item, 'name'));
  if (name !== null) return name;
  const status = int(member(item, 'status'));
  if (status !== null) return String(status);
  return str(member(item, 'level'));
}

export interface FixtureCase {
  readonly group: string;
  readonly id: string;
  readonly item: StrictJsonObject;
}

export function fixtureCases(name: FixtureName): FixtureCase[] {
  const cases: FixtureCase[] = [];
  for (const [group, value] of fixtureGroups(loadFixture(name))) {
    const list = arr(value);
    if (list === null) {
      cases.push({ group, id: group, item: required(obj(value), group) });
      continue;
    }
    for (const entry of list) {
      const item = required(obj(entry), `${group} case object`);
      cases.push({ group, id: required(caseIdentifier(item), `${group} case id`), item });
    }
  }
  return cases;
}

export function groupCases(name: FixtureName, group: string): FixtureCase[] {
  return fixtureCases(name).filter((entry) => entry.group === group);
}

export function encodeJson(value: StrictJsonValue): Uint8Array {
  return new TextEncoder().encode(serializeStrictJson(value));
}

export function jsonObject(
  entries: Iterable<readonly [string, StrictJsonValue]>,
): StrictJsonObject {
  return { kind: 'object', entries: new Map(entries) };
}

export function replacing(
  object: StrictJsonObject,
  key: string,
  value: StrictJsonValue,
): StrictJsonObject {
  const entries = [...object.entries].filter(([name]) => name !== key);
  entries.push([key, value]);
  return jsonObject(entries);
}

export function syntheticResponse(
  status: number,
  body: Uint8Array,
  headers: Readonly<Record<string, string>> = {},
): ResponseLike {
  const lowered = new Map(
    Object.entries(headers).map(([key, value]) => [key.toLowerCase(), value]),
  );
  return {
    status,
    headers: { get: (name: string) => lowered.get(name.toLowerCase()) ?? null },
    body: null,
    arrayBuffer: () => Promise.resolve(Uint8Array.from(body).buffer),
  };
}

export function jsonResponse(value: StrictJsonValue, status = 200): ResponseLike {
  return syntheticResponse(status, encodeJson(value));
}

export function fixtureResponse(item: StrictJsonObject, fallback?: Uint8Array): ResponseLike {
  const status = required(int(member(item, 'status')), 'status');
  const headers: Record<string, string> = {};
  for (const [key, value] of obj(member(item, 'headers'))?.entries ?? []) {
    headers[key] = required(str(value), `header ${key}`);
  }
  const content = str(member(item, 'content'));
  const body = member(item, 'body');
  let bytes = fallback ?? new Uint8Array();
  if (content !== null) bytes = new TextEncoder().encode(content);
  else if (body !== undefined && body !== null) bytes = encodeJson(body);
  return syntheticResponse(status, bytes, headers);
}

export interface SentRequest {
  readonly url: string;
  readonly method: string;
  readonly headers: Readonly<Record<string, string>>;
  readonly body: string | undefined;
}

export interface MockFetch {
  readonly fetch: FetchLike;
  readonly requests: SentRequest[];
}

export function mockFetch(handler: (request: SentRequest) => ResponseLike): MockFetch {
  const requests: SentRequest[] = [];
  const fetch: FetchLike = (url, init) => {
    const request: SentRequest = {
      url,
      method: init?.method ?? 'GET',
      headers: { ...init?.headers },
      body: init?.body,
    };
    requests.push(request);
    try {
      return Promise.resolve(handler(request));
    } catch (error) {
      return Promise.reject(error instanceof Error ? error : new Error('handler failed'));
    }
  };
  return { fetch, requests };
}

export function respondWith(response: ResponseLike): MockFetch {
  return mockFetch(() => response);
}

export function rejectingFetch(): MockFetch {
  return mockFetch((request) => {
    throw new Error(`unexpected request to ${request.url}`);
  });
}

export class RecordingStore implements KeyStore {
  readonly actions: string[] = [];
  key: string | null | undefined;
  readonly #failing: boolean;

  constructor(key: string | null | undefined = null, failing = false) {
    this.key = key;
    this.#failing = failing;
  }

  getKey(_provider: Provider): string | null | undefined {
    this.actions.push('get');
    if (this.#failing) throw new Error('store read failed');
    return this.key;
  }

  setKey(_provider: Provider, key: string): void {
    this.actions.push(`set:${key}`);
    if (this.#failing) throw new Error('store write failed');
    this.key = key;
  }
}

export interface ExpectedError {
  readonly code: ErrorCode;
  readonly statusCode: number | null;
  readonly retryAfter: number | null;
}

export function expectedError(item: StrictJsonObject, statusKey = 'status'): ExpectedError | null {
  const code = str(member(item, 'error'));
  if (code === null) return null;
  return {
    code: code as ErrorCode,
    statusCode: int(member(item, statusKey)),
    retryAfter: float(member(item, 'retry_after')),
  };
}

export function expectRedacted(value: unknown, label = ''): void {
  const rendered =
    value instanceof Error
      ? `${String(value)} ${value.message} ${value.stack ?? ''} ${JSON.stringify(value)}`
      : JSON.stringify(value, (_key, item: unknown) =>
          item instanceof Map || item instanceof Set ? [...item] : item,
        );
  expect(rendered.includes(SYNTHETIC_KEY), label).toBe(false);
  expect(rendered.includes(SYNTHETIC_PROMPT), label).toBe(false);
}

export async function captureError(call: () => Promise<unknown>): Promise<unknown> {
  try {
    await call();
  } catch (error) {
    return error;
  }
  return undefined;
}

export async function expectFailure(
  expected: Partial<ExpectedError> & { readonly code: ErrorCode },
  call: () => Promise<unknown>,
  label = '',
): Promise<CamlockError> {
  const error = await captureError(call);
  expect(error, `${label}: expected ${expected.code}`).toBeInstanceOf(CamlockError);
  const camlock = error as CamlockError;
  expect(
    { code: camlock.code, statusCode: camlock.statusCode, retryAfter: camlock.retryAfter },
    label,
  ).toEqual({
    code: expected.code,
    statusCode: expected.statusCode ?? null,
    retryAfter: expected.retryAfter ?? null,
  });
  expectRedacted(camlock, label);
  return camlock;
}

export function sentPayload(request: SentRequest | undefined): unknown {
  return plain(parseStrictJson(required(request?.body, 'request body')));
}

export function expectedUsage(value: Json): Usage | null {
  const usage = obj(value);
  if (usage === null) return null;
  return {
    promptTokens: int(member(usage, 'prompt_tokens')),
    completionTokens: int(member(usage, 'completion_tokens')),
    reasoningTokens: int(member(usage, 'reasoning_tokens')),
    cost: float(member(usage, 'cost')),
  };
}
