import { ExactDecimal } from '../decimal.js';
import {
  isStrictJsonArray,
  isStrictJsonNumber,
  isStrictJsonObject,
  type StrictJsonObject,
  type StrictJsonValue,
} from '../json.js';
import type { ValidationBudget } from '../regex/budget.js';
import { compileRegex, type RegexEngine } from '../regex/engine.js';
import { invalidSchema, subresourceBase, type SchemaRegistry } from './registry.js';
import { countCodePoints, decimalOf, schemaValueKey, schemaValuesEqual } from './values.js';

type DecimalComparison = (actual: ExactDecimal, limit: ExactDecimal) => boolean;

export class SchemaAnnotations {
  readonly properties = new Set<string>();
  allItems = false;
  prefixItems = 0;
  readonly items = new Set<number>();

  merge(other: SchemaAnnotations): void {
    for (const name of other.properties) this.properties.add(name);
    this.allItems = this.allItems || other.allItems;
    this.prefixItems = Math.max(this.prefixItems, other.prefixItems);
    for (const index of other.items) this.items.add(index);
  }

  evaluatedItem(index: number): boolean {
    return this.allItems || index < this.prefixItems || this.items.has(index);
  }
}

class SchemaContext {
  constructor(
    readonly base: string,
    readonly scope: readonly string[],
  ) {}

  entering(schema: StrictJsonValue): SchemaContext {
    return new SchemaContext(subresourceBase(schema, this.base), this.scope);
  }
}

interface KeywordFrame {
  readonly instance: StrictJsonValue;
  readonly schema: StrictJsonObject;
  readonly context: SchemaContext;
  readonly collect: boolean;
  readonly patternedProperties: Set<string> | null;
}

type KeywordRule = (
  evaluator: SchemaEvaluator,
  frame: KeywordFrame,
  value: StrictJsonValue,
  annotations: SchemaAnnotations,
) => boolean;

export class RegexCache {
  readonly #compiled: Map<string, RegexEngine>;

  constructor(compiled: ReadonlyMap<string, RegexEngine> = new Map()) {
    this.#compiled = new Map(compiled);
  }

  get compiled(): ReadonlyMap<string, RegexEngine> {
    return this.#compiled;
  }

  regex(pattern: string): RegexEngine {
    const cached = this.#compiled.get(pattern);
    if (cached !== undefined) return cached;
    let regex: RegexEngine;
    try {
      regex = compileRegex(pattern);
    } catch {
      throw invalidSchema();
    }
    this.#compiled.set(pattern, regex);
    return regex;
  }

  compiles(pattern: string): boolean {
    try {
      this.regex(pattern);
      return true;
    } catch {
      return false;
    }
  }
}

function schemaDecimal(value: StrictJsonValue): ExactDecimal {
  const decimal = isStrictJsonNumber(value) ? decimalOf(value) : null;
  if (decimal === null) throw invalidSchema();
  return decimal;
}

function schemaArray(value: StrictJsonValue): readonly StrictJsonValue[] {
  if (!isStrictJsonArray(value)) throw invalidSchema();
  return value;
}

function schemaObject(value: StrictJsonValue): StrictJsonObject {
  if (!isStrictJsonObject(value)) throw invalidSchema();
  return value;
}

function schemaStrings(value: StrictJsonValue): string[] {
  return schemaArray(value).map((item) => {
    if (typeof item !== 'string') throw invalidSchema();
    return item;
  });
}

function integer(value: number): ExactDecimal {
  return ExactDecimal.fromInteger(value);
}

const SCHEMA_TYPES: ReadonlySet<string> = new Set([
  'null',
  'boolean',
  'object',
  'array',
  'string',
  'number',
  'integer',
]);

function hasSchemaType(instance: StrictJsonValue, name: string): boolean {
  switch (name) {
    case 'null':
      return instance === null;
    case 'boolean':
      return typeof instance === 'boolean';
    case 'string':
      return typeof instance === 'string';
    case 'object':
      return isStrictJsonObject(instance);
    case 'array':
      return isStrictJsonArray(instance);
    case 'number':
      return isStrictJsonNumber(instance);
    default:
      return isStrictJsonNumber(instance) && (decimalOf(instance)?.isInteger() ?? false);
  }
}

export interface SchemaEvaluatorOptions {
  readonly registry: SchemaRegistry;
  readonly budget: ValidationBudget;
  readonly regexes: RegexCache;
  readonly maxDepth: number;
  readonly assertsRegexFormat?: boolean | undefined;
}

const BUDGET_INTERVAL = 64;

export class SchemaEvaluator {
  readonly registry: SchemaRegistry;
  readonly budget: ValidationBudget;
  readonly regexes: RegexCache;
  readonly assertsRegexFormat: boolean;
  readonly #maxDepth: number;
  #depth = 0;
  #workSinceCheck = 0;

  constructor(options: SchemaEvaluatorOptions) {
    this.registry = options.registry;
    this.budget = options.budget;
    this.regexes = options.regexes;
    this.#maxDepth = options.maxDepth;
    this.assertsRegexFormat = options.assertsRegexFormat ?? false;
  }

  isValid(instance: StrictJsonValue, schema: StrictJsonValue, base: string): boolean {
    this.budget.check();
    const valid = this.evaluate(instance, schema, new SchemaContext(base, []), false) !== null;
    this.budget.check();
    return valid;
  }

  work(steps = 1): void {
    this.budget.record(steps);
    this.#workSinceCheck += steps;
    if (this.#workSinceCheck >= BUDGET_INTERVAL) {
      this.#workSinceCheck = 0;
      this.budget.check();
    }
  }

  evaluate(
    instance: StrictJsonValue,
    schema: StrictJsonValue,
    context: SchemaContext,
    collect: boolean,
  ): SchemaAnnotations | null {
    this.work();
    if (typeof schema === 'boolean') return schema ? new SchemaAnnotations() : null;
    if (!isStrictJsonObject(schema)) throw invalidSchema();
    this.#depth += 1;
    try {
      if (this.#depth > this.#maxDepth) throw invalidSchema();
      return this.#evaluateObject(instance, schema, context, collect);
    } finally {
      this.#depth -= 1;
    }
  }

  descend(
    instance: StrictJsonValue,
    schema: StrictJsonValue,
    frame: KeywordFrame,
    collect = false,
  ): SchemaAnnotations | null {
    return this.evaluate(instance, schema, frame.context.entering(schema), collect);
  }

  follow(
    reference: StrictJsonValue,
    frame: KeywordFrame,
    annotations: SchemaAnnotations,
    isDynamic: boolean,
  ): boolean {
    if (typeof reference !== 'string') throw invalidSchema();
    const resolved = this.registry.lookup(
      reference,
      frame.context.base,
      frame.context.scope,
      isDynamic,
    );
    const context = new SchemaContext(resolved.base, resolved.scope);
    const result = this.evaluate(frame.instance, resolved.contents, context, frame.collect);
    if (result === null) return false;
    annotations.merge(result);
    return true;
  }

  #evaluateObject(
    instance: StrictJsonValue,
    schema: StrictJsonObject,
    context: SchemaContext,
    collect: boolean,
  ): SchemaAnnotations | null {
    const unevaluatedItems = schema.entries.get('unevaluatedItems');
    const unevaluatedProperties = schema.entries.get('unevaluatedProperties');
    const needsAnnotations =
      collect || unevaluatedItems !== undefined || unevaluatedProperties !== undefined;
    const additionalProperties = schema.entries.get('additionalProperties');
    const frame: KeywordFrame = {
      instance,
      schema,
      context,
      collect: needsAnnotations,
      patternedProperties:
        additionalProperties !== undefined && schema.entries.has('patternProperties')
          ? new Set()
          : null,
    };
    const annotations = new SchemaAnnotations();
    for (const [key, value] of schema.entries) {
      this.work();
      const rule = KEYWORD_RULES.get(key);
      if (rule !== undefined && !rule(this, frame, value, annotations)) return null;
    }
    if (
      additionalProperties !== undefined &&
      !this.applyAdditionalProperties(frame, additionalProperties, annotations)
    ) {
      return null;
    }
    if (
      unevaluatedItems !== undefined &&
      !this.applyUnevaluatedItems(frame, unevaluatedItems, annotations)
    ) {
      return null;
    }
    if (
      unevaluatedProperties !== undefined &&
      !this.applyUnevaluatedProperties(frame, unevaluatedProperties, annotations)
    ) {
      return null;
    }
    return annotations;
  }

  applyType(frame: KeywordFrame, value: StrictJsonValue): boolean {
    const names = typeof value === 'string' ? [value] : schemaStrings(value);
    for (const name of names) {
      if (!SCHEMA_TYPES.has(name)) throw invalidSchema();
    }
    return names.some((name) => hasSchemaType(frame.instance, name));
  }

  applyEnum(frame: KeywordFrame, value: StrictJsonValue): boolean {
    return schemaArray(value).some((item) => this.valuesEqual(item, frame.instance));
  }

  valuesEqual(left: StrictJsonValue, right: StrictJsonValue): boolean {
    return schemaValuesEqual(left, right, this.budget);
  }

  applyNumber(frame: KeywordFrame, value: StrictJsonValue, holds: DecimalComparison): boolean {
    if (!isStrictJsonNumber(frame.instance)) return true;
    const actual = decimalOf(frame.instance);
    if (actual === null) throw invalidSchema();
    return holds(actual, schemaDecimal(value));
  }

  applyLength(frame: KeywordFrame, value: StrictJsonValue, holds: DecimalComparison): boolean {
    if (typeof frame.instance !== 'string') return true;
    this.work(frame.instance.length);
    return holds(integer(countCodePoints(frame.instance)), schemaDecimal(value));
  }

  applyPattern(frame: KeywordFrame, value: StrictJsonValue): boolean {
    if (typeof frame.instance !== 'string') return true;
    if (typeof value !== 'string') throw invalidSchema();
    return this.regexes.regex(value).search(frame.instance, this.budget);
  }

  applyFormat(frame: KeywordFrame, value: StrictJsonValue): boolean {
    if (!this.assertsRegexFormat || value !== 'regex' || typeof frame.instance !== 'string') {
      return true;
    }
    return this.regexes.compiles(frame.instance);
  }

  applyItemCount(frame: KeywordFrame, value: StrictJsonValue, holds: DecimalComparison): boolean {
    if (!isStrictJsonArray(frame.instance)) return true;
    return holds(integer(frame.instance.length), schemaDecimal(value));
  }

  applyPropertyCount(
    frame: KeywordFrame,
    value: StrictJsonValue,
    holds: DecimalComparison,
  ): boolean {
    if (!isStrictJsonObject(frame.instance)) return true;
    return holds(integer(frame.instance.entries.size), schemaDecimal(value));
  }

  applyUniqueItems(frame: KeywordFrame, value: StrictJsonValue): boolean {
    const items = frame.instance;
    if (value !== true || !isStrictJsonArray(items)) return true;
    const seen = new Set<string>();
    const accountWork = (steps: number): void => this.work(steps);
    for (const item of items) {
      const key = schemaValueKey(item, accountWork);
      if (seen.has(key)) return false;
      seen.add(key);
    }
    return true;
  }

  applyPrefixItems(
    frame: KeywordFrame,
    value: StrictJsonValue,
    annotations: SchemaAnnotations,
  ): boolean {
    const items = frame.instance;
    if (!isStrictJsonArray(items)) return true;
    const schemas = schemaArray(value);
    for (const [index, schema] of schemas.entries()) {
      const item = items[index];
      if (item === undefined) break;
      if (this.descend(item, schema, frame) === null) return false;
    }
    annotations.prefixItems = Math.max(annotations.prefixItems, schemas.length);
    return true;
  }

  applyItems(frame: KeywordFrame, value: StrictJsonValue, annotations: SchemaAnnotations): boolean {
    const items = frame.instance;
    if (!isStrictJsonArray(items)) return true;
    const prefixItems = frame.schema.entries.get('prefixItems');
    const prefix = prefixItems === undefined ? 0 : schemaArray(prefixItems).length;
    for (const item of items.slice(prefix)) {
      if (this.descend(item, value, frame) === null) return false;
    }
    annotations.allItems = true;
    return true;
  }

  applyContains(
    frame: KeywordFrame,
    value: StrictJsonValue,
    annotations: SchemaAnnotations,
  ): boolean {
    const items = frame.instance;
    if (!isStrictJsonArray(items)) return true;
    const minContains = frame.schema.entries.get('minContains');
    const maxContains = frame.schema.entries.get('maxContains');
    const minimum = minContains === undefined ? integer(1) : schemaDecimal(minContains);
    const maximum = maxContains === undefined ? integer(items.length) : schemaDecimal(maxContains);
    let matches = 0;
    for (const [index, item] of items.entries()) {
      if (this.descend(item, value, frame) === null) continue;
      matches += 1;
      annotations.items.add(index);
      if (integer(matches).compare(maximum) > 0) return false;
    }
    return integer(matches).compare(minimum) >= 0;
  }

  applyProperties(
    frame: KeywordFrame,
    value: StrictJsonValue,
    annotations: SchemaAnnotations,
  ): boolean {
    const object = frame.instance;
    if (!isStrictJsonObject(object)) return true;
    for (const [key, schema] of schemaObject(value).entries) {
      this.work();
      const member = object.entries.get(key);
      if (member === undefined) continue;
      if (this.descend(member, schema, frame) === null) return false;
      annotations.properties.add(key);
    }
    return true;
  }

  applyPatternProperties(
    frame: KeywordFrame,
    value: StrictJsonValue,
    annotations: SchemaAnnotations,
  ): boolean {
    const object = frame.instance;
    if (!isStrictJsonObject(object)) return true;
    for (const [pattern, schema] of schemaObject(value).entries) {
      const regex = this.regexes.regex(pattern);
      for (const [key, member] of object.entries) {
        if (!regex.search(key, this.budget)) continue;
        if (this.descend(member, schema, frame) === null) return false;
        annotations.properties.add(key);
        frame.patternedProperties?.add(key);
      }
    }
    return true;
  }

  applyAdditionalProperties(
    frame: KeywordFrame,
    value: StrictJsonValue,
    annotations: SchemaAnnotations,
  ): boolean {
    const object = frame.instance;
    if (!isStrictJsonObject(object)) return true;
    const properties = frame.schema.entries.get('properties');
    const named = properties === undefined ? null : schemaObject(properties);
    for (const [key, member] of object.entries) {
      this.work();
      if (named?.entries.has(key) === true) continue;
      if (frame.patternedProperties?.has(key) === true) continue;
      if (this.descend(member, value, frame) === null) return false;
      annotations.properties.add(key);
    }
    return true;
  }

  applyPropertyNames(frame: KeywordFrame, value: StrictJsonValue): boolean {
    const object = frame.instance;
    if (!isStrictJsonObject(object)) return true;
    for (const key of object.entries.keys()) {
      if (this.descend(key, value, frame) === null) return false;
    }
    return true;
  }

  applyRequired(frame: KeywordFrame, value: StrictJsonValue): boolean {
    const object = frame.instance;
    if (!isStrictJsonObject(object)) return true;
    this.work(schemaArray(value).length);
    return schemaStrings(value).every((name) => object.entries.has(name));
  }

  applyDependentRequired(frame: KeywordFrame, value: StrictJsonValue): boolean {
    const object = frame.instance;
    if (!isStrictJsonObject(object)) return true;
    for (const [key, names] of schemaObject(value).entries) {
      this.work();
      if (!object.entries.has(key)) continue;
      this.work(schemaArray(names).length);
      if (!schemaStrings(names).every((name) => object.entries.has(name))) return false;
    }
    return true;
  }

  applyDependentSchemas(
    frame: KeywordFrame,
    value: StrictJsonValue,
    annotations: SchemaAnnotations,
  ): boolean {
    const object = frame.instance;
    if (!isStrictJsonObject(object)) return true;
    for (const [key, schema] of schemaObject(value).entries) {
      if (!object.entries.has(key)) continue;
      const result = this.descend(frame.instance, schema, frame, frame.collect);
      if (result === null) return false;
      annotations.merge(result);
    }
    return true;
  }

  applyAllOf(frame: KeywordFrame, value: StrictJsonValue, annotations: SchemaAnnotations): boolean {
    for (const schema of schemaArray(value)) {
      const result = this.descend(frame.instance, schema, frame, frame.collect);
      if (result === null) return false;
      annotations.merge(result);
    }
    return true;
  }

  applyAnyOf(frame: KeywordFrame, value: StrictJsonValue, annotations: SchemaAnnotations): boolean {
    let matched = false;
    for (const schema of schemaArray(value)) {
      const result = this.descend(frame.instance, schema, frame, frame.collect);
      if (result === null) continue;
      matched = true;
      annotations.merge(result);
      if (!frame.collect) break;
    }
    return matched;
  }

  applyOneOf(frame: KeywordFrame, value: StrictJsonValue, annotations: SchemaAnnotations): boolean {
    let match: SchemaAnnotations | null = null;
    for (const schema of schemaArray(value)) {
      const result = this.descend(frame.instance, schema, frame, frame.collect);
      if (result === null) continue;
      if (match !== null) return false;
      match = result;
    }
    if (match === null) return false;
    annotations.merge(match);
    return true;
  }

  applyNot(frame: KeywordFrame, value: StrictJsonValue): boolean {
    return this.descend(frame.instance, value, frame) === null;
  }

  applyIf(frame: KeywordFrame, value: StrictJsonValue, annotations: SchemaAnnotations): boolean {
    let branch: StrictJsonValue | undefined;
    const condition = this.descend(frame.instance, value, frame, frame.collect);
    if (condition !== null) {
      annotations.merge(condition);
      branch = frame.schema.entries.get('then');
    } else {
      branch = frame.schema.entries.get('else');
    }
    if (branch === undefined) return true;
    const result = this.descend(frame.instance, branch, frame, frame.collect);
    if (result === null) return false;
    annotations.merge(result);
    return true;
  }

  applyUnevaluatedItems(
    frame: KeywordFrame,
    value: StrictJsonValue,
    annotations: SchemaAnnotations,
  ): boolean {
    const items = frame.instance;
    if (!isStrictJsonArray(items)) return true;
    for (const [index, item] of items.entries()) {
      if (annotations.evaluatedItem(index)) continue;
      if (this.descend(item, value, frame) === null) return false;
    }
    annotations.allItems = true;
    return true;
  }

  applyUnevaluatedProperties(
    frame: KeywordFrame,
    value: StrictJsonValue,
    annotations: SchemaAnnotations,
  ): boolean {
    const object = frame.instance;
    if (!isStrictJsonObject(object)) return true;
    for (const [key, member] of object.entries) {
      if (annotations.properties.has(key)) continue;
      if (this.descend(member, value, frame) === null) return false;
    }
    for (const key of object.entries.keys()) annotations.properties.add(key);
    return true;
  }
}

const KEYWORD_RULES: ReadonlyMap<string, KeywordRule> = new Map<string, KeywordRule>([
  ['$ref', (e, f, v, a) => e.follow(v, f, a, false)],
  ['$dynamicRef', (e, f, v, a) => e.follow(v, f, a, true)],
  ['type', (e, f, v) => e.applyType(f, v)],
  ['enum', (e, f, v) => e.applyEnum(f, v)],
  ['const', (e, f, v) => e.valuesEqual(f.instance, v)],
  ['multipleOf', (e, f, v) => e.applyNumber(f, v, (x, y) => x.isMultipleOf(y))],
  ['minimum', (e, f, v) => e.applyNumber(f, v, (x, y) => x.compare(y) >= 0)],
  ['maximum', (e, f, v) => e.applyNumber(f, v, (x, y) => x.compare(y) <= 0)],
  ['exclusiveMinimum', (e, f, v) => e.applyNumber(f, v, (x, y) => x.compare(y) > 0)],
  ['exclusiveMaximum', (e, f, v) => e.applyNumber(f, v, (x, y) => x.compare(y) < 0)],
  ['minLength', (e, f, v) => e.applyLength(f, v, (x, y) => x.compare(y) >= 0)],
  ['maxLength', (e, f, v) => e.applyLength(f, v, (x, y) => x.compare(y) <= 0)],
  ['pattern', (e, f, v) => e.applyPattern(f, v)],
  ['format', (e, f, v) => e.applyFormat(f, v)],
  ['minItems', (e, f, v) => e.applyItemCount(f, v, (x, y) => x.compare(y) >= 0)],
  ['maxItems', (e, f, v) => e.applyItemCount(f, v, (x, y) => x.compare(y) <= 0)],
  ['uniqueItems', (e, f, v) => e.applyUniqueItems(f, v)],
  ['prefixItems', (e, f, v, a) => e.applyPrefixItems(f, v, a)],
  ['items', (e, f, v, a) => e.applyItems(f, v, a)],
  ['contains', (e, f, v, a) => e.applyContains(f, v, a)],
  ['properties', (e, f, v, a) => e.applyProperties(f, v, a)],
  ['patternProperties', (e, f, v, a) => e.applyPatternProperties(f, v, a)],
  ['propertyNames', (e, f, v) => e.applyPropertyNames(f, v)],
  ['required', (e, f, v) => e.applyRequired(f, v)],
  ['minProperties', (e, f, v) => e.applyPropertyCount(f, v, (x, y) => x.compare(y) >= 0)],
  ['maxProperties', (e, f, v) => e.applyPropertyCount(f, v, (x, y) => x.compare(y) <= 0)],
  ['dependentRequired', (e, f, v) => e.applyDependentRequired(f, v)],
  ['dependentSchemas', (e, f, v, a) => e.applyDependentSchemas(f, v, a)],
  ['allOf', (e, f, v, a) => e.applyAllOf(f, v, a)],
  ['anyOf', (e, f, v, a) => e.applyAnyOf(f, v, a)],
  ['oneOf', (e, f, v, a) => e.applyOneOf(f, v, a)],
  ['not', (e, f, v) => e.applyNot(f, v)],
  ['if', (e, f, v, a) => e.applyIf(f, v, a)],
]);
