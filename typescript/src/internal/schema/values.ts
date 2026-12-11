import { ExactDecimal } from '../decimal.js';
import {
  isStrictJsonArray,
  isStrictJsonNumber,
  isStrictJsonObject,
  MAX_INTEGER_DIGITS,
  type StrictJsonNumber,
  type StrictJsonValue,
} from '../json.js';

const NUMBER_LEXEME = /^-?(?:0|[1-9][0-9]*)(?:\.[0-9]+)?(?:[eE][+-]?[0-9]+)?$/;
const MAX_SCHEMA_HASH_DEPTH = 6;

export function decimalOf(number: StrictJsonNumber): ExactDecimal | null {
  try {
    return ExactDecimal.fromJsonNumber(number);
  } catch {
    return null;
  }
}

export function countCodePoints(text: string): number {
  let count = 0;
  for (let index = 0; index < text.length; index += 1) {
    const unit = text.charCodeAt(index);
    if (unit >= 0xd800 && unit <= 0xdbff && index + 1 < text.length) {
      const next = text.charCodeAt(index + 1);
      if (next >= 0xdc00 && next <= 0xdfff) index += 1;
    }
    count += 1;
  }
  return count;
}

function numbersEqual(left: StrictJsonNumber, right: StrictJsonNumber): boolean {
  const leftDecimal = decimalOf(left);
  const rightDecimal = decimalOf(right);
  return leftDecimal !== null && rightDecimal !== null && leftDecimal.equals(rightDecimal);
}

export function schemaValuesEqual(left: StrictJsonValue, right: StrictJsonValue): boolean {
  const pending: [StrictJsonValue, StrictJsonValue][] = [[left, right]];
  for (let pair = pending.pop(); pair !== undefined; pair = pending.pop()) {
    const [a, b] = pair;
    if (a === null || typeof a !== 'object' || b === null || typeof b !== 'object') {
      if (a !== b) return false;
    } else if (isStrictJsonArray(a)) {
      if (!isStrictJsonArray(b) || a.length !== b.length) return false;
      for (const [index, item] of a.entries()) pending.push([item, b[index] ?? null]);
    } else if (isStrictJsonArray(b)) {
      return false;
    } else if (a.kind === 'number') {
      if (b.kind !== 'number' || !numbersEqual(a, b)) return false;
    } else {
      if (b.kind !== 'object' || a.entries.size !== b.entries.size) return false;
      for (const [key, value] of a.entries) {
        const other = b.entries.get(key);
        if (other === undefined) return false;
        pending.push([value, other]);
      }
    }
  }
  return true;
}

function mix(hash: number, value: number): number {
  return Math.imul(hash ^ value, 0x01000193) >>> 0;
}

function mixString(hash: number, text: string): number {
  let result = mix(hash, text.length);
  for (let index = 0; index < text.length; index += 1) {
    result = mix(result, text.charCodeAt(index));
  }
  return result;
}

const HASH_SEED = 0x811c9dc5;

function combineSchemaHash(value: StrictJsonValue, hash: number, depth: number): number {
  // Agrees with schemaValuesEqual; below the depth cap only the container shape is hashed.
  if (value === null) return mix(hash, 0);
  if (typeof value === 'boolean') return mix(mix(hash, 1), value ? 1 : 0);
  if (typeof value === 'string') return mixString(mix(hash, 3), value);
  if (isStrictJsonArray(value)) {
    let result = mix(mix(hash, 4), value.length);
    if (depth < MAX_SCHEMA_HASH_DEPTH) {
      for (const item of value) result = combineSchemaHash(item, result, depth + 1);
    }
    return result;
  }
  if (value.kind === 'number') {
    return mixString(mix(hash, 2), decimalOf(value)?.hashKey() ?? '');
  }
  let sum = 0;
  for (const [key, member] of value.entries) {
    let entry = mixString(HASH_SEED, key);
    if (depth < MAX_SCHEMA_HASH_DEPTH) entry = combineSchemaHash(member, entry, depth + 1);
    sum = (sum + entry) >>> 0;
  }
  return mix(mix(mix(hash, 5), value.entries.size), sum);
}

export function shallowSchemaHash(value: StrictJsonValue): number {
  return combineSchemaHash(value, HASH_SEED, 0);
}

function isTruthy(value: StrictJsonValue): boolean {
  if (value === null) return false;
  if (typeof value === 'boolean') return value;
  if (typeof value === 'string') return value.length > 0;
  if (isStrictJsonArray(value)) return value.length > 0;
  if (value.kind === 'number') {
    const decimal = decimalOf(value);
    return decimal === null ? value.value !== 0 : !decimal.isZero;
  }
  return value.entries.size > 0;
}

export function mentionsRegex(root: StrictJsonValue): boolean {
  const pending: StrictJsonValue[] = [root];
  for (let value = pending.pop(); value !== undefined; value = pending.pop()) {
    if (isStrictJsonObject(value)) {
      const patternProperties = value.entries.get('patternProperties');
      if (
        typeof value.entries.get('pattern') === 'string' ||
        (patternProperties !== undefined && isTruthy(patternProperties))
      ) {
        return true;
      }
      for (const member of value.entries.values()) pending.push(member);
    } else if (isStrictJsonArray(value)) {
      for (const item of value) pending.push(item);
    }
  }
  return false;
}

function isExactNumber(number: StrictJsonNumber): boolean {
  if (!NUMBER_LEXEME.test(number.lexeme)) return false;
  if (number.isInteger) {
    const digits = number.lexeme.startsWith('-') ? number.lexeme.length - 1 : number.lexeme.length;
    return digits <= MAX_INTEGER_DIGITS;
  }
  return decimalOf(number) !== null;
}

export function hasExactNumbers(root: StrictJsonValue): boolean {
  const pending: StrictJsonValue[] = [root];
  for (let value = pending.pop(); value !== undefined; value = pending.pop()) {
    if (isStrictJsonNumber(value)) {
      if (!isExactNumber(value)) return false;
    } else if (isStrictJsonObject(value)) {
      for (const member of value.entries.values()) pending.push(member);
    } else if (isStrictJsonArray(value)) {
      for (const item of value) pending.push(item);
    }
  }
  return true;
}
