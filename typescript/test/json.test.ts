import { describe, expect, it } from 'vitest';
import {
  decodeUtf8JsonBytes,
  isStrictJsonNumber,
  isStrictJsonObject,
  parseStrictJson,
  parseStrictJsonObject,
  serializeStrictJson,
  snapshotCallerJsonValue,
  StrictJsonError,
  strictJsonToPlainObject,
  type StrictJsonNumber,
  type StrictJsonValue,
} from '../src/internal/json.js';

function reason(action: () => unknown): string | undefined {
  try {
    action();
  } catch (error) {
    if (error instanceof StrictJsonError) return error.reason;
    throw error;
  }
  return undefined;
}

function number(value: StrictJsonValue): StrictJsonNumber {
  if (!isStrictJsonNumber(value)) throw new Error('expected a number');
  return value;
}

describe('parseStrictJson', () => {
  it('parses every JSON value kind', () => {
    const root = parseStrictJsonObject(
      ' {"s":"x\\n\\u00e9\\ud83d\\ude00","t":true,"f":false,"n":null,"a":[1,-2.5e3],"o":{}} ',
    );
    expect(root.entries.get('s')).toBe('x\né\u{1F600}');
    expect(root.entries.get('t')).toBe(true);
    expect(root.entries.get('f')).toBe(false);
    expect(root.entries.get('n')).toBeNull();
    const items = root.entries.get('a') as StrictJsonValue[];
    expect(items.map((item) => number(item).value)).toEqual([1, -2500]);
    expect(isStrictJsonObject(root.entries.get('o') ?? null)).toBe(true);
    expect(parseStrictJson('"\\"\\\\\\/\\b\\f\\r\\t"')).toBe('"\\/\b\f\r\t');
  });

  it('rejects syntax outside RFC 8259', () => {
    for (const text of [
      '',
      ' ',
      '{',
      '[1,]',
      '{"a":1,}',
      '{a:1}',
      "{'a':1}",
      '01',
      '1.',
      '.5',
      '+1',
      '1e',
      '-',
      '"\u0001"',
      '"\\x"',
      '"\\u12g4"',
      '"unterminated',
      'tru',
      'nul',
      '[1] [2]',
      '\u00a01',
      '/* */1',
    ]) {
      expect(
        reason(() => parseStrictJson(text)),
        text,
      ).toBe('syntax');
    }
  });

  it('rejects duplicate keys at any depth, including escaped duplicates', () => {
    expect(reason(() => parseStrictJson('{"a":1,"a":2}'))).toBe('duplicateKey');
    expect(reason(() => parseStrictJson('{"x":[{"b":{"a":1,"\\u0061":2}}]}'))).toBe('duplicateKey');
    expect(parseStrictJsonObject('{"a":{"a":1},"b":{"a":2}}').entries.size).toBe(2);
  });

  it('keeps number lexemes and integer flags', () => {
    const float = number(parseStrictJson('8192.0'));
    expect(float).toEqual({ kind: 'number', lexeme: '8192.0', isInteger: false, value: 8192 });
    expect(number(parseStrictJson('1E2')).isInteger).toBe(false);
    expect(number(parseStrictJson('-12')).isInteger).toBe(true);
  });

  it('parses long integers in finite mode and caps their digits', () => {
    const big = number(parseStrictJson(`1${'0'.repeat(400)}`));
    expect(big.isInteger).toBe(true);
    expect(big.value).toBe(Infinity);
    expect(big.lexeme).toHaveLength(401);
    expect(number(parseStrictJson(`-${'9'.repeat(4300)}`)).lexeme).toHaveLength(4301);
    expect(reason(() => parseStrictJson('1'.repeat(4301)))).toBe('integerTooLong');
    expect(reason(() => parseStrictJson(`-${'1'.repeat(4301)}`))).toBe('integerTooLong');
    expect(
      number(parseStrictJson(`${'1'.repeat(4301)}.0`, { floatMode: 'overflowToInfinity' }))
        .isInteger,
    ).toBe(false);
  });

  it('applies the float mode only to non-integer lexemes', () => {
    expect(reason(() => parseStrictJson('1e309'))).toBe('nonFinite');
    expect(reason(() => parseStrictJson('-1e309', { floatMode: 'finite' }))).toBe('nonFinite');
    expect(number(parseStrictJson('1e309', { floatMode: 'overflowToInfinity' })).value).toBe(
      Infinity,
    );
    expect(
      number(
        parseStrictJsonObject('{"a":-1e309}', { floatMode: 'overflowToInfinity' }).entries.get(
          'a',
        ) ?? null,
      ).value,
    ).toBe(-Infinity);
  });

  it('rejects NaN and Infinity literals in every mode', () => {
    for (const floatMode of ['finite', 'overflowToInfinity'] as const) {
      for (const text of ['NaN', 'Infinity', '-Infinity', '[NaN]', '{"a":Infinity}']) {
        expect(
          reason(() => parseStrictJson(text, { floatMode })),
          text,
        ).toBe('nonFinite');
      }
    }
  });

  it('normalizes integer negative zero only', () => {
    expect(Object.is(number(parseStrictJson('-0')).value, 0)).toBe(true);
    expect(number(parseStrictJson('-0')).lexeme).toBe('-0');
    expect(Object.is(number(parseStrictJson('-0.0')).value, -0)).toBe(true);
  });

  it('allows 1000 levels of nesting and rejects 1001', () => {
    expect(() => parseStrictJson(`${'['.repeat(1000)}${']'.repeat(1000)}`)).not.toThrow();
    expect(() => parseStrictJson(`${'{"a":'.repeat(999)}[]${'}'.repeat(999)}`)).not.toThrow();
    expect(reason(() => parseStrictJson(`${'['.repeat(1001)}${']'.repeat(1001)}`))).toBe('depth');
    expect(reason(() => parseStrictJson('['.repeat(100_000)))).toBe('depth');
  });

  it('rejects a leading byte order mark in text', () => {
    expect(reason(() => parseStrictJson('\uFEFF{}'))).toBe('syntax');
  });

  it('requires an object from parseStrictJsonObject', () => {
    expect(reason(() => parseStrictJsonObject('[]'))).toBe('notObject');
    expect(reason(() => parseStrictJsonObject('1'))).toBe('notObject');
  });

  it('keeps prototype-named keys without touching Object.prototype', () => {
    const root = parseStrictJsonObject('{"__proto__":{"polluted":1},"constructor":2,"toString":3}');
    expect([...root.entries.keys()]).toEqual(['__proto__', 'constructor', 'toString']);
    expect((Object.prototype as Record<string, unknown>)['polluted']).toBeUndefined();
    const plain = strictJsonToPlainObject(root) as Record<string, unknown>;
    expect(Object.keys(plain)).toEqual(['__proto__', 'constructor', 'toString']);
    expect(Object.getPrototypeOf(plain)).toBe(Object.prototype);
    expect(Object.hasOwn(plain, '__proto__')).toBe(true);
    expect(plain['__proto__']).toEqual({ polluted: 1 });
    expect(plain['constructor']).toBe(2);
    expect(({} as Record<string, unknown>)['polluted']).toBeUndefined();
  });
});

describe('decodeUtf8JsonBytes', () => {
  const encode = (text: string) => new TextEncoder().encode(text);

  it('strips a UTF-8 byte order mark', () => {
    const bytes = new Uint8Array([0xef, 0xbb, 0xbf, ...encode('{"a":"é"}')]);
    const text = decodeUtf8JsonBytes(bytes);
    expect(text).toBe('{"a":"é"}');
    expect(parseStrictJsonObject(text).entries.get('a')).toBe('é');
  });

  it('rejects invalid UTF-8', () => {
    for (const bytes of [[0x22, 0xff, 0x22], [0xc3], [0xed, 0xa0, 0x80], [0xc0, 0xaf]]) {
      expect(reason(() => decodeUtf8JsonBytes(new Uint8Array(bytes)))).toBe('encoding');
    }
  });
});

describe('serializeStrictJson', () => {
  it('round-trips lexemes, key order and escapes', () => {
    const text =
      '{"b":1,"10":8192.0,"2":[1E400,-0,"q\\"\\\\\\n\\r\\t\\u0001\u2028é"],"__proto__":{}}';
    const parsed = parseStrictJson(text, { floatMode: 'overflowToInfinity' });
    expect(reason(() => serializeStrictJson(parsed))).toBe('nonFinite');
    const finite = parseStrictJson(text.replace('1E400', `1${'0'.repeat(400)}`));
    expect(serializeStrictJson(finite)).toBe(text.replace('1E400', `1${'0'.repeat(400)}`));
  });

  it('preserves Map insertion order including numeric keys', () => {
    const value: StrictJsonValue = {
      kind: 'object',
      entries: new Map<string, StrictJsonValue>([
        ['b', true],
        ['10', null],
        ['2', 'x'],
      ]),
    };
    expect(serializeStrictJson(value)).toBe('{"b":true,"10":null,"2":"x"}');
  });

  it('rejects lone surrogates and malformed number lexemes', () => {
    expect(reason(() => serializeStrictJson('\ud800'))).toBe('encoding');
    expect(reason(() => serializeStrictJson('a\udc00b'))).toBe('encoding');
    expect(serializeStrictJson('\ud83d\ude00')).toBe('"\u{1F600}"');
    const bad = (lexeme: string): StrictJsonValue => ({
      kind: 'number',
      lexeme,
      isInteger: true,
      value: 0,
    });
    expect(reason(() => serializeStrictJson(bad('01')))).toBe('syntax');
    expect(reason(() => serializeStrictJson(bad('NaN')))).toBe('syntax');
    expect(reason(() => serializeStrictJson(bad('1'.repeat(4301))))).toBe('integerTooLong');
  });

  it('serializes deep values without recursion', () => {
    const text = `${'['.repeat(1000)}${']'.repeat(1000)}`;
    expect(serializeStrictJson(parseStrictJson(text))).toBe(text);
  });
});

describe('snapshotCallerJsonValue', () => {
  it('snapshots plain objects, null-prototype objects, Maps and arrays', () => {
    const bare = Object.create(null) as Record<string, unknown>;
    bare['__proto__'] = 1;
    const input = {
      b: [1, -0, 0.5, 1e21, 'x', null, false],
      '10': new Map<string, unknown>([
        ['z', 1],
        ['a', 2],
      ]),
      '2': bare,
    };
    const snapshot = snapshotCallerJsonValue(input);
    expect(serializeStrictJson(snapshot)).toBe(
      '{"2":{"__proto__":1},"10":{"z":1,"a":2},"b":[1,0,0.5,1e+21,"x",null,false]}',
    );
    if (!isStrictJsonObject(snapshot)) throw new Error('expected an object');
    const items = snapshot.entries.get('b') as readonly StrictJsonValue[];
    const zero = number(items[1] ?? null);
    expect(zero).toEqual({ kind: 'number', lexeme: '0', isInteger: true, value: 0 });
    expect(Object.is(zero.value, 0)).toBe(true);
    expect(snapshotCallerJsonValue('x')).toBe('x');
  });

  it('is independent of later caller mutation', () => {
    const input: Record<string, unknown> = { a: [1] };
    const snapshot = snapshotCallerJsonValue(input);
    (input['a'] as number[]).push(2);
    input['b'] = 1;
    expect(serializeStrictJson(snapshot)).toBe('{"a":[1]}');
  });

  it('rejects values JSON cannot represent', () => {
    const cyclic: Record<string, unknown> = {};
    cyclic['self'] = { inner: [cyclic] };
    const holey = [1, 2, 3];
    delete holey[1];
    const getter = Object.defineProperty({}, 'a', { get: () => 1, enumerable: true });
    class Custom {
      readonly a = 1;
    }
    const cases: [unknown, string][] = [
      [NaN, 'nonFinite'],
      [Infinity, 'nonFinite'],
      [{ a: -Infinity }, 'nonFinite'],
      [undefined, 'unsupported'],
      [{ a: undefined }, 'unsupported'],
      [[undefined], 'unsupported'],
      [1n, 'unsupported'],
      [() => 1, 'unsupported'],
      [Symbol('x'), 'unsupported'],
      [new Date(0), 'unsupported'],
      [/x/, 'unsupported'],
      [new Custom(), 'unsupported'],
      [new Map([[1, 'a']]), 'unsupported'],
      [getter, 'unsupported'],
      [cyclic, 'cycle'],
      [new Array<number>(3), 'unsupported'],
      [holey, 'unsupported'],
      ['\ud800', 'encoding'],
      [{ '\udc00': 1 }, 'encoding'],
      [new Map([['\ud800', 1]]), 'encoding'],
    ];
    for (const [value, expected] of cases) {
      expect(
        reason(() => snapshotCallerJsonValue(value)),
        String(expected),
      ).toBe(expected);
    }
  });

  it('allows shared references that are not cycles', () => {
    const shared = { a: 1 };
    expect(serializeStrictJson(snapshotCallerJsonValue([shared, shared]))).toBe(
      '[{"a":1},{"a":1}]',
    );
  });

  it('enforces the depth limit iteratively', () => {
    const nest = (depth: number): unknown => {
      let value: unknown = [];
      for (let level = 1; level < depth; level += 1) value = [value];
      return value;
    };
    expect(() => snapshotCallerJsonValue(nest(1000))).not.toThrow();
    expect(reason(() => snapshotCallerJsonValue(nest(1001)))).toBe('depth');
    expect(reason(() => snapshotCallerJsonValue(nest(3), 2))).toBe('depth');
    expect(() => snapshotCallerJsonValue(nest(2), 2)).not.toThrow();
  });
});

describe('strictJsonToPlainObject', () => {
  it('converts nested values in order', () => {
    const plain = strictJsonToPlainObject(
      parseStrictJsonObject('{"b":[1,{"x":2.5}],"10":null,"2":"s"}'),
    );
    expect(plain).toEqual({ b: [1, { x: 2.5 }], '10': null, '2': 's' });
    expect(JSON.stringify(plain)).toBe('{"2":"s","10":null,"b":[1,{"x":2.5}]}');
  });

  it('converts deep values without recursion', () => {
    const text = `${'{"a":'.repeat(999)}[]${'}'.repeat(999)}`;
    expect(JSON.stringify(strictJsonToPlainObject(parseStrictJsonObject(text)))).toBe(text);
  });
});
