import type { JSONObject, JSONValue } from '../contracts.js';
import { isPlainRecord } from './record.js';
import { copyString, hasLoneSurrogate } from './text.js';

export interface StrictJsonNumber {
  readonly kind: 'number';
  readonly lexeme: string;
  readonly isInteger: boolean;
  readonly value: number;
}
export interface StrictJsonObject {
  readonly kind: 'object';
  readonly entries: ReadonlyMap<string, StrictJsonValue>;
}
export type StrictJsonValue =
  null | boolean | string | StrictJsonNumber | readonly StrictJsonValue[] | StrictJsonObject;

export type FloatParseMode = 'finite' | 'overflowToInfinity';

export interface StrictJsonParseOptions {
  readonly floatMode?: FloatParseMode | undefined;
}

export type StrictJsonErrorReason =
  | 'encoding'
  | 'syntax'
  | 'duplicateKey'
  | 'depth'
  | 'integerTooLong'
  | 'nonFinite'
  | 'notObject'
  | 'cycle'
  | 'unsupported';

export class StrictJsonError extends Error {
  readonly reason: StrictJsonErrorReason;

  constructor(reason: StrictJsonErrorReason) {
    super('Invalid JSON.');
    this.name = 'StrictJsonError';
    this.reason = reason;
  }
}

export const MAX_JSON_DEPTH = 1000;
export const MAX_INTEGER_DIGITS = 4300;

const QUOTE = 0x22;
const BACKSLASH = 0x5c;
const COMMA = 0x2c;
const COLON = 0x3a;
const OPEN_BRACKET = 0x5b;
const CLOSE_BRACKET = 0x5d;
const OPEN_BRACE = 0x7b;
const CLOSE_BRACE = 0x7d;
const MINUS = 0x2d;
const PLUS = 0x2b;
const DOT = 0x2e;
const ZERO = 0x30;
const NINE = 0x39;
const LOWER_E = 0x65;
const UPPER_E = 0x45;
const NUMBER_LEXEME = /^-?(?:0|[1-9][0-9]*)(?:\.[0-9]+)?(?:[eE][+-]?[0-9]+)?$/;
const HEX = '0123456789abcdef';

const SIMPLE_ESCAPES: ReadonlyMap<number, string> = /* @__PURE__ */ new Map([
  [0x22, '"'],
  [0x5c, '\\'],
  [0x2f, '/'],
  [0x62, '\b'],
  [0x66, '\f'],
  [0x6e, '\n'],
  [0x72, '\r'],
  [0x74, '\t'],
]);

function isDigit(code: number): boolean {
  return code >= ZERO && code <= NINE;
}

function hexDigit(code: number): number {
  if (code >= ZERO && code <= NINE) return code - ZERO;
  if (code >= 0x61 && code <= 0x66) return code - 0x61 + 10;
  if (code >= 0x41 && code <= 0x46) return code - 0x41 + 10;
  return -1;
}

function isIntegerLexeme(lexeme: string): boolean {
  return !lexeme.includes('.') && !lexeme.includes('e') && !lexeme.includes('E');
}

function makeNumber(lexeme: string, isInteger: boolean, value: number): StrictJsonNumber {
  return { kind: 'number', lexeme, isInteger, value: isInteger && value === 0 ? 0 : value };
}

interface ParseFrame {
  readonly isObject: boolean;
  readonly items: StrictJsonValue[];
  readonly entries: Map<string, StrictJsonValue>;
  key: string;
}

type Opened =
  | { readonly kind: 'frame'; readonly frame: ParseFrame }
  | { readonly kind: 'empty'; readonly empty: StrictJsonValue };

class Parser {
  #position = 0;
  readonly #text: string;
  readonly #floatMode: FloatParseMode;

  constructor(text: string, floatMode: FloatParseMode) {
    this.#text = text;
    this.#floatMode = floatMode;
  }

  parseDocument(): StrictJsonValue {
    this.#skipWhitespace();
    const value = this.#parseValue();
    this.#skipWhitespace();
    if (this.#position !== this.#text.length) throw new StrictJsonError('syntax');
    return value;
  }

  #peek(): number {
    return this.#position < this.#text.length ? this.#text.charCodeAt(this.#position) : -1;
  }

  #skipWhitespace(): void {
    for (;;) {
      const code = this.#peek();
      if (code !== 0x20 && code !== 0x09 && code !== 0x0a && code !== 0x0d) return;
      this.#position += 1;
    }
  }

  #expect(code: number): void {
    if (this.#peek() !== code) throw new StrictJsonError('syntax');
    this.#position += 1;
  }

  #parseValue(): StrictJsonValue {
    const frames: ParseFrame[] = [];
    reading: for (;;) {
      let value: StrictJsonValue;
      const opened = this.#open(frames.length);
      if (opened === null) {
        value = this.#parseScalar();
      } else if (opened.kind === 'frame') {
        frames.push(opened.frame);
        continue;
      } else {
        value = opened.empty;
      }
      for (let frame = frames.pop(); frame !== undefined; frame = frames.pop()) {
        if (frame.isObject) {
          if (frame.entries.has(frame.key)) throw new StrictJsonError('duplicateKey');
          frame.entries.set(frame.key, value);
        } else {
          frame.items.push(value);
        }
        this.#skipWhitespace();
        if (this.#peek() === COMMA) {
          this.#position += 1;
          this.#skipWhitespace();
          if (frame.isObject) frame.key = this.#parseKey();
          frames.push(frame);
          continue reading;
        }
        this.#expect(frame.isObject ? CLOSE_BRACE : CLOSE_BRACKET);
        value = frame.isObject ? { kind: 'object', entries: frame.entries } : frame.items;
      }
      return value;
    }
  }

  #open(depth: number): Opened | null {
    const code = this.#peek();
    if (code !== OPEN_BRACKET && code !== OPEN_BRACE) return null;
    if (depth >= MAX_JSON_DEPTH) throw new StrictJsonError('depth');
    this.#position += 1;
    this.#skipWhitespace();
    const isObject = code === OPEN_BRACE;
    if (this.#peek() === (isObject ? CLOSE_BRACE : CLOSE_BRACKET)) {
      this.#position += 1;
      return { kind: 'empty', empty: isObject ? { kind: 'object', entries: new Map() } : [] };
    }
    return {
      kind: 'frame',
      frame: { isObject, items: [], entries: new Map(), key: isObject ? this.#parseKey() : '' },
    };
  }

  #parseKey(): string {
    if (this.#peek() !== QUOTE) throw new StrictJsonError('syntax');
    const key = this.#parseString();
    this.#skipWhitespace();
    this.#expect(COLON);
    this.#skipWhitespace();
    return key;
  }

  #parseScalar(): StrictJsonValue {
    const code = this.#peek();
    switch (code) {
      case QUOTE:
        return this.#parseString();
      case 0x74:
        this.#parseLiteral('true');
        return true;
      case 0x66:
        this.#parseLiteral('false');
        return false;
      case 0x6e:
        this.#parseLiteral('null');
        return null;
      case 0x4e:
      case 0x49:
        throw new StrictJsonError('nonFinite');
      default:
        if (code === MINUS && this.#text.charCodeAt(this.#position + 1) === 0x49) {
          throw new StrictJsonError('nonFinite');
        }
        return this.#parseNumber();
    }
  }

  #parseLiteral(literal: string): void {
    if (!this.#text.startsWith(literal, this.#position)) throw new StrictJsonError('syntax');
    this.#position += literal.length;
  }

  #skipDigits(): void {
    while (isDigit(this.#peek())) this.#position += 1;
  }

  #requireDigits(): void {
    if (!isDigit(this.#peek())) throw new StrictJsonError('syntax');
    this.#skipDigits();
  }

  #parseNumber(): StrictJsonNumber {
    const start = this.#position;
    if (this.#peek() === MINUS) this.#position += 1;
    const integerStart = this.#position;
    if (this.#peek() === ZERO) {
      this.#position += 1;
    } else {
      this.#requireDigits();
    }
    const integerDigits = this.#position - integerStart;
    let isInteger = true;
    if (this.#peek() === DOT) {
      isInteger = false;
      this.#position += 1;
      this.#requireDigits();
    }
    const marker = this.#peek();
    if (marker === LOWER_E || marker === UPPER_E) {
      isInteger = false;
      this.#position += 1;
      const sign = this.#peek();
      if (sign === PLUS || sign === MINUS) this.#position += 1;
      this.#requireDigits();
    }
    if (isInteger && integerDigits > MAX_INTEGER_DIGITS) {
      throw new StrictJsonError('integerTooLong');
    }
    const lexeme = this.#text.slice(start, this.#position);
    const value = Number(lexeme);
    if (!isInteger && this.#floatMode === 'finite' && !Number.isFinite(value)) {
      throw new StrictJsonError('nonFinite');
    }
    return makeNumber(lexeme, isInteger, value);
  }

  #parseString(): string {
    const text = this.#text;
    this.#position += 1;
    let output = '';
    let chunkStart = this.#position;
    for (;;) {
      if (this.#position >= text.length) throw new StrictJsonError('syntax');
      const code = text.charCodeAt(this.#position);
      if (code === QUOTE) {
        output += text.slice(chunkStart, this.#position);
        this.#position += 1;
        return output;
      }
      if (code === BACKSLASH) {
        output += text.slice(chunkStart, this.#position);
        this.#position += 1;
        output += this.#parseEscape();
        chunkStart = this.#position;
        continue;
      }
      if (code < 0x20) throw new StrictJsonError('syntax');
      this.#position += 1;
    }
  }

  #parseEscape(): string {
    const code = this.#peek();
    if (code === -1) throw new StrictJsonError('syntax');
    this.#position += 1;
    const simple = SIMPLE_ESCAPES.get(code);
    if (simple !== undefined) return simple;
    if (code !== 0x75) throw new StrictJsonError('syntax');
    if (this.#position + 4 > this.#text.length) throw new StrictJsonError('syntax');
    let unit = 0;
    for (let offset = 0; offset < 4; offset += 1) {
      const digit = hexDigit(this.#text.charCodeAt(this.#position + offset));
      if (digit < 0) throw new StrictJsonError('syntax');
      unit = unit * 16 + digit;
    }
    this.#position += 4;
    return String.fromCharCode(unit);
  }
}

export function parseStrictJson(text: string, options?: StrictJsonParseOptions): StrictJsonValue {
  if (text.charCodeAt(0) === 0xfeff) throw new StrictJsonError('syntax');
  return new Parser(text, options?.floatMode ?? 'finite').parseDocument();
}

export function parseStrictJsonObject(
  text: string,
  options?: StrictJsonParseOptions,
): StrictJsonObject {
  const value = parseStrictJson(text, options);
  if (!isStrictJsonObject(value)) throw new StrictJsonError('notObject');
  return value;
}

export function isStrictJsonArray(value: StrictJsonValue): value is readonly StrictJsonValue[] {
  return Array.isArray(value);
}

export function isStrictJsonObject(value: StrictJsonValue): value is StrictJsonObject {
  return (
    value !== null &&
    typeof value === 'object' &&
    !isStrictJsonArray(value) &&
    value.kind === 'object'
  );
}

export function isStrictJsonNumber(value: StrictJsonValue): value is StrictJsonNumber {
  return (
    value !== null &&
    typeof value === 'object' &&
    !isStrictJsonArray(value) &&
    value.kind === 'number'
  );
}

export function decodeUtf8JsonBytes(bytes: Uint8Array): string {
  try {
    return new TextDecoder('utf-8', { fatal: true }).decode(bytes);
  } catch {
    throw new StrictJsonError('encoding');
  }
}

function quoteString(text: string): string {
  let output = '"';
  let chunkStart = 0;
  for (let index = 0; index < text.length; index += 1) {
    const code = text.charCodeAt(index);
    if (code >= 0xd800 && code <= 0xdfff) {
      const next = text.charCodeAt(index + 1);
      if (code > 0xdbff || !(next >= 0xdc00 && next <= 0xdfff)) {
        throw new StrictJsonError('encoding');
      }
      index += 1;
      continue;
    }
    if (code >= 0x20 && code !== QUOTE && code !== BACKSLASH) continue;
    output += text.slice(chunkStart, index);
    chunkStart = index + 1;
    if (code === QUOTE) output += '\\"';
    else if (code === BACKSLASH) output += '\\\\';
    else if (code === 0x0a) output += '\\n';
    else if (code === 0x0d) output += '\\r';
    else if (code === 0x09) output += '\\t';
    else output += `\\u00${HEX.charAt(code >> 4)}${HEX.charAt(code & 0x0f)}`;
  }
  return `${output}${text.slice(chunkStart)}"`;
}

function numberLexeme(number: StrictJsonNumber): string {
  const { lexeme } = number;
  if (typeof lexeme !== 'string' || !NUMBER_LEXEME.test(lexeme)) {
    throw new StrictJsonError('syntax');
  }
  if (isIntegerLexeme(lexeme)) {
    const digits = lexeme.startsWith('-') ? lexeme.length - 1 : lexeme.length;
    if (digits > MAX_INTEGER_DIGITS) throw new StrictJsonError('integerTooLong');
  } else if (!Number.isFinite(Number(lexeme))) {
    throw new StrictJsonError('nonFinite');
  }
  return lexeme;
}

type WriteWork =
  | { readonly kind: 'raw'; readonly raw: string }
  | { readonly kind: 'value'; readonly value: StrictJsonValue };

interface CanonicalJsonOptions {
  readonly number: (value: StrictJsonNumber) => string;
  readonly accountWork?: ((steps: number) => void) | undefined;
}

export function serializeStrictJson(
  value: StrictJsonValue,
  canonical?: CanonicalJsonOptions,
): string {
  const quote = canonical === undefined ? quoteString : (text: string) => JSON.stringify(text);
  const accountWork = canonical?.accountWork;
  const output: string[] = [];
  const pending: WriteWork[] = [{ kind: 'value', value }];
  for (let work = pending.pop(); work !== undefined; work = pending.pop()) {
    if (work.kind === 'raw') {
      output.push(work.raw);
      continue;
    }
    const current = work.value;
    accountWork?.(1);
    if (current === null) {
      output.push('null');
    } else if (typeof current === 'boolean') {
      output.push(current ? 'true' : 'false');
    } else if (typeof current === 'string') {
      accountWork?.(Math.ceil(current.length / 16));
      output.push(quote(current));
    } else if (isStrictJsonArray(current)) {
      const items = current;
      output.push('[');
      pending.push({ kind: 'raw', raw: ']' });
      for (let index = items.length - 1; index >= 0; index -= 1) {
        pending.push({ kind: 'value', value: items[index] as StrictJsonValue });
        if (index > 0) pending.push({ kind: 'raw', raw: ',' });
      }
    } else if (isStrictJsonNumber(current)) {
      output.push(canonical === undefined ? numberLexeme(current) : canonical.number(current));
    } else if (isStrictJsonObject(current)) {
      const entries = Array.from(current.entries);
      if (canonical !== undefined) {
        accountWork?.(entries.length);
        entries.sort(([left], [right]) => (left < right ? -1 : left > right ? 1 : 0));
      }
      output.push('{');
      pending.push({ kind: 'raw', raw: '}' });
      for (let index = entries.length - 1; index >= 0; index -= 1) {
        const [key, item] = entries[index] as [string, StrictJsonValue];
        pending.push({ kind: 'value', value: item });
        pending.push({ kind: 'raw', raw: `${quote(key)}:` });
        if (index > 0) pending.push({ kind: 'raw', raw: ',' });
      }
    } else {
      throw new StrictJsonError('unsupported');
    }
  }
  return output.join('');
}

interface SnapshotFrame {
  readonly source: object;
  readonly children: readonly (readonly [string, unknown])[];
  readonly items: StrictJsonValue[] | null;
  readonly entries: Map<string, StrictJsonValue> | null;
  index: number;
}

function snapshotScalar(value: unknown): StrictJsonValue | undefined {
  switch (typeof value) {
    case 'boolean':
      return value;
    case 'string':
      if (hasLoneSurrogate(value)) throw new StrictJsonError('encoding');
      return value;
    case 'number': {
      if (!Number.isFinite(value)) throw new StrictJsonError('nonFinite');
      const lexeme = String(value);
      return makeNumber(lexeme, isIntegerLexeme(lexeme), value);
    }
    case 'object':
      return value === null ? null : undefined;
    default:
      throw new StrictJsonError('unsupported');
  }
}

function dataValue(source: object, key: string): unknown {
  const descriptor = Object.getOwnPropertyDescriptor(source, key);
  if (descriptor === undefined || !Object.hasOwn(descriptor, 'value')) {
    throw new StrictJsonError('unsupported');
  }
  return descriptor.value;
}

function openSnapshot(source: object): SnapshotFrame {
  if (Array.isArray(source)) {
    const children: (readonly [string, unknown])[] = [];
    for (let index = 0; index < source.length; index += 1) {
      children.push(['', dataValue(source, String(index))]);
    }
    return { source, children, items: [], entries: null, index: 0 };
  }
  const children: (readonly [string, unknown])[] = [];
  if (source instanceof Map) {
    for (const [key, item] of source as Map<unknown, unknown>) {
      if (typeof key !== 'string') throw new StrictJsonError('unsupported');
      children.push([key, item]);
    }
  } else {
    if (!isPlainRecord(source)) throw new StrictJsonError('unsupported');
    for (const key of Object.keys(source)) children.push([key, dataValue(source, key)]);
  }
  return { source, children, items: null, entries: new Map(), index: 0 };
}

function finishSnapshot(frame: SnapshotFrame): StrictJsonValue {
  return frame.entries === null ? (frame.items ?? []) : { kind: 'object', entries: frame.entries };
}

export function snapshotCallerJsonValue(
  value: unknown,
  maxDepth: number = MAX_JSON_DEPTH,
): StrictJsonValue {
  const root = snapshotScalar(value);
  if (root !== undefined) return root;
  if (maxDepth < 1) throw new StrictJsonError('depth');
  const active = new Set<object>([value as object]);
  const frames: SnapshotFrame[] = [openSnapshot(value as object)];
  let result: StrictJsonValue = null;
  for (let frame = frames.at(-1); frame !== undefined; frame = frames.at(-1)) {
    const child = frame.children[frame.index];
    if (child === undefined) {
      frames.pop();
      active.delete(frame.source);
      result = finishSnapshot(frame);
      const parent = frames.at(-1);
      if (parent !== undefined) attach(parent, result);
      continue;
    }
    frame.index += 1;
    const [key, item] = child;
    if (frame.entries !== null) {
      if (hasLoneSurrogate(key)) throw new StrictJsonError('encoding');
      if (frame.entries.has(key)) throw new StrictJsonError('duplicateKey');
    }
    const scalar = snapshotScalar(item);
    if (scalar !== undefined) {
      attachEntry(frame, key, scalar);
      continue;
    }
    const container = item as object;
    if (active.has(container)) throw new StrictJsonError('cycle');
    if (frames.length >= maxDepth) throw new StrictJsonError('depth');
    active.add(container);
    frames.push(openSnapshot(container));
  }
  return result;
}

function attach(parent: SnapshotFrame, value: StrictJsonValue): void {
  const child = parent.children[parent.index - 1];
  attachEntry(parent, child?.[0] ?? '', value);
}

function attachEntry(frame: SnapshotFrame, key: string, value: StrictJsonValue): void {
  if (frame.entries === null) frame.items?.push(value);
  else frame.entries.set(key, value);
}

type MutableJsonObject = Record<string, JSONValue>;

function assignKey(target: MutableJsonObject, key: string, value: JSONValue): void {
  if (key === '__proto__') {
    Object.defineProperty(target, key, {
      value,
      writable: true,
      enumerable: true,
      configurable: true,
    });
  } else {
    target[key] = value;
  }
}

type PlainWork =
  | { readonly source: StrictJsonObject; readonly target: MutableJsonObject }
  | { readonly source: readonly StrictJsonValue[]; readonly target: JSONValue[] };

function plainChild(value: StrictJsonValue, pending: PlainWork[]): JSONValue {
  if (typeof value === 'string') return copyString(value);
  if (value === null || typeof value !== 'object') return value;
  if (isStrictJsonArray(value)) {
    const target: JSONValue[] = [];
    pending.push({ source: value, target });
    return target;
  }
  if (isStrictJsonNumber(value)) {
    if (!Number.isFinite(value.value)) throw new StrictJsonError('nonFinite');
    return value.value;
  }
  if (isStrictJsonObject(value)) {
    const target: MutableJsonObject = {};
    pending.push({ source: value, target });
    return target;
  }
  throw new StrictJsonError('unsupported');
}

export function strictJsonToPlainObject(obj: StrictJsonObject): JSONObject {
  const root: MutableJsonObject = {};
  const pending: PlainWork[] = [{ source: obj, target: root }];
  for (let work = pending.pop(); work !== undefined; work = pending.pop()) {
    if (Array.isArray(work.target)) {
      const target = work.target;
      for (const item of work.source as readonly StrictJsonValue[]) {
        target.push(plainChild(item, pending));
      }
    } else {
      const target = work.target as MutableJsonObject;
      for (const [key, item] of (work.source as StrictJsonObject).entries) {
        assignKey(target, copyString(key), plainChild(item, pending));
      }
    }
  }
  return root;
}
