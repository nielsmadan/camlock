import { readFileSync } from 'node:fs';
import { describe, expect, it } from 'vitest';
import { ExactDecimal, ExactDecimalError } from '../src/internal/decimal.js';

const strict = (lexeme: string) => ExactDecimal.parseStrictSchemaNumber(lexeme);

interface PriceCase {
  name: string;
  responses: { model: { body: { data: { pricing: Record<string, unknown> } } } };
  expected: { pricing: Record<string, string | null> };
}

const openrouter = JSON.parse(
  readFileSync(new URL('../../spec/fixtures/openrouter.json', import.meta.url), 'utf8'),
) as { model_info_responses: PriceCase[] };

describe('ExactDecimal', () => {
  it('compares decimals exactly', () => {
    expect(strict('1').equals(strict('1.0'))).toBe(true);
    expect(strict('1').equals(strict('1e0'))).toBe(true);
    expect(strict('1').equals(strict('10e-1'))).toBe(true);
    expect(strict('-0').equals(strict('0'))).toBe(true);
    expect(strict('0.0').equals(strict('0e5'))).toBe(true);
    expect(strict('0.1').equals(strict('0.10000000000000001'))).toBe(false);
    expect(strict('0.1').compare(strict('0.10000000000000001'))).toBe(-1);
    expect(strict('-2').compare(strict('-1'))).toBe(-1);
    expect(strict('-1').compare(strict('-2'))).toBe(1);
    expect(strict('1e2').compare(strict('99.999'))).toBe(1);
    expect(strict('-0.5').compare(strict('0'))).toBe(-1);
    expect(strict('0').compare(strict('-0.0'))).toBe(0);
    expect(strict('12.50').compare(strict('1.25e1'))).toBe(0);
    expect(strict('123').compare(strict('124'))).toBe(-1);
  });

  it('produces canonical hash keys', () => {
    const keys = ['1', '1.0', '1e0', '10e-1', '0.1e1'].map((lexeme) => strict(lexeme).hashKey());
    expect(new Set(keys).size).toBe(1);
    expect(
      ['-0', '0', '0.0', '0e10', '-0.00e-3'].map((lexeme) => strict(lexeme).hashKey()),
    ).toEqual(['0', '0', '0', '0', '0']);
    expect(strict('-1.5').hashKey()).not.toBe(strict('1.5').hashKey());
  });

  it('detects integers exactly', () => {
    expect(strict('1.0').isInteger()).toBe(true);
    expect(strict('1e2').isInteger()).toBe(true);
    expect(strict('15e-1').isInteger()).toBe(false);
    expect(strict('1.5').isInteger()).toBe(false);
    expect(strict('0e-5').isInteger()).toBe(true);
    expect(strict('8192.0').isInteger()).toBe(true);
  });

  it('checks multipleOf with exact arithmetic', () => {
    expect(strict('0.07').isMultipleOf(strict('0.01'))).toBe(true);
    expect(strict('0.075').isMultipleOf(strict('0.01'))).toBe(false);
    expect(strict('10').isMultipleOf(strict('2.5'))).toBe(true);
    expect(strict('-7.5').isMultipleOf(strict('2.5'))).toBe(true);
    expect(strict('0').isMultipleOf(strict('0.3'))).toBe(true);
    expect(strict('1').isMultipleOf(strict('0'))).toBe(false);
    expect(strict('1e-5').isMultipleOf(strict('1e-4'))).toBe(false);
    expect(ExactDecimal.parse('1e1000000').isMultipleOf(strict('5'))).toBe(true);
    expect(ExactDecimal.parse('1e1000000').isMultipleOf(strict('3'))).toBe(false);
  });

  it('enforces the schema number limits before building the significand', () => {
    expect(() => strict('1e-400')).toThrow(ExactDecimalError);
    expect(() => strict('1e309')).toThrow(ExactDecimalError);
    expect(() => strict('1e-4096')).toThrow(ExactDecimalError);
    expect(() => strict('1e-9999999999')).toThrow(ExactDecimalError);
    expect(() => strict('0e5000')).toThrow(ExactDecimalError);
    expect(() => strict(`1.${'0'.repeat(4095)}`)).toThrow(ExactDecimalError);
    expect(strict(`1.${'0'.repeat(4094)}`).equals(strict('1'))).toBe(true);
    expect(strict('0e4096').isZero).toBe(true);
    expect(strict('1e-300').isZero).toBe(false);
    const started = Date.now();
    expect(() => strict('1'.repeat(10_000_000))).toThrow(ExactDecimalError);
    expect(Date.now() - started).toBeLessThan(1000);
  });

  it('rejects lexemes that are not decimal numbers', () => {
    for (const lexeme of ['', '1.', '.5', '+1', '1e', '0x10', 'NaN', 'Infinity', ' 1', '1_0']) {
      expect(() => ExactDecimal.parse(lexeme)).toThrow(ExactDecimalError);
      expect(() => strict(lexeme)).toThrow(ExactDecimalError);
    }
    expect(() => ExactDecimal.parse('1e9999999999999999')).toThrow(ExactDecimalError);
  });

  it('keeps integer lexemes unbounded and float lexemes bounded', () => {
    const big = `1${'0'.repeat(400)}`;
    expect(ExactDecimal.fromJsonNumber({ lexeme: big, isInteger: true }).isInteger()).toBe(true);
    expect(() => ExactDecimal.fromJsonNumber({ lexeme: `${big}.0`, isInteger: false })).toThrow(
      ExactDecimalError,
    );
    expect(ExactDecimal.fromInteger(3).equals(strict('3.0'))).toBe(true);
    expect(() => ExactDecimal.fromInteger(1.5)).toThrow(ExactDecimalError);
  });
});

describe('ExactDecimal.validatePriceString', () => {
  it('returns valid prices verbatim', () => {
    for (const price of ['0', '0.00', '2e-7', '1E30', '12.5e-1', '1e-30', '10e29', '0.000001']) {
      expect(ExactDecimal.validatePriceString(price)).toBe(price);
    }
  });

  it('rejects out-of-range adjusted exponents', () => {
    for (const price of ['0e999', '1e31', '1e-31', '100e29', '1e99999999999999999999999']) {
      expect(ExactDecimal.validatePriceString(price)).toBeNull();
    }
  });

  it.each([
    'exponent_prices',
    'out_of_range_prices',
    'special_price_strings',
    'signed_and_padded_prices',
    'non_ascii_and_partial_prices',
  ])('matches the %s fixture', (name) => {
    const fixture = openrouter.model_info_responses.find((item) => item.name === name);
    expect(fixture).toBeDefined();
    const pricing = fixture?.responses.model.body.data.pricing ?? {};
    const expected = fixture?.expected.pricing ?? {};
    expect(Object.keys(pricing).sort()).toEqual(Object.keys(expected).sort());
    for (const [field, value] of Object.entries(pricing)) {
      const actual = typeof value === 'string' ? ExactDecimal.validatePriceString(value) : null;
      expect(actual, field).toBe(expected[field]);
    }
  });
});
