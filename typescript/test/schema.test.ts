import { describe, expect, it } from 'vitest';
import type { JSONObject } from '../src/contracts.js';
import { CamlockError, ErrorCode } from '../src/errors.js';
import { serializeStrictJson } from '../src/internal/json.js';
import {
  BatchSchemaValidator,
  prepareSchema,
  STANDARD_LIMITS,
  validateStructuredOutput,
  type PreparedSchema,
  type ValidationLimits,
} from '../src/internal/schema/index.js';
import { resolveURI, removeDotSegments, splitFragment } from '../src/internal/schema/uri.js';

function failure(action: () => unknown): CamlockError {
  try {
    action();
  } catch (error) {
    if (error instanceof CamlockError) return error;
    throw error;
  }
  throw new Error('expected a CamlockError');
}

async function asyncFailure(action: () => Promise<unknown>): Promise<CamlockError> {
  try {
    await action();
  } catch (error) {
    if (error instanceof CamlockError) return error;
    throw error;
  }
  throw new Error('expected a CamlockError');
}

function outcome(schema: unknown, text: string, limits?: ValidationLimits): string {
  try {
    validateStructuredOutput(text, prepareSchema(schema, limits), 200, undefined, limits);
    return 'valid';
  } catch (error) {
    if (error instanceof CamlockError) return error.code;
    throw error;
  }
}

function prepareError(schema: unknown): string {
  return failure(() => prepareSchema(schema)).code;
}

function frozenClock(): { limits: ValidationLimits; advance(ms: number): void } {
  let time = 0;
  return {
    limits: { ...STANDARD_LIMITS, maxSteps: 20_000, now: () => time },
    advance(ms: number) {
      time += ms;
    },
  };
}

const closed = {
  type: 'object',
  properties: { a: { type: 'string' } },
  additionalProperties: false,
};
const catastrophic = { type: 'object', properties: { v: { type: 'string', pattern: '^(a+)+$' } } };
const slowText = JSON.stringify({ v: `${'a'.repeat(32)}!` });
const recursive = {
  type: 'object',
  $ref: '#/$defs/node',
  $defs: {
    node: {
      type: 'object',
      properties: { child: { $ref: '#/$defs/node' } },
      additionalProperties: false,
    },
  },
};

function nested(depth: number): string {
  return `${'{"child":'.repeat(depth)}{}${'}'.repeat(depth)}`;
}

describe('prepareSchema', () => {
  it('snapshots the schema and preserves its wire form', () => {
    const schema: Record<string, unknown> = {
      type: 'object',
      properties: { b: { type: 'number', maximum: 0.5 }, '10': {}, '2': {} },
    };
    const prepared = prepareSchema(schema);
    schema.type = 'array';
    expect(Object.isFrozen(prepared)).toBe(true);
    expect(serializeStrictJson(prepared.wire)).toBe(
      '{"type":"object","properties":{"2":{},"10":{},"b":{"type":"number","maximum":0.5}}}',
    );
    expect(prepared.usesRegex).toBe(false);
    expect(validateStructuredOutput('{"b":0.4}', prepared, 200)).toEqual({ b: 0.4 });
  });

  it('accepts Map schemas in caller key order', () => {
    const schema = new Map<string, unknown>([
      ['type', 'object'],
      ['properties', new Map([['b', { type: 'string' }]])],
    ]);
    expect(serializeStrictJson(prepareSchema(schema).wire)).toBe(
      '{"type":"object","properties":{"b":{"type":"string"}}}',
    );
  });

  it('rejects schemas that are not snapshot-safe JSON objects', () => {
    const cyclic: Record<string, unknown> = { type: 'object' };
    cyclic.properties = { self: cyclic };
    for (const schema of [
      null,
      [],
      'object',
      { type: ['object'] },
      { type: 'object', maximum: Number.NaN },
      { type: 'object', maximum: Infinity },
      { type: 'object', default: undefined },
      { type: 'object', default: new Date(0) },
      { type: 'object', title: '\ud800' },
      cyclic,
    ]) {
      expect(prepareError(schema)).toBe(ErrorCode.INVALID_SCHEMA);
    }
  });

  it('tracks regex use in referenced and nested schemas', () => {
    expect(prepareSchema(catastrophic).usesRegex).toBe(true);
    expect(
      prepareSchema({ type: 'object', patternProperties: { '^x': { type: 'string' } } }).usesRegex,
    ).toBe(true);
    expect(prepareSchema({ type: 'object', patternProperties: {} }).usesRegex).toBe(false);
  });

  it('resolves a relative resource and its anchor exactly once', () => {
    const schema = {
      $id: 'schemas/root.json',
      type: 'object',
      $defs: { name: { $id: 'nested/name.json', $dynamicAnchor: 'name', type: 'string' } },
      properties: { name: { $ref: 'nested/name.json#name' } },
    };
    expect(validateStructuredOutput('{"name":"Camlock"}', prepareSchema(schema), 200)).toEqual({
      name: 'Camlock',
    });
  });

  it('keeps static references fixed and resolves dynamic overrides in their own resource', () => {
    const schema = {
      $id: 'https://example.com/outer.json',
      type: 'object',
      $defs: {
        value: { $dynamicAnchor: 'value', $ref: '#/$defs/integer' },
        integer: { type: 'integer' },
        inner: {
          $id: 'inner.json',
          type: 'object',
          $defs: { value: { $dynamicAnchor: 'value', type: 'string' } },
          properties: { label: { $ref: '#value' }, ordinal: { $dynamicRef: '#value' } },
        },
      },
      properties: { inner: { $ref: 'inner.json' } },
    };
    expect(
      validateStructuredOutput(
        '{"inner":{"label":"first","ordinal":1}}',
        prepareSchema(schema),
        200,
      ),
    ).toEqual({ inner: { label: 'first', ordinal: 1 } });
  });

  it('rejects a padded JSON Pointer array index', () => {
    expect(prepareError({ type: 'object', allOf: [true], $ref: '#/allOf/00' })).toBe(
      ErrorCode.INVALID_SCHEMA,
    );
  });

  it('rejects invalid regexes, remote references and other dialects offline', () => {
    expect(prepareError({ type: 'object', pattern: '(?i)a' })).toBe(ErrorCode.INVALID_SCHEMA);
    expect(prepareError({ type: 'object', $ref: 'https://example.com/schema' })).toBe(
      ErrorCode.INVALID_SCHEMA,
    );
    expect(
      prepareError({ type: 'object', $schema: 'http://json-schema.org/draft-07/schema#' }),
    ).toBe(ErrorCode.INVALID_SCHEMA);
    expect(
      prepareSchema({
        type: 'object',
        $schema: 'https://json-schema.org/draft/2020-12/schema#',
      }).base,
    ).toBe('');
  });

  it('maps deeply nested schemas to invalid_schema without overflowing the stack', () => {
    let schema: Record<string, unknown> = { type: 'string' };
    for (let depth = 0; depth < 900; depth += 1) schema = { not: schema };
    expect(prepareError({ type: 'object', properties: { v: schema } })).toBe(
      ErrorCode.INVALID_SCHEMA,
    );
    let shallow: Record<string, unknown> = { type: 'string' };
    for (let depth = 0; depth < 20; depth += 1) shallow = { not: { not: shallow } };
    expect(outcome({ type: 'object', properties: { v: shallow } }, '{"v":"x"}')).toBe('valid');
  });
});

describe('stack overflow mapping', () => {
  const huge: ValidationLimits = { ...STANDARD_LIMITS, maxDepth: 1_000_000 };

  it('rejects a caller schema past the JSON snapshot depth limit', () => {
    let schema: Record<string, unknown> = { type: 'string' };
    for (let depth = 0; depth < 20_000; depth += 1) schema = { not: schema };
    const error = failure(() => prepareSchema({ type: 'object', properties: { v: schema } }, huge));
    expect(error.code).toBe(ErrorCode.INVALID_SCHEMA);
  });

  it('maps a RangeError during evaluation to invalid_schema', () => {
    let node: Record<string, unknown> = { $ref: '#/$defs/node' };
    for (let depth = 0; depth < 20; depth += 1) node = { allOf: [node] };
    const schema = {
      type: 'object',
      $ref: '#/$defs/node',
      $defs: { node: { type: 'object', properties: { child: node } } },
    };
    const prepared = prepareSchema(schema, huge);
    const error = failure(() =>
      validateStructuredOutput(nested(900), prepared, 200, undefined, huge),
    );
    expect(error.code).toBe(ErrorCode.INVALID_SCHEMA);
  });
});

it('bounds evaluation work for a non-regex schema', () => {
  const prepared = prepareSchema({ type: 'object', properties: { values: { items: true } } });
  const limits = { ...STANDARD_LIMITS, maxSteps: 25 };
  const text = JSON.stringify({ values: Array.from({ length: 60 }, (_, index) => index) });
  expect(
    failure(() => validateStructuredOutput(text, prepared, 200, undefined, limits)),
  ).toMatchObject({
    code: ErrorCode.TIMEOUT,
    statusCode: 200,
  });
});

describe('prototype-pollution safety', () => {
  it('closed objects reject inherited property names', () => {
    for (const key of ['constructor', 'toString', '__proto__', 'hasOwnProperty']) {
      expect(outcome(closed, `{"${key}":1}`)).toBe(ErrorCode.INVALID_STRUCTURED_OUTPUT);
    }
    expect(outcome(closed, '{"a":"x"}')).toBe('valid');
  });

  it('required does not see inherited names', () => {
    const schema = { type: 'object', required: ['toString', '__proto__'] };
    expect(outcome(schema, '{}')).toBe(ErrorCode.INVALID_STRUCTURED_OUTPUT);
    expect(outcome(schema, '{"toString":1}')).toBe(ErrorCode.INVALID_STRUCTURED_OUTPUT);
    expect(outcome(schema, '{"toString":1,"__proto__":2}')).toBe('valid');
  });

  it('references to inherited $defs names fail', () => {
    for (const name of ['constructor', 'toString', '__proto__']) {
      expect(prepareError({ type: 'object', $ref: `#/$defs/${name}`, $defs: {} })).toBe(
        ErrorCode.INVALID_SCHEMA,
      );
    }
    const schema = JSON.parse(
      '{"type":"object","$ref":"#/$defs/__proto__","$defs":{"__proto__":{"required":["x"]}}}',
    ) as JSONObject;
    expect(outcome(schema, '{}')).toBe(ErrorCode.INVALID_STRUCTURED_OUTPUT);
    expect(outcome(schema, '{"x":1}')).toBe('valid');
  });

  it('patternProperties and properties named like prototype members work', () => {
    const schema = JSON.parse(
      '{"type":"object","properties":{"__proto__":{"type":"string"}},' +
        '"patternProperties":{"^constructor$":{"type":"number"}}}',
    ) as JSONObject;
    expect(outcome(schema, '{"__proto__":"x","constructor":1}')).toBe('valid');
    expect(outcome(schema, '{"__proto__":1}')).toBe(ErrorCode.INVALID_STRUCTURED_OUTPUT);
    expect(outcome(schema, '{"constructor":"x"}')).toBe(ErrorCode.INVALID_STRUCTURED_OUTPUT);
  });

  it('returns __proto__ as an own property without touching Object.prototype', () => {
    const parsed = validateStructuredOutput(
      '{"__proto__":{"polluted":true},"a":"x"}',
      prepareSchema({ type: 'object' }),
      200,
    );
    expect(Object.hasOwn(parsed, '__proto__')).toBe(true);
    expect(Object.getPrototypeOf(parsed)).toBe(Object.prototype);
    expect(({} as Record<string, unknown>).polluted).toBeUndefined();
  });
});

describe('validateStructuredOutput', () => {
  it('counts code points for minLength and maxLength', () => {
    const max = { type: 'object', properties: { v: { maxLength: 1 } } };
    const min = { type: 'object', properties: { v: { minLength: 2 } } };
    expect(outcome(max, '{"v":"😀"}')).toBe('valid');
    expect(outcome(max, '{"v":"😀😀"}')).toBe(ErrorCode.INVALID_STRUCTURED_OUTPUT);
    expect(outcome(min, '{"v":"😀"}')).toBe(ErrorCode.INVALID_STRUCTURED_OUTPUT);
    expect(outcome(min, '{"v":"\\ud800\\ud800"}')).toBe('valid');
  });

  it('rejects malformed structured output with the status code', () => {
    const prepared = prepareSchema({ type: 'object' });
    const tooLarge = `{"a":1${'0'.repeat(310)}}`;
    for (const text of [
      '\ufeff{}',
      '[]',
      '{"a":1,"a":2}',
      '{"a":NaN}',
      '{"a":1e-400}',
      '{',
      tooLarge,
    ]) {
      const error = failure(() => validateStructuredOutput(text, prepared, 201));
      expect(error.code).toBe(ErrorCode.INVALID_STRUCTURED_OUTPUT);
      expect(error.statusCode).toBe(201);
    }
  });

  it('compares numbers exactly', () => {
    const schema = { type: 'object', properties: { v: { multipleOf: 0.01, maximum: 1e3 } } };
    expect(outcome(schema, '{"v":0.07}')).toBe('valid');
    expect(outcome(schema, '{"v":0.071}')).toBe(ErrorCode.INVALID_STRUCTURED_OUTPUT);
    expect(outcome(schema, '{"v":1000.00}')).toBe('valid');
    expect(outcome(schema, '{"v":1000.000000000000000001}')).toBe(
      ErrorCode.INVALID_STRUCTURED_OUTPUT,
    );
  });

  it('detects duplicates in large uniqueItems arrays', () => {
    const schema = { type: 'object', properties: { v: { uniqueItems: true } } };
    const items = Array.from({ length: 2000 }, (_, index) => ({ i: index, nested: [index] }));
    expect(outcome(schema, JSON.stringify({ v: items }))).toBe('valid');
    const duplicate = [...items, { nested: [5], i: 5.0 }];
    expect(outcome(schema, JSON.stringify({ v: duplicate }))).toBe(
      ErrorCode.INVALID_STRUCTURED_OUTPUT,
    );
    expect(outcome(schema, '{"v":[[[[[[[[1]]]]]]],[[[[[[[[2]]]]]]]]]}')).toBe('valid');
    expect(outcome(schema, '{"v":[{"a":true,"b":[1]},{"b":[1.0],"a":true}]}')).toBe(
      ErrorCode.INVALID_STRUCTURED_OUTPUT,
    );
  });

  it('maps instance-dependent recursion to invalid_schema', () => {
    expect(outcome(recursive, nested(50))).toBe('valid');
    const error = failure(() =>
      validateStructuredOutput(nested(200), prepareSchema(recursive), 200),
    );
    expect(error.code).toBe(ErrorCode.INVALID_SCHEMA);
    expect(error.statusCode).toBe(200);
  });

  it('times out catastrophic patterns and uses a fresh budget per call', () => {
    const clock = frozenClock();
    const prepared = prepareSchema(catastrophic, clock.limits);
    const error = failure(() =>
      validateStructuredOutput(slowText, prepared, 200, undefined, clock.limits),
    );
    expect(error.code).toBe(ErrorCode.TIMEOUT);
    expect(error.statusCode).toBe(200);
    expect(validateStructuredOutput('{"v":"aaa"}', prepared, 200, undefined, clock.limits)).toEqual(
      { v: 'aaa' },
    );
  });

  it('times out on the regex deadline with a real clock', () => {
    const limits = { ...STANDARD_LIMITS, regexTimeoutMs: 50 };
    const started = performance.now();
    expect(outcome(catastrophic, slowText, limits)).toBe(ErrorCode.TIMEOUT);
    expect(performance.now() - started).toBeLessThan(2000);
  });

  it('rethrows the caller abort reason', () => {
    const reason = new Error('stop');
    const signal = { aborted: true, reason, addEventListener() {}, removeEventListener() {} };
    expect(() =>
      validateStructuredOutput('{"v":"a"}', prepareSchema(catastrophic), 200, signal),
    ).toThrow(reason);
  });
});

describe('BatchSchemaValidator', () => {
  function batch(prepared: PreparedSchema, seconds: number, limits: ValidationLimits) {
    return new BatchSchemaValidator(prepared, seconds, limits);
  }

  it('isolates instance-dependent invalid_schema items', async () => {
    const validator = batch(prepareSchema(recursive), 30, STANDARD_LIMITS);
    const error = await asyncFailure(() => validator.validate(nested(200), 200));
    expect(error.code).toBe(ErrorCode.INVALID_SCHEMA);
    await expect(validator.validate(nested(3), 200)).resolves.toEqual(
      JSON.parse(nested(3)) as JSONObject,
    );
    expect(validator.budgetExhausted).toBe(false);
  });

  it('isolates a single-item regex timeout', async () => {
    const clock = frozenClock();
    const validator = batch(prepareSchema(catastrophic, clock.limits), 30, clock.limits);
    const error = await asyncFailure(() => validator.validate(slowText, 207));
    expect(error.code).toBe(ErrorCode.TIMEOUT);
    expect(error.statusCode).toBe(207);
    expect(validator.budgetExhausted).toBe(false);
    await expect(validator.validate('{"v":"aa"}', 200)).resolves.toEqual({ v: 'aa' });
    const invalid = await asyncFailure(() => validator.validate('{"v":"b"}', 200));
    expect(invalid.code).toBe(ErrorCode.INVALID_STRUCTURED_OUTPUT);
  });

  it('isolates an item that reaches its work limit before the page deadline', async () => {
    const clock = frozenClock();
    const validator = batch(prepareSchema(catastrophic, clock.limits), 1, clock.limits);
    const error = await asyncFailure(() => validator.validate(slowText, 200));
    expect(error.code).toBe(ErrorCode.TIMEOUT);
    expect(validator.budgetExhausted).toBe(false);
    validator.checkBudget(200);
    await expect(validator.validate('{"v":"aa"}', 200)).resolves.toEqual({ v: 'aa' });
  });

  it('fails every later item once the page deadline passes', async () => {
    const clock = frozenClock();
    const validator = batch(prepareSchema(catastrophic, clock.limits), 2, clock.limits);
    await expect(validator.validate('{"v":"a"}', 200)).resolves.toEqual({ v: 'a' });
    validator.checkBudget(200);
    clock.advance(2000);
    expect(validator.budgetExhausted).toBe(true);
    const error = await asyncFailure(() => validator.validate('{"v":"a"}', 202));
    expect(error.code).toBe(ErrorCode.TIMEOUT);
    expect(error.statusCode).toBe(202);
  });

  it('clamps invalid page timeouts', () => {
    const clock = frozenClock();
    const prepared = prepareSchema(catastrophic, clock.limits);
    expect(batch(prepared, Number.NaN, clock.limits).budgetExhausted).toBe(true);
    expect(batch(prepared, -1, clock.limits).budgetExhausted).toBe(true);
    expect(batch(prepared, Infinity, clock.limits).budgetExhausted).toBe(false);
  });

  it('applies the page deadline to schemas without regexes', async () => {
    const clock = frozenClock();
    const validator = batch(prepareSchema(closed, clock.limits), 0, clock.limits);
    expect(validator.budgetExhausted).toBe(true);
    await expect(validator.validate('{"a":"x"}', 200)).rejects.toMatchObject({
      code: ErrorCode.TIMEOUT,
      statusCode: 200,
    });
  });

  it('respects an AbortSignal before and during the yield', async () => {
    const validator = batch(prepareSchema(closed), 30, STANDARD_LIMITS);
    const before = new AbortController();
    before.abort(new Error('before'));
    await expect(validator.validate('{"a":"x"}', 200, before.signal)).rejects.toThrow('before');
    const during = new AbortController();
    const pending = validator.validate('{"a":"x"}', 200, during.signal);
    during.abort(new Error('during'));
    await expect(pending).rejects.toThrow('during');
  });
});

describe('URI resolution', () => {
  it('follows the RFC 3986 reference resolution examples', () => {
    const base = 'http://a/b/c/d;p?q';
    const examples: [string, string][] = [
      ['g:h', 'g:h'],
      ['g', 'http://a/b/c/g'],
      ['./g', 'http://a/b/c/g'],
      ['g/', 'http://a/b/c/g/'],
      ['/g', 'http://a/g'],
      ['//g', 'http://g'],
      ['?y', 'http://a/b/c/d;p?y'],
      ['g?y', 'http://a/b/c/g?y'],
      ['#s', 'http://a/b/c/d;p?q#s'],
      ['g#s', 'http://a/b/c/g#s'],
      [';x', 'http://a/b/c/;x'],
      ['.', 'http://a/b/c/'],
      ['./', 'http://a/b/c/'],
      ['..', 'http://a/b/'],
      ['../g', 'http://a/b/g'],
      ['../..', 'http://a/'],
      ['../../g', 'http://a/g'],
      ['../../../g', 'http://a/g'],
      ['/./g', 'http://a/g'],
      ['/../g', 'http://a/g'],
      ['g.', 'http://a/b/c/g.'],
      ['..g', 'http://a/b/c/..g'],
      ['./../g', 'http://a/b/g'],
      ['g/./h', 'http://a/b/c/g/h'],
      ['g/../h', 'http://a/b/c/h'],
    ];
    for (const [reference, expected] of examples) {
      expect(resolveURI(reference, base), reference).toBe(expected);
    }
    expect(resolveURI('x', '')).toBe('x');
    expect(resolveURI('', 'http://a/b')).toBe('http://a/b');
    expect(removeDotSegments('/a/b/c/./../../g')).toBe('/a/g');
    expect(splitFragment('urn:x#/a')).toEqual({ uri: 'urn:x', fragment: '/a' });
  });
});
