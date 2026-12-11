const MAX_DECIMAL_DIGITS = 4096;
const MAX_EXPONENT_DIGITS = 15;
const PRICE_ADJUSTED_LIMIT = 30;
const DECIMAL_LEXEME = /^(-?)([0-9]+)(?:\.([0-9]+))?(?:[eE]([+-]?)([0-9]+))?$/;
const PRICE_LEXEME = /^[0-9]+(?:\.[0-9]+)?(?:[eE][+-]?[0-9]+)?$/;

export class ExactDecimalError extends Error {
  constructor() {
    super('Invalid exact decimal.');
    this.name = 'ExactDecimalError';
  }
}

interface DecimalParts {
  readonly negative: boolean;
  readonly digits: string;
  readonly exponent: number;
}

function stripLeadingZeros(digits: string): string {
  let start = 0;
  while (start < digits.length && digits.charCodeAt(start) === 0x30) start += 1;
  return digits.slice(start);
}

function stripTrailingZeros(digits: string): string {
  let end = digits.length;
  while (end > 0 && digits.charCodeAt(end - 1) === 0x30) end -= 1;
  return digits.slice(0, end);
}

function decimalParts(lexeme: string): DecimalParts | null {
  const match = DECIMAL_LEXEME.exec(lexeme);
  if (match === null) return null;
  const integer = match[2] ?? '';
  const fraction = match[3] ?? '';
  const written = stripLeadingZeros(match[5] ?? '');
  // A longer exponent exceeds any digit count a string can hold, so it never cancels out.
  if (written.length > MAX_EXPONENT_DIGITS) return null;
  const magnitude = written === '' ? 0 : Number(written);
  const exponent = (match[4] === '-' ? -magnitude : magnitude) - fraction.length;
  return {
    negative: match[1] === '-',
    digits: stripLeadingZeros(integer + fraction),
    exponent: exponent === 0 ? 0 : exponent,
  };
}

function powerOfTen(exponent: number): bigint {
  return 10n ** BigInt(exponent);
}

function powMod(base: bigint, exponent: number, modulus: bigint): bigint {
  let result = 1n % modulus;
  let square = base % modulus;
  let remaining = exponent;
  while (remaining > 0) {
    if (remaining % 2 === 1) result = (result * square) % modulus;
    remaining = Math.floor(remaining / 2);
    if (remaining > 0) square = (square * square) % modulus;
  }
  return result;
}

export class ExactDecimal {
  readonly sign: -1 | 0 | 1;
  readonly significand: bigint;
  readonly exponent: number;
  readonly #digitCount: number;

  private constructor(parts: DecimalParts) {
    const significant = stripTrailingZeros(parts.digits);
    if (significant === '') {
      this.sign = 0;
      this.significand = 0n;
      this.exponent = 0;
      this.#digitCount = 0;
    } else {
      this.sign = parts.negative ? -1 : 1;
      this.significand = BigInt(significant);
      this.exponent = parts.exponent + parts.digits.length - significant.length;
      this.#digitCount = significant.length;
    }
    Object.freeze(this);
  }

  static parse(lexeme: string): ExactDecimal {
    const parts = decimalParts(lexeme);
    if (parts === null) throw new ExactDecimalError();
    return new ExactDecimal(parts);
  }

  static parseStrictSchemaNumber(lexeme: string): ExactDecimal {
    if (lexeme.length > MAX_DECIMAL_DIGITS) throw new ExactDecimalError();
    const parts = decimalParts(lexeme);
    if (parts === null || Math.abs(parts.exponent) > MAX_DECIMAL_DIGITS) {
      throw new ExactDecimalError();
    }
    const binary = Number(lexeme);
    if (!Number.isFinite(binary) || (binary === 0 && parts.digits !== '')) {
      throw new ExactDecimalError();
    }
    return new ExactDecimal(parts);
  }

  static fromJsonNumber(number: {
    readonly lexeme: string;
    readonly isInteger: boolean;
  }): ExactDecimal {
    return number.isInteger
      ? ExactDecimal.parse(number.lexeme)
      : ExactDecimal.parseStrictSchemaNumber(number.lexeme);
  }

  static fromInteger(value: number): ExactDecimal {
    if (!Number.isSafeInteger(value)) throw new ExactDecimalError();
    return ExactDecimal.parse(String(value));
  }

  static validatePriceString(value: string): string | null {
    if (typeof value !== 'string' || !PRICE_LEXEME.test(value)) return null;
    const parts = decimalParts(value);
    if (parts === null) return null;
    const adjusted = parts.exponent + Math.max(parts.digits.length, 1) - 1;
    return adjusted >= -PRICE_ADJUSTED_LIMIT && adjusted <= PRICE_ADJUSTED_LIMIT ? value : null;
  }

  get isZero(): boolean {
    return this.sign === 0;
  }

  isInteger(): boolean {
    return this.sign === 0 || this.exponent >= 0;
  }

  equals(other: ExactDecimal): boolean {
    return (
      this.sign === other.sign &&
      this.significand === other.significand &&
      this.exponent === other.exponent
    );
  }

  compare(other: ExactDecimal): -1 | 0 | 1 {
    if (this.sign !== other.sign) return this.sign < other.sign ? -1 : 1;
    if (this.sign === 0) return 0;
    const order = this.#compareMagnitude(other);
    return this.sign > 0 ? order : order === 0 ? 0 : order < 0 ? 1 : -1;
  }

  isMultipleOf(divisor: ExactDecimal): boolean {
    if (divisor.sign === 0) return false;
    if (this.sign === 0) return true;
    const shift = this.exponent - divisor.exponent;
    if (shift < 0) return false;
    const modulus = divisor.significand;
    const scale = powMod(10n, shift, modulus);
    return ((this.significand % modulus) * scale) % modulus === 0n;
  }

  hashKey(): string {
    if (this.sign === 0) return '0';
    return `${this.sign < 0 ? '-' : ''}${this.significand.toString()}e${String(this.exponent)}`;
  }

  #compareMagnitude(other: ExactDecimal): -1 | 0 | 1 {
    const left = this.exponent + this.#digitCount;
    const right = other.exponent + other.#digitCount;
    if (left !== right) return left < right ? -1 : 1;
    const shift = this.exponent - other.exponent;
    const leftValue = shift > 0 ? this.significand * powerOfTen(shift) : this.significand;
    const rightValue = shift < 0 ? other.significand * powerOfTen(-shift) : other.significand;
    return leftValue === rightValue ? 0 : leftValue < rightValue ? -1 : 1;
  }
}
