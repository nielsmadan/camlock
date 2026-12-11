export const RegexDirection = { FORWARD: 1, BACKWARD: -1 } as const;
export type RegexDirection = (typeof RegexDirection)[keyof typeof RegexDirection];

export const RegexAnchor = { START: 0, END: 1, WORD_BOUNDARY: 2, NOT_WORD_BOUNDARY: 3 } as const;
export type RegexAnchor = (typeof RegexAnchor)[keyof typeof RegexAnchor];

export type RegexNode =
  | { readonly kind: 'empty' }
  | { readonly kind: 'scalar'; readonly value: number }
  | { readonly kind: 'any' }
  | { readonly kind: 'set'; readonly set: ScalarSet }
  | { readonly kind: 'sequence'; readonly terms: readonly RegexNode[] }
  | { readonly kind: 'alternation'; readonly alternatives: readonly RegexNode[] }
  | { readonly kind: 'capture'; readonly body: RegexNode; readonly index: number }
  | { readonly kind: 'quantified'; readonly quantified: RegexQuantified }
  | { readonly kind: 'backreference'; readonly group: number }
  | { readonly kind: 'namedBackreference'; readonly name: string }
  | { readonly kind: 'anchor'; readonly anchor: RegexAnchor }
  | {
      readonly kind: 'lookaround';
      readonly body: RegexNode;
      readonly ahead: boolean;
      readonly negated: boolean;
    };

export interface RegexQuantified {
  readonly body: RegexNode;
  readonly min: number;
  readonly max: number | null;
  readonly greedy: boolean;
  readonly capturesStart: number;
  readonly capturesEnd: number;
}

export interface PropertyTest {
  readonly matcher: RegExp;
  readonly negated: boolean;
}

export function propertyMatches(test: PropertyTest, value: number): boolean {
  return test.matcher.test(String.fromCodePoint(value)) !== test.negated;
}

export const MAX_SCALAR = 0x10ffff;

// Ranges are flat [low0, high0, low1, high1, ...] pairs, sorted and merged.
export type ScalarRanges = readonly number[];

export class ScalarSet {
  readonly ranges: ScalarRanges;
  readonly properties: readonly PropertyTest[];
  readonly negated: boolean;

  constructor(
    ranges: ScalarRanges = [],
    properties: readonly PropertyTest[] = [],
    negated = false,
  ) {
    this.ranges = normalizeRanges(ranges);
    this.properties = properties;
    this.negated = negated;
  }

  contains(value: number): boolean {
    return (this.#rangesContain(value) || this.#propertiesContain(value)) !== this.negated;
  }

  #propertiesContain(value: number): boolean {
    for (const property of this.properties) {
      if (propertyMatches(property, value)) return true;
    }
    return false;
  }

  #rangesContain(value: number): boolean {
    const ranges = this.ranges;
    let low = 0;
    let high = ranges.length >> 1;
    while (low < high) {
      const middle = (low + high) >> 1;
      if (value < (ranges[2 * middle] as number)) {
        high = middle;
      } else if (value > (ranges[2 * middle + 1] as number)) {
        low = middle + 1;
      } else {
        return true;
      }
    }
    return false;
  }
}

export function normalizeRanges(ranges: ScalarRanges): number[] {
  const count = ranges.length >> 1;
  const order: number[] = [];
  for (let index = 0; index < count; index += 1) order.push(index);
  order.sort((left, right) => (ranges[2 * left] as number) - (ranges[2 * right] as number));
  const merged: number[] = [];
  for (const index of order) {
    const low = ranges[2 * index] as number;
    const high = ranges[2 * index + 1] as number;
    const last = merged.length - 1;
    if (last > 0 && low <= (merged[last] as number) + 1) {
      merged[last] = Math.max(merged[last] as number, high);
    } else {
      merged.push(low, high);
    }
  }
  return merged;
}

export function complementRanges(ranges: ScalarRanges): number[] {
  const result: number[] = [];
  let next = 0;
  const normalized = normalizeRanges(ranges);
  for (let index = 0; index < normalized.length; index += 2) {
    const low = normalized[index] as number;
    if (low > next) result.push(next, low - 1);
    next = (normalized[index + 1] as number) + 1;
  }
  if (next <= MAX_SCALAR) result.push(next, MAX_SCALAR);
  return result;
}

export const DIGIT_RANGES: ScalarRanges = [0x30, 0x39];
export const WORD_RANGES: ScalarRanges = [0x30, 0x39, 0x41, 0x5a, 0x5f, 0x5f, 0x61, 0x7a];
export const SPACE_RANGES: ScalarRanges = [
  0x09, 0x0d, 0x20, 0x20, 0xa0, 0xa0, 0x1680, 0x1680, 0x2000, 0x200a, 0x2028, 0x2029, 0x202f,
  0x202f, 0x205f, 0x205f, 0x3000, 0x3000, 0xfeff, 0xfeff,
];

export function isRegexWordScalar(value: number): boolean {
  return (
    (value >= 0x30 && value <= 0x39) ||
    (value >= 0x41 && value <= 0x5a) ||
    value === 0x5f ||
    (value >= 0x61 && value <= 0x7a)
  );
}

export function isRegexLineTerminator(value: number): boolean {
  return value === 0x0a || value === 0x0d || value === 0x2028 || value === 0x2029;
}
