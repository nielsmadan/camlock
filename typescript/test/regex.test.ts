import { describe, expect, it } from 'vitest';
import { CamlockError, ErrorCode } from '../src/errors.js';
import { ValidationBudget } from '../src/internal/regex/budget.js';
import { MAX_INSTRUCTIONS } from '../src/internal/regex/compiler.js';
import { CHECK_INTERVAL, compileRegex, RegexEngine } from '../src/internal/regex/engine.js';
import { MAX_PARSER_DEPTH, MAX_PARSER_NODES } from '../src/internal/regex/parser.js';
import { lookupProperty, propertyNames } from '../src/internal/regex/properties.js';

function generous(): ValidationBudget {
  return new ValidationBudget(30_000, Number.MAX_SAFE_INTEGER);
}

function matches(pattern: string, text: string): boolean {
  return new RegexEngine(pattern).search(text, generous());
}

function errorCode(action: () => unknown): string | undefined {
  try {
    action();
  } catch (error) {
    if (error instanceof CamlockError) return error.code;
    throw error;
  }
  return undefined;
}

function expectInvalid(pattern: string): void {
  expect(
    errorCode(() => new RegexEngine(pattern)),
    pattern,
  ).toBe(ErrorCode.INVALID_SCHEMA);
}

function manualClock(increment = 0): { now: () => number; advance: (ms: number) => void } {
  let offset = 0;
  return {
    now: () => {
      const value = offset;
      offset += increment;
      return value;
    },
    advance: (ms) => {
      offset += ms;
    },
  };
}

describe('ValidationBudget', () => {
  it('expires on the clock', () => {
    const clock = manualClock();
    const budget = new ValidationBudget(100, 1000, undefined, clock.now);
    budget.check();
    expect(budget.remainingMs()).toBe(100);
    expect(budget.isExpired).toBe(false);
    clock.advance(100);
    expect(budget.isExpired).toBe(true);
    expect(budget.remainingMs()).toBe(0);
    expect(errorCode(() => budget.check())).toBe(ErrorCode.TIMEOUT);
  });

  it('expires on the step cap with a frozen clock', () => {
    const budget = new ValidationBudget(100, 10, undefined, () => 0);
    budget.consume(10);
    expect(budget.isExpired).toBe(false);
    expect(errorCode(() => budget.consume())).toBe(ErrorCode.TIMEOUT);
    expect(budget.isExpired).toBe(true);
  });

  it('rethrows the abort reason', () => {
    const controller = new AbortController();
    const reason = new Error('stop');
    const budget = new ValidationBudget(1000, 1000, controller.signal);
    budget.check();
    controller.abort(reason);
    expect(() => budget.check()).toThrow(reason);
    expect(() => budget.consume()).toThrow(reason);
  });
});

describe('RegexEngine', () => {
  it('searches literals anywhere', () => {
    expect(matches('abc', 'xxabcxx')).toBe(true);
    expect(matches('abd', 'xxabcxx')).toBe(false);
    expect(matches('', '')).toBe(true);
    expect(matches('', 'anything')).toBe(true);
    expect(matches('a\\.b', 'a.b')).toBe(true);
    expect(matches('a\\.b', 'axb')).toBe(false);
    expect(matches('\\/\\-\\"', '/-"')).toBe(true);
    expect(matches('a{,2}', 'a{,2}')).toBe(true);
    expect(matches('x{', 'x{')).toBe(true);
  });

  it('supports anchors and word boundaries', () => {
    expect(matches('^abc$', 'abc')).toBe(true);
    expect(matches('^abc$', 'abcd')).toBe(false);
    expect(matches('^abc$', 'abc\n')).toBe(false);
    expect(matches('c$', 'abc')).toBe(true);
    expect(matches('^b', 'ab')).toBe(false);
    expect(matches('\\bfoo\\b', 'a foo b')).toBe(true);
    expect(matches('\\bfoo\\b', 'afoob')).toBe(false);
    expect(matches('\\Boo\\B', 'afoob')).toBe(true);
    expect(matches('\\Bfoo', 'foo')).toBe(false);
    expect(matches('^\\b$', '')).toBe(false);
  });

  it('supports character classes', () => {
    expect(matches('^[a-c]+$', 'abcabc')).toBe(true);
    expect(matches('^[a-c]+$', 'abcd')).toBe(false);
    expect(matches('^[^a-c]+$', 'xyz')).toBe(true);
    expect(matches('^[^a-c]$', 'b')).toBe(false);
    expect(matches('^[-a]+$', '-a-')).toBe(true);
    expect(matches('^[a-]+$', '-a-')).toBe(true);
    expect(matches('^[\\]\\\\]+$', ']\\')).toBe(true);
    expect(matches('^[\\b]$', '\u0008')).toBe(true);
    expect(matches('^[\\d.]+$', '1.5')).toBe(true);
    expect(matches('[]', 'a')).toBe(false);
    expect(matches('^[^]$', '\n')).toBe(true);
    expect(matches('^[\\D]$', 'x')).toBe(true);
    expect(matches('^[\\D]$', '5')).toBe(false);
    expect(matches('^[\\x41-\\u005A]+$', 'ABZ')).toBe(true);
  });

  it('supports an escaped hyphen in a class', () => {
    expect(matches('^[\\-]$', '-')).toBe(true);
    expect(matches('^[\\-]$', '\\')).toBe(false);
    expect(matches('^[a-z0-9\\-_]+$', 'foo-bar')).toBe(true);
    expect(matches('^[\\w\\-]+$', 'a-b')).toBe(true);
    expect(matches('^[^\\-]$', '-')).toBe(false);
  });

  it('builds large classes quickly', () => {
    let body = '';
    for (let index = 0; index < 20000; index += 1) body += String.fromCodePoint(0x4e00 + index * 2);
    expect(matches(`^[${body}]$`, '\u4e00')).toBe(true);
    expect(matches(`^[${body}]$`, '\u4e01')).toBe(false);
  });

  it('counts class atoms against the node cap', () => {
    expectInvalid(`[${'a'.repeat(MAX_PARSER_NODES + 1)}]`);
  });

  it('runs many captures in a loop without timing out', () => {
    expect(matches(`^(?:a|${'()'.repeat(3000)})*$`, 'a'.repeat(2000))).toBe(true);
  });

  it('supports shorthands and dot', () => {
    expect(matches('^\\d+$', '0123456789')).toBe(true);
    expect(matches('\\d', '\u0663')).toBe(false);
    expect(matches('^\\w+$', 'a_Z9')).toBe(true);
    expect(matches('\\w', '\u00e9')).toBe(false);
    expect(matches('^\\s+$', ' \t\n\r\u000b\u000c\u00a0\u2028\u3000\ufeff')).toBe(true);
    for (const separator of ['\u001c', '\u001d', '\u001e', '\u001f', '\u0085']) {
      expect(matches('\\s', separator)).toBe(false);
    }
    expect(matches('^\\D\\W\\S$', 'a-x')).toBe(true);
    expect(matches('\\S', ' \n')).toBe(false);
    expect(matches('^.$', '\u00e9')).toBe(true);
    for (const terminator of ['\n', '\r', '\u2028', '\u2029']) {
      expect(matches('^.$', terminator)).toBe(false);
    }
  });

  it('supports Unicode property escapes', () => {
    expect(matches('^\\p{L}+$', 'abc\u00e9\u4e2d')).toBe(true);
    expect(matches('\\p{L}', '123')).toBe(false);
    expect(matches('^\\p{Nd}+$', '12\u0663')).toBe(true);
    expect(matches('^\\P{L}+$', '123!')).toBe(true);
    expect(matches('^\\p{Lu}\\p{Ll}$', 'Ab')).toBe(true);
    expect(matches('^\\p{gc=Lu}\\p{General_Category=Lowercase_Letter}$', 'Ab')).toBe(true);
    expect(matches('^[\\p{L}\\p{Nd}]+$', 'a1\u00e9')).toBe(true);
    expect(matches('^[^\\p{L}]$', '1')).toBe(true);
    expect(matches('^\\p{ASCII}+$', 'abc')).toBe(true);
    expect(matches('\\p{ASCII}', '\u00e9')).toBe(false);
    expect(matches('^\\p{White_Space}$', '\u2003')).toBe(true);
    expect(matches('^\\p{Alphabetic}$', '\u00e9')).toBe(true);
    expect(matches('^\\p{Emoji}$', '\u{1F600}')).toBe(true);
    expect(matches('^\\p{Any}$', '\u{10FFFF}')).toBe(true);
    expect(matches('^\\p{digit}\\p{punct}\\p{cntrl}$', '1!\u0001')).toBe(true);
    for (const pattern of [
      '\\p{Nope}',
      '\\p{Script=Latin}',
      '\\p{sc=Latin}',
      '\\p{Script_Extensions=Latin}',
      '\\p{gc=Any}',
      '\\p{=Lu}',
      '\\p{gc=Lu=Ll}',
      '\\p{Extended_Pictographic}',
      '\\p{RGI_Emoji}',
      '\\p{lu}',
      '\\p{L',
      '\\p',
      '\\p{}',
      '\\p{L-u}',
    ]) {
      expectInvalid(pattern);
    }
  });

  it('accepts every whitelisted property name natively', () => {
    for (const name of propertyNames()) {
      expect(lookupProperty(name), name).toBeInstanceOf(RegExp);
      expect(lookupProperty(`gc=${name}`) === null).toBe(
        lookupProperty(`General_Category=${name}`) === null,
      );
    }
    expect(lookupProperty('Lu')).toBe(lookupProperty('Uppercase_Letter'));
    expect(lookupProperty('Lu')).toBe(lookupProperty('gc=Lu'));
    expect(lookupProperty('Script=Latin')).toBeNull();
  });

  it('matches astral code points as single scalars', () => {
    expect(matches('^\\u{1F600}$', '\u{1F600}')).toBe(true);
    expect(matches('^\\uD83D\\uDE00$', '\u{1F600}')).toBe(true);
    expect(matches('^.$', '\u{1F600}')).toBe(true);
    expect(matches('^[\\u{1F600}-\\u{1F64F}]{2}$', '\u{1F600}\u{1F64F}')).toBe(true);
    expect(matches('^[\\u{1F600}-\\u{1F64F}]$', '\u{1F650}')).toBe(false);
    expect(matches('\\uD83D', '\u{1F600}')).toBe(false);
    expect(matches('\\uDE00', '\u{1F600}')).toBe(false);
    expect(matches('^\\uD83D$', '\uD83D')).toBe(true);
    expect(matches('^e\\u0301$', 'e\u0301')).toBe(true);
    expect(matches('^\\u00E9$', 'e\u0301')).toBe(false);
    expect(matches('^😀+$', '😀😀')).toBe(true);
    expect(matches('(?<=😀)x', '😀x')).toBe(true);
    expect(matches('(?<=^.)x', '😀x')).toBe(true);
    expect(matches('(?<=^.{2})x', '😀x')).toBe(false);
    expect(matches('^(.)\\1$', '😀😀')).toBe(true);
    expect(matches('^(\\uD83D)\\1', '\uD83D\u{1F600}')).toBe(false);
  });

  it('supports greedy and lazy quantifiers', () => {
    expect(matches('^a*$', '')).toBe(true);
    expect(matches('^a+b?c{2}d{1,}e{1,2}$', 'aacceee')).toBe(false);
    expect(matches('^a+b?c{2}d{1,}e{1,2}$', 'aaccdee')).toBe(true);
    expect(matches('^a{2,3}?$', 'aaa')).toBe(true);
    expect(matches('^a{2,3}?$', 'aaaa')).toBe(false);
    expect(matches('^(?:ab)+?$', 'ababab')).toBe(true);
    expect(matches('^(?:ab){2}$', 'abab')).toBe(true);
    expect(matches('^(?:ab){2}$', 'ababab')).toBe(false);
    expect(matches('^(?:ab){2,}$', 'ababab')).toBe(true);
    expect(matches('^a*?b$', 'aaab')).toBe(true);
    expect(matches('^(a+)\\1$', 'aaaa')).toBe(true);
    expect(matches('^(a+)\\1$', 'aaa')).toBe(false);
    expect(matches('^(a+?)\\1b$', 'aaaab')).toBe(true);
    expect(matches('^(?:a|ab)(?:c|bcd)(d*)$', 'abcd')).toBe(true);
  });

  it('compiles large counted repeats to counters', () => {
    expect(compileRegex('a{1000000}').program.instructions.length).toBeLessThan(8);
    expect(compileRegex('(?:ab){1000000}').program.instructions.length).toBeLessThan(12);
    expect(compileRegex('((a{1000}){1000}){1000}').program.instructions.length).toBeLessThan(24);
    expect(compileRegex('a{0,999999999999}').program.instructions.length).toBeLessThan(8);
    expect(compileRegex('(?:ab){0,999999999999}').program.instructions.length).toBeLessThan(12);
    expect(matches('^a{0,999999999999}$', 'aaa')).toBe(true);
    expect(matches('^(?:ab){2,999999999999}$', 'ababab')).toBe(true);
    expect(matches('^a{1000}$', 'a'.repeat(1000))).toBe(true);
    expect(matches('^a{1000}$', 'a'.repeat(999))).toBe(false);
    expect(matches('^(?:ab){500}$', 'ab'.repeat(500))).toBe(true);
    expect(matches('^(?:ab){500}$', 'ab'.repeat(501))).toBe(false);
  });

  it('terminates empty loops', () => {
    const budget = generous();
    const cases: [string, string, boolean][] = [
      ['(a*)*', 'b', true],
      ['^(a*)*$', 'aaab', false],
      ['^(?:)*$', '', true],
      ['(?:)*x', 'y', false],
      ['^(a*)+$', 'aaa', true],
      ['^(?:a?)*b$', 'aaaab', true],
      ['^(a|)*$', 'aab', false],
      ['^(?:(?:)*)*$', '', true],
      ['^(?:){5,}$', '', true],
      ['^(?:a*?)*?$', 'aa', true],
    ];
    for (const [pattern, text, expected] of cases) {
      expect(new RegexEngine(pattern).search(text, budget), pattern).toBe(expected);
    }
    expect(budget.steps).toBeLessThan(100_000);
  });

  it('supports groups, alternation and backreferences', () => {
    expect(matches('^(?:cat|dog)s?$', 'dogs')).toBe(true);
    expect(matches('^(?:cat|dog)$', 'cow')).toBe(false);
    expect(matches('^(a|b)\\1$', 'aa')).toBe(true);
    expect(matches('^(a|b)\\1$', 'ab')).toBe(false);
    expect(matches('^\\1(a)$', 'a')).toBe(true);
    expect(matches('^(?<word>\\w+) \\k<word>$', 'hey hey')).toBe(true);
    expect(matches('^(?<word>\\w+) \\k<word>$', 'hey you')).toBe(false);
    expect(matches('^(a)|\\1b$', 'b')).toBe(true);
    expect(matches('^(?:(a)|b)*\\1$', 'aba')).toBe(false);
    expect(matches('^(?:(a)|b)*\\1$', 'ab')).toBe(true);
    expect(matches('^(a)(b)(c)(d)(e)(f)(g)(h)(i)(j)\\10$', 'abcdefghijj')).toBe(true);
    expect(matches('^(?<$x_\u00e9>a)\\k<$x_\u00e9>$', 'aa')).toBe(true);
  });

  it('supports lookaround assertions', () => {
    expect(matches('a(?=b)', 'ab')).toBe(true);
    expect(matches('a(?=b)', 'ac')).toBe(false);
    expect(matches('a(?!b)', 'ac')).toBe(true);
    expect(matches('a(?!b)', 'ab')).toBe(false);
    expect(matches('(?<=a)b', 'ab')).toBe(true);
    expect(matches('(?<=a)b', 'cb')).toBe(false);
    expect(matches('(?<!a)b', 'cb')).toBe(true);
    expect(matches('(?<!a)b', 'ab')).toBe(false);
    expect(matches('(?<=^a+)b', 'aaab')).toBe(true);
    expect(matches('(?<=^a+)b', 'acab')).toBe(false);
    expect(matches('(?<=^\\d{3})x', '123x')).toBe(true);
    expect(matches('(?<=^\\d{3})x', '12x')).toBe(false);
    expect(matches('(?<=\\1(a))b', 'aab')).toBe(true);
    expect(matches('(?<=\\1(a))b', 'ab')).toBe(false);
    expect(matches('(?=(a+))a*b\\1', 'baaabac')).toBe(true);
    expect(matches('^(?=(a+))a*b\\1$', 'aaab')).toBe(false);
    expect(matches('^(?!(a)b)\\1a', 'ac')).toBe(true);
    expect(matches('^(?=a(?<=^a))a$', 'a')).toBe(true);
    expect(matches('(?<=^(?:ab)+)c', 'ababc')).toBe(true);
    expect(matches('(?<=^(?:ab)+)c', 'abbc')).toBe(false);
    expect(matches('(?<=(a)(?=b)b)c\\1', 'abca')).toBe(true);
    expect(matches('^(?:(?!ab).)*$', 'aacb')).toBe(true);
    expect(matches('^(?:(?!ab).)*$', 'aabb')).toBe(false);
  });

  it.each([
    '(',
    ')',
    'a)',
    '(?:a',
    '[a',
    '[',
    'a**',
    '*a',
    '+',
    '?',
    'a{2,1}',
    '\\',
    '(?<n>a)(?<n>b)',
    '(?:(?<n>a)|(?<n>b))',
    '\\k<x>',
    '\\k',
    '\\2(a)',
    '\\q',
    '\\a',
    '(?i)a',
    '(?i:a)',
    '(?-i:a)',
    '(?P<x>a)',
    '(?P=x)',
    '(?',
    '(?<',
    '(?<>a)',
    '(?<1a>a)',
    '[z-a]',
    '\\u{110000}',
    '\\u{}',
    '\\xZZ',
    '\\x4',
    '\\u12',
    '[\\d-z]',
    '[a-\\d]',
    '^*',
    '$+',
    '\\b*',
    '(?=a)*',
    '(?<=a)?',
    '{2}',
    'x|{1,2}',
    '\\c1',
    '\\00',
    '[\\B]',
    '[\\1]',
    '[\\k]',
    '(?:\\b)*',
    '(?:(?=a))+',
  ])('rejects invalid syntax %s', (pattern) => {
    expectInvalid(pattern);
  });

  it('accepts nesting up to the depth cap', () => {
    const depth = MAX_PARSER_DEPTH - 1;
    const nested: [string, string, string][] = [
      ['(', ')', 'a'],
      ['(?=', ')', 'a'],
      ['(?<!', ')', 'b'],
      ['(?:a|', ')*', 'aaa'],
    ];
    for (const [open, close, text] of nested) {
      const pattern = open.repeat(depth) + 'a' + close.repeat(depth);
      expect(matches(pattern, text), open).toBe(true);
    }
  });

  it('rejects oversized programs', () => {
    expectInvalid('a'.repeat(MAX_INSTRUCTIONS + 1));
    expectInvalid('('.repeat(MAX_PARSER_DEPTH) + ')'.repeat(MAX_PARSER_DEPTH));
    expectInvalid('('.repeat(100_000));
    expectInvalid('(?:a|b|c|d)'.repeat(20000));
    expectInvalid('(a)*'.repeat(10000));
  });

  it('hits the deadline promptly on catastrophic backtracking', () => {
    const regex = new RegexEngine('(a+)+$');
    const start = performance.now();
    const budget = new ValidationBudget(50, Number.MAX_SAFE_INTEGER);
    expect(errorCode(() => regex.search(`${'a'.repeat(30)}!`, budget))).toBe(ErrorCode.TIMEOUT);
    expect(performance.now() - start).toBeLessThan(2000);
  });

  it('expires deterministically with an injected clock', () => {
    const clock = manualClock(1);
    const budget = new ValidationBudget(50, Number.MAX_SAFE_INTEGER, undefined, clock.now);
    expect(errorCode(() => new RegexEngine('(a+)+$').search(`${'a'.repeat(27)}!`, budget))).toBe(
      ErrorCode.TIMEOUT,
    );
    expect(budget.steps).toBeGreaterThanOrEqual(40 * CHECK_INTERVAL);
    expect(budget.steps).toBeLessThanOrEqual(60 * CHECK_INTERVAL);
  });

  it('times out on the step cap when the clock is frozen', () => {
    const budget = new ValidationBudget(50, 100_000, undefined, () => 0);
    expect(errorCode(() => new RegexEngine('(a+)+$').search(`${'a'.repeat(30)}!`, budget))).toBe(
      ErrorCode.TIMEOUT,
    );
    expect(budget.steps).toBeGreaterThan(100_000);
    expect(budget.steps).toBeLessThanOrEqual(100_000 + 2 * CHECK_INTERVAL);
  });

  it('charges failed backreference comparisons on a frozen clock', () => {
    const budget = new ValidationBudget(50, 1_000_000, undefined, () => 0);
    const text = 'a'.repeat(2000) + `${'a'.repeat(1999)}b`.repeat(5);
    expect(errorCode(() => new RegexEngine('(a{2000})(?:\\1|[ab])*c').search(text, budget))).toBe(
      ErrorCode.TIMEOUT,
    );
    expect(budget.steps).toBeLessThanOrEqual(1_000_000 + 4000);
  });

  it('charges the per-start register reset on a frozen clock', () => {
    const budget = new ValidationBudget(50, 100_000, undefined, () => 0);
    const pattern = `x${'()'.repeat(2000)}`;
    expect(errorCode(() => new RegexEngine(pattern).search('a'.repeat(1000), budget))).toBe(
      ErrorCode.TIMEOUT,
    );
  });

  it('times out with the default budget on catastrophic backtracking', () => {
    expect(errorCode(() => new RegexEngine('(a+)+$').search(`${'a'.repeat(40)}!`))).toBe(
      ErrorCode.TIMEOUT,
    );
  });

  it('accumulates steps across short calls', () => {
    const regex = new RegexEngine('^[a-z]+$');
    const budget = generous();
    regex.search('abc', budget);
    const single = budget.steps;
    for (let index = 0; index < 99; index += 1) regex.search('abc', budget);
    expect(single).toBeGreaterThan(0);
    expect(budget.steps).toBe(100 * single);
  });

  it('expires a shared deadline across short calls', () => {
    const clock = manualClock();
    const regex = new RegexEngine('^[a-z]+$');
    const budget = new ValidationBudget(1000, Number.MAX_SAFE_INTEGER, undefined, clock.now);
    for (let index = 0; index < 100; index += 1) expect(regex.search('abc', budget)).toBe(true);
    clock.advance(1000);
    expect(errorCode(() => regex.search('abc', budget))).toBe(ErrorCode.TIMEOUT);
  });

  it('scales the backtrack stack with input but keeps it capped', () => {
    const long = 'a'.repeat(300_000);
    expect(matches('^(?:a|b)*$', long)).toBe(true);
    expect(matches('^(?:[a-z]+-)*[a-z]+$', `${'ab-'.repeat(100_000)}c`)).toBe(true);
    expect(matches('^(?:(a)|b)*$', `${long}b`)).toBe(true);
    expect(errorCode(() => new RegexEngine('^(?:a??){300000}$').search('', generous()))).toBe(
      ErrorCode.TIMEOUT,
    );
    expect(matches('^a*$', long)).toBe(true);
    expect(matches('^[ab]*?$', long)).toBe(true);
    expect(matches('^.*$', long)).toBe(true);
  });

  it('handles 100k-character inputs without overflowing the stack', () => {
    const long = 'ab😀'.repeat(25_000);
    const budget = (): ValidationBudget => new ValidationBudget(30_000, 50_000_000);
    expect(new RegexEngine('^(?:ab😀)+$').search(long, budget())).toBe(true);
    expect(new RegexEngine('^(?:(a)(b)(.))*$').search(long, budget())).toBe(true);
    expect(new RegexEngine('^(?:a|b|\\p{Emoji})*?$').search(long, budget())).toBe(true);
    expect(new RegexEngine('(?<=b😀)x').search(long, budget())).toBe(false);
    expect(new RegexEngine('x').search(long, budget())).toBe(false);
    expect(new RegexEngine('😀$').search(long, budget())).toBe(true);
    expect(new RegexEngine('^(?:(?=a)ab.)+$').search(long, budget())).toBe(true);
  });

  it('rethrows the abort reason instead of timing out', () => {
    const regex = new RegexEngine('(a+)+$');
    const controller = new AbortController();
    const reason = new Error('cancelled');
    controller.abort(reason);
    const budget = new ValidationBudget(30_000, Number.MAX_SAFE_INTEGER, controller.signal);
    expect(() => regex.search('abc', budget)).toThrow(reason);
  });

  it('observes an abort raised during matching', () => {
    let calls = 0;
    const reason = new Error('cancelled');
    const signal = {
      get aborted() {
        calls += 1;
        return calls > 10;
      },
      reason,
      addEventListener() {},
      removeEventListener() {},
    };
    const budget = new ValidationBudget(30_000, Number.MAX_SAFE_INTEGER, signal);
    expect(() => new RegexEngine('(a+)+$').search(`${'a'.repeat(40)}!`, budget)).toThrow(reason);
  });
});

const DIFFERENTIAL_PATTERNS = [
  'abc',
  '^abc$',
  '^a.c$',
  'a|b|c',
  '^(?:foo|bar)+$',
  '^[a-z]+$',
  '^[^a-z]+$',
  '^[A-Za-z0-9_-]{3,16}$',
  '^\\d{3}-\\d{4}$',
  '^\\w+@\\w+\\.\\w{2,}$',
  '\\s',
  '^\\S+$',
  '\\bword\\b',
  '\\Bor\\B',
  '^.*$',
  '^.+$',
  '^.?$',
  '^a*?b',
  '^(a+)+b$',
  '^(ab|a)(bc|c)$',
  '^(a)\\1$',
  '^(?<x>.)\\k<x>$',
  '(.)\\1',
  '^(?:(a)|b)*\\1$',
  'a(?=b)',
  'a(?!b)',
  '(?<=a)b',
  '(?<!a)b',
  '(?<=^.)x',
  '(?<=(.)\\1)x',
  '^\\p{L}+$',
  '^\\p{Lu}',
  '\\P{L}',
  '^\\p{N}+$',
  '\\p{Emoji_Presentation}',
  '\\p{White_Space}',
  '^[\\p{L}\\p{Nd}_]+$',
  '^[^\\p{L}]+$',
  '^\\p{gc=Ll}+$',
  '^\\p{ASCII}*$',
  '^\\u{1F600}$',
  '^\\uD83D\\uDE00$',
  '\\uD83D',
  '^[\\u{1F600}-\\u{1F64F}]+$',
  '^.$',
  '^..$',
  '^[^a]$',
  '^[\\s\\S]$',
  '^[\\d\\D]{2}$',
  '^\\x41\\u0042\\x43$',
  '^[\\t\\n\\r\\v\\f]+$',
  '^\\cJ$',
  '^\\0$',
  'a{2}',
  'a{2,}',
  'a{1,3}?b',
  '^(?:a{2}){2}$',
  '^(?:ab){1,2}?c',
  '^(a*)*$',
  '^(a|)+b$',
  '^(?:a?)+?b$',
  '[\\-\\]\\\\]',
  '^[.*+?^${}()|]+$',
  '\\$\\^\\.\\*\\+\\?\\(\\)\\[\\]\\{\\}\\|\\/',
  '^(?:(?!ab).)*$',
  '(?<=\\d{2})x',
  '^(?=.*\\d)(?=.*[a-z]).{4,}$',
  '^[\\w.-]+$',
  'é',
  'e\\u0301',
  '\\u2028',
  '(?:)',
  '^$',
  '$',
  '^',
];

const DIFFERENTIAL_TEXTS = [
  '',
  'a',
  'b',
  'ab',
  'abc',
  'aab',
  'aa',
  'aaaa',
  'abcd',
  'ABC',
  'foo',
  'foobar',
  'barfoo',
  'a word here',
  'sword',
  'world order',
  'user_1',
  'ab',
  'x',
  'ax',
  'aax',
  'xx',
  '12x',
  '123-4567',
  'me@example.com',
  ' ',
  '\t\n',
  'line\nbreak',
  '\r',
  '\u2028',
  '\u00a0',
  '\u001c',
  '\ufeff',
  'é',
  'e\u0301',
  'Ünïcödé',
  '中文',
  '١٢٣',
  '😀',
  '😀😀',
  '😀x',
  'x😀',
  '\uD83D',
  '\uDE00',
  '\uDE00\uD83D',
  'a\uD83Db',
  'aac',
  'abab',
  'ababc',
  'abc1',
  'pass1word',
  'ABC',
  '.*+?',
  '$^.*+?()[]{}|/',
  '-]\\',
  '\u0000',
  '\n',
  '\t\n\r\u000b\u000c',
  '😃🙏',
];

// V8 can retry a failed u-mode search inside a surrogate pair; the spec only starts at code point boundaries.
function nativeSearch(pattern: string, text: string): boolean {
  const native = new RegExp(pattern, 'uy');
  for (let start = 0; start <= text.length;) {
    native.lastIndex = start;
    if (native.test(text)) return true;
    if (start === text.length) return false;
    start += (text.codePointAt(start) as number) > 0xffff ? 2 : 1;
  }
  return false;
}

describe('differential against native RegExp with the u flag', () => {
  it.each(DIFFERENTIAL_PATTERNS)('%s', (pattern) => {
    const engine = new RegexEngine(pattern);
    for (const text of DIFFERENTIAL_TEXTS) {
      expect(engine.search(text, generous()), JSON.stringify(text)).toBe(
        nativeSearch(pattern, text),
      );
    }
  });

  it('agrees on randomly generated patterns', () => {
    let seed = 0x2545f491;
    const random = (limit: number): number => {
      seed ^= seed << 13;
      seed ^= seed >>> 17;
      seed ^= seed << 5;
      return (seed >>> 0) % limit;
    };
    const atoms = ['a', 'b', '.', '[ab]', '[^a]', '\\d', '\\w', '\\s', '😀', '\\p{L}', '\\P{L}'];
    const assertions = ['^', '$', '\\b', '\\B'];
    const quantifiers = ['', '', '', '*', '+', '?', '{1,2}', '*?', '+?', '??', '{0,2}?', '{2}'];
    const texts = ['', 'a', 'ab', 'ba', 'aab', 'a b', 'b1a', '😀a', 'a😀😀', '\nab', 'abab', 'é1'];
    const term = (depth: number, groups: { count: number }): string => {
      const roll = random(10);
      if (roll < 1) return assertions[random(assertions.length)] as string;
      if (roll < 2 && groups.count > 0) return `\\${1 + random(groups.count)}`;
      if (roll < 4 && depth < 3) {
        const kinds = ['(', '(?:', '(?=', '(?!', '(?<=', '(?<!'];
        const kind = kinds[random(kinds.length)] as string;
        if (kind === '(') groups.count += 1;
        const body = alternation(depth + 1, groups);
        const quantifier = kind === '(' ? quantifiers[random(quantifiers.length)] : '';
        return `${kind}${body})${quantifier}`;
      }
      return (atoms[random(atoms.length)] as string) + quantifiers[random(quantifiers.length)];
    };
    const sequence = (depth: number, groups: { count: number }): string => {
      let text = '';
      const length = 1 + random(4);
      for (let index = 0; index < length; index += 1) text += term(depth, groups);
      return text;
    };
    const alternation = (depth: number, groups: { count: number }): string => {
      const parts = [sequence(depth, groups)];
      if (random(4) === 0) parts.push(sequence(depth, groups));
      return parts.join('|');
    };
    let compared = 0;
    for (let index = 0; index < 600; index += 1) {
      const pattern = alternation(0, { count: 0 });
      try {
        new RegExp(pattern, 'u');
      } catch {
        continue;
      }
      const engine = new RegexEngine(pattern);
      for (const text of texts) {
        expect(engine.search(text, generous()), `${pattern} on ${JSON.stringify(text)}`).toBe(
          nativeSearch(pattern, text),
        );
      }
      compared += 1;
    }
    expect(compared).toBeGreaterThan(400);
  });
});
