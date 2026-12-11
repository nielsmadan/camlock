import { CamlockError, ErrorCode } from '../../errors.js';
import { hasProperty, lookupProperty } from './properties.js';
import {
  complementRanges,
  DIGIT_RANGES,
  MAX_SCALAR,
  RegexAnchor,
  ScalarSet,
  SPACE_RANGES,
  WORD_RANGES,
  type PropertyTest,
  type RegexNode,
  type ScalarRanges,
} from './syntax.js';

export const MAX_PARSER_DEPTH = 64;
export const MAX_PARSER_NODES = 65536;
export const MAX_QUANTIFIER_COUNT = 2 ** 31 - 1;

const BACKSLASH = 0x5c;
const EMPTY: RegexNode = { kind: 'empty' };

export interface ParsedRegex {
  readonly node: RegexNode;
  readonly captureCount: number;
  readonly names: ReadonlyMap<string, number>;
}

type ClassAtom = { readonly scalar: number } | { readonly set: ScalarSet };

interface Braces {
  readonly min: number;
  readonly max: number | null;
  readonly end: number;
}

function invalid(): CamlockError {
  return new CamlockError(ErrorCode.INVALID_SCHEMA);
}

function code(character: string): number {
  return character.charCodeAt(0);
}

function decimalDigit(value: number | undefined): number | null {
  return value !== undefined && value >= 0x30 && value <= 0x39 ? value - 0x30 : null;
}

function hexDigit(value: number | undefined): number | null {
  if (value === undefined) return null;
  if (value >= 0x30 && value <= 0x39) return value - 0x30;
  if (value >= 0x41 && value <= 0x46) return value - 0x37;
  if (value >= 0x61 && value <= 0x66) return value - 0x57;
  return null;
}

function isAsciiLetter(value: number): boolean {
  return (value >= 0x41 && value <= 0x5a) || (value >= 0x61 && value <= 0x7a);
}

function isSurrogate(value: number): boolean {
  return value >= 0xd800 && value <= 0xdfff;
}

const SHORTHANDS = /* @__PURE__ */ new Map<number, () => ScalarRanges>([
  [code('d'), () => DIGIT_RANGES],
  [code('D'), () => complementRanges(DIGIT_RANGES)],
  [code('w'), () => WORD_RANGES],
  [code('W'), () => complementRanges(WORD_RANGES)],
  [code('s'), () => SPACE_RANGES],
  [code('S'), () => complementRanges(SPACE_RANGES)],
]);

const CONTROL_ESCAPES = /* @__PURE__ */ new Map<number, number>([
  [code('t'), 0x09],
  [code('n'), 0x0a],
  [code('v'), 0x0b],
  [code('f'), 0x0c],
  [code('r'), 0x0d],
]);

function codePoints(pattern: string): number[] {
  const scalars: number[] = [];
  for (let index = 0; index < pattern.length;) {
    const value = pattern.codePointAt(index) as number;
    scalars.push(value);
    index += value > 0xffff ? 2 : 1;
  }
  return scalars;
}

export function parseRegex(pattern: string): ParsedRegex {
  return new RegexParser(pattern).parse();
}

class RegexParser {
  readonly #scalars: readonly number[];
  #index = 0;
  #depth = 0;
  #nodes = 0;
  #largestBackreference = 0;
  readonly #namedReferences: string[] = [];
  #captureCount = 0;
  readonly #names = new Map<string, number>();

  constructor(pattern: string) {
    this.#scalars = codePoints(pattern);
  }

  parse(): ParsedRegex {
    const node = this.#parseDisjunction();
    if (
      this.#index !== this.#scalars.length ||
      this.#largestBackreference > this.#captureCount ||
      !this.#namedReferences.every((name) => this.#names.has(name))
    ) {
      throw invalid();
    }
    return { node, captureCount: this.#captureCount, names: this.#names };
  }

  #peek(offset = 0): number | undefined {
    return this.#scalars[this.#index + offset];
  }

  #next(): number {
    const value = this.#peek();
    if (value === undefined) throw invalid();
    this.#index += 1;
    return value;
  }

  #eat(character: string): boolean {
    if (this.#peek() !== code(character)) return false;
    this.#index += 1;
    return true;
  }

  #expect(character: string): void {
    if (!this.#eat(character)) throw invalid();
  }

  #counted(node: RegexNode): RegexNode {
    this.#nodes += 1;
    if (this.#nodes > MAX_PARSER_NODES) throw invalid();
    return node;
  }

  #parseDisjunction(): RegexNode {
    this.#depth += 1;
    try {
      if (this.#depth > MAX_PARSER_DEPTH) throw invalid();
      const alternatives = [this.#parseAlternative()];
      while (this.#eat('|')) alternatives.push(this.#parseAlternative());
      return alternatives.length === 1
        ? (alternatives[0] as RegexNode)
        : this.#counted({ kind: 'alternation', alternatives });
    } finally {
      this.#depth -= 1;
    }
  }

  #parseAlternative(): RegexNode {
    const terms: RegexNode[] = [];
    for (;;) {
      const value = this.#peek();
      if (value === undefined || value === code('|') || value === code(')')) break;
      terms.push(this.#parseTerm());
    }
    if (terms.length === 0) return EMPTY;
    if (terms.length === 1) return terms[0] as RegexNode;
    return this.#counted({ kind: 'sequence', terms });
  }

  #parseTerm(): RegexNode {
    const capturesBefore = this.#captureCount;
    const atom = this.#parseAtom();
    const quantifier = this.#parseQuantifier();
    if (quantifier === null) return atom;
    if (atom.kind === 'anchor' || atom.kind === 'lookaround') throw invalid();
    const greedy = !this.#eat('?');
    return this.#counted({
      kind: 'quantified',
      quantified: {
        body: atom,
        min: quantifier.min,
        max: quantifier.max,
        greedy,
        capturesStart: capturesBefore,
        capturesEnd: this.#captureCount,
      },
    });
  }

  #parseQuantifier(): { readonly min: number; readonly max: number | null } | null {
    if (this.#eat('*')) return { min: 0, max: null };
    if (this.#eat('+')) return { min: 1, max: null };
    if (this.#eat('?')) return { min: 0, max: 1 };
    if (this.#peek() !== code('{')) return null;
    const braces = this.#scanBraces();
    if (braces === null) return null;
    this.#index = braces.end;
    if (braces.max !== null && braces.max < braces.min) throw invalid();
    return { min: braces.min, max: braces.max };
  }

  #scanBraces(): Braces | null {
    const cursor = { value: this.#index + 1 };
    const min = this.#scanNumber(cursor);
    if (min === null) return null;
    let max: number | null = min;
    if (this.#scalars[cursor.value] === code(',')) {
      cursor.value += 1;
      max = this.#scanNumber(cursor);
    }
    if (this.#scalars[cursor.value] !== code('}')) return null;
    return { min, max, end: cursor.value + 1 };
  }

  #scanNumber(cursor: { value: number }): number | null {
    const start = cursor.value;
    let value = 0;
    for (;;) {
      const digit = decimalDigit(this.#scalars[cursor.value]);
      if (digit === null) break;
      value = Math.min(MAX_QUANTIFIER_COUNT, value * 10 + digit);
      cursor.value += 1;
    }
    return cursor.value > start ? value : null;
  }

  #parseAtom(): RegexNode {
    const value = this.#next();
    switch (value) {
      case code('.'):
        return { kind: 'any' };
      case code('^'):
        return { kind: 'anchor', anchor: RegexAnchor.START };
      case code('$'):
        return { kind: 'anchor', anchor: RegexAnchor.END };
      case code('('):
        return this.#parseGroup();
      case code('['):
        return this.#counted({ kind: 'set', set: this.#parseClass() });
      case BACKSLASH:
        return this.#parseAtomEscape();
      case code('*'):
      case code('+'):
      case code('?'):
        throw invalid();
      case code('{'): {
        this.#index -= 1;
        if (this.#scanBraces() !== null) throw invalid();
        this.#index += 1;
        return this.#counted({ kind: 'scalar', value });
      }
      default:
        return this.#counted({ kind: 'scalar', value });
    }
  }

  #parseGroup(): RegexNode {
    if (!this.#eat('?')) return this.#parseCapture();
    if (this.#eat(':')) return this.#closeGroup(this.#parseDisjunction());
    if (this.#eat('=') || this.#eat('!')) {
      return this.#parseLookaround(true);
    }
    this.#expect('<');
    if (this.#eat('=') || this.#eat('!')) {
      return this.#parseLookaround(false);
    }
    const name = this.#parseGroupName();
    if (this.#names.has(name)) throw invalid();
    this.#names.set(name, this.#captureCount + 1);
    return this.#parseCapture();
  }

  #parseLookaround(ahead: boolean): RegexNode {
    const negated = this.#scalars[this.#index - 1] === code('!');
    const body = this.#closeGroup(this.#parseDisjunction());
    return this.#counted({ kind: 'lookaround', body, ahead, negated });
  }

  #parseCapture(): RegexNode {
    this.#captureCount += 1;
    const index = this.#captureCount;
    const body = this.#closeGroup(this.#parseDisjunction());
    return this.#counted({ kind: 'capture', body, index });
  }

  #closeGroup(node: RegexNode): RegexNode {
    this.#expect(')');
    return node;
  }

  #parseGroupName(): string {
    let name = '';
    for (;;) {
      const value = this.#peek();
      if (value === undefined || value === code('>')) break;
      this.#index += 1;
      if (isSurrogate(value) || !isGroupNameScalar(value, name.length === 0)) throw invalid();
      name += String.fromCodePoint(value);
    }
    this.#expect('>');
    if (name.length === 0) throw invalid();
    return name;
  }

  #parseAtomEscape(): RegexNode {
    const value = this.#next();
    if (value === code('b')) return { kind: 'anchor', anchor: RegexAnchor.WORD_BOUNDARY };
    if (value === code('B')) return { kind: 'anchor', anchor: RegexAnchor.NOT_WORD_BOUNDARY };
    if (value >= code('1') && value <= code('9')) {
      this.#index -= 1;
      const cursor = { value: this.#index };
      const group = this.#scanNumber(cursor) ?? 0;
      this.#index = cursor.value;
      this.#largestBackreference = Math.max(this.#largestBackreference, group);
      return this.#counted({ kind: 'backreference', group });
    }
    if (value === code('k')) {
      this.#expect('<');
      const name = this.#parseGroupName();
      this.#namedReferences.push(name);
      return this.#counted({ kind: 'namedBackreference', name });
    }
    this.#index -= 1;
    const set = this.#parseSetEscape();
    if (set !== null) return this.#counted({ kind: 'set', set });
    return this.#counted({ kind: 'scalar', value: this.#parseCharacterEscape() });
  }

  #parseSetEscape(): ScalarSet | null {
    const value = this.#peek();
    if (value === undefined) throw invalid();
    const shorthand = SHORTHANDS.get(value);
    if (shorthand !== undefined) {
      this.#index += 1;
      return new ScalarSet(shorthand());
    }
    if (value !== code('p') && value !== code('P')) return null;
    this.#index += 1;
    const property: PropertyTest = {
      matcher: this.#parseProperty(),
      negated: value === code('P'),
    };
    return new ScalarSet([], [property]);
  }

  #parseProperty(): RegExp {
    this.#expect('{');
    let name = '';
    for (;;) {
      const value = this.#peek();
      if (value === undefined || value === code('}')) break;
      this.#index += 1;
      if (!(
        isAsciiLetter(value) ||
        decimalDigit(value) !== null ||
        value === code('_') ||
        value === code('=')
      )) {
        throw invalid();
      }
      name += String.fromCharCode(value);
    }
    this.#expect('}');
    const property = lookupProperty(name);
    if (property === null) throw invalid();
    return property;
  }

  #parseCharacterEscape(): number {
    const value = this.#next();
    const control = CONTROL_ESCAPES.get(value);
    if (control !== undefined) return control;
    switch (value) {
      case code('0'):
        if (decimalDigit(this.#peek()) !== null) throw invalid();
        return 0;
      case code('x'):
        return this.#parseHex(2);
      case code('u'):
        return this.#parseUnicodeEscape();
      case code('c'): {
        const letter = this.#next();
        if (!isAsciiLetter(letter)) throw invalid();
        return letter % 32;
      }
      default:
        if (isAsciiLetter(value) || decimalDigit(value) !== null) throw invalid();
        return value;
    }
  }

  #parseUnicodeEscape(): number {
    if (this.#eat('{')) {
      let value = 0;
      let digits = 0;
      for (;;) {
        const digit = hexDigit(this.#peek());
        if (digit === null) break;
        this.#index += 1;
        digits += 1;
        value = value * 16 + digit;
        if (value > MAX_SCALAR) throw invalid();
      }
      if (digits === 0) throw invalid();
      this.#expect('}');
      return value;
    }
    const lead = this.#parseHex(4);
    if (
      lead < 0xd800 ||
      lead > 0xdbff ||
      this.#peek() !== BACKSLASH ||
      this.#peek(1) !== code('u')
    ) {
      return lead;
    }
    const saved = this.#index;
    this.#index += 2;
    const trail = this.#tryParseHex(4);
    if (trail !== null && trail >= 0xdc00 && trail <= 0xdfff) {
      return 0x10000 + ((lead - 0xd800) << 10) + (trail - 0xdc00);
    }
    this.#index = saved;
    return lead;
  }

  #tryParseHex(count: number): number | null {
    let value = 0;
    for (let offset = 0; offset < count; offset += 1) {
      const digit = hexDigit(this.#peek());
      if (digit === null) return null;
      this.#index += 1;
      value = value * 16 + digit;
    }
    return value;
  }

  #parseHex(count: number): number {
    const value = this.#tryParseHex(count);
    if (value === null) throw invalid();
    return value;
  }

  #parseClass(): ScalarSet {
    const negated = this.#eat('^');
    const ranges: number[] = [];
    const properties: PropertyTest[] = [];
    while (!this.#eat(']')) {
      this.#counted(EMPTY);
      const first = this.#parseClassAtom();
      const after = this.#peek(1);
      if (this.#peek() !== code('-') || after === undefined || after === code(']')) {
        if ('scalar' in first) {
          ranges.push(first.scalar, first.scalar);
        } else {
          for (const bound of first.set.ranges) ranges.push(bound);
          properties.push(...first.set.properties);
        }
        continue;
      }
      this.#index += 1;
      const second = this.#parseClassAtom();
      if (!('scalar' in first) || !('scalar' in second) || first.scalar > second.scalar) {
        throw invalid();
      }
      ranges.push(first.scalar, second.scalar);
    }
    return new ScalarSet(ranges, properties, negated);
  }

  #parseClassAtom(): ClassAtom {
    const value = this.#next();
    if (value !== BACKSLASH) return { scalar: value };
    const escaped = this.#peek();
    if (escaped === undefined) throw invalid();
    if (escaped === code('b')) {
      this.#index += 1;
      return { scalar: 0x08 };
    }
    if (escaped === code('-')) {
      this.#index += 1;
      return { scalar: escaped };
    }
    const set = this.#parseSetEscape();
    if (set !== null) return { set };
    return { scalar: this.#parseCharacterEscape() };
  }
}

function isGroupNameScalar(value: number, first: boolean): boolean {
  if (value === code('$') || value === code('_')) return true;
  if (first) return hasProperty('ID_Start', value);
  return hasProperty('ID_Continue', value) || value === 0x200c || value === 0x200d;
}
