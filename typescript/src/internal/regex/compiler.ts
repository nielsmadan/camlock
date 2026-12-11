import { CamlockError, ErrorCode } from '../../errors.js';
import {
  RegexAnchor,
  RegexDirection,
  type RegexNode,
  type RegexQuantified,
  type ScalarSet,
} from './syntax.js';

export const MAX_INSTRUCTIONS = 65536;
export const UNBOUNDED = Number.MAX_SAFE_INTEGER;

// Scalar tests: >= 0 is a literal code point, TEST_ANY is `.`, and <= -2 is set (-2 - test).
export const TEST_ANY = -1;

export const Op = {
  CONSUME: 0,
  REPEAT_SINGLE: 1,
  SPLIT: 2,
  JUMP: 3,
  SAVE: 4,
  CLEAR: 5,
  LOOP_ENTER: 6,
  LOOP_HEAD: 7,
  LOOP_TAIL: 8,
  ANCHOR: 9,
  BACKREFERENCE: 10,
  LOOKAROUND: 11,
  LOOKAROUND_END: 12,
  MATCH: 13,
} as const;
export type Op = (typeof Op)[keyof typeof Op];

export interface RegexInstruction {
  readonly op: Op;
  readonly a: number;
  readonly b: number;
}

export interface RegexLoop {
  readonly min: number;
  readonly max: number;
  readonly greedy: boolean;
  readonly counter: number;
  readonly start: number;
  readonly head: number;
  readonly body: number;
  readonly exit: number;
}

export interface RegexSingleRepeat {
  readonly test: number;
  readonly min: number;
  readonly max: number;
  readonly greedy: boolean;
  readonly direction: RegexDirection;
}

export interface RegexLook {
  readonly negated: boolean;
  readonly continuation: number;
}

export interface RegexProgram {
  readonly instructions: readonly RegexInstruction[];
  readonly sets: readonly ScalarSet[];
  readonly loops: readonly RegexLoop[];
  readonly repeats: readonly RegexSingleRepeat[];
  readonly looks: readonly RegexLook[];
  readonly captureCount: number;
  readonly anchoredStart: boolean;
  readonly registerCount: number;
  readonly branchSites: number;
}

function startsAnchored(node: RegexNode): boolean {
  if (node.kind === 'anchor') return node.anchor === RegexAnchor.START;
  if (node.kind === 'sequence') {
    const first = node.terms[0];
    return first !== undefined && startsAnchored(first);
  }
  return false;
}

export function compileProgram(
  node: RegexNode,
  captureCount: number,
  names: ReadonlyMap<string, number>,
): RegexProgram {
  const compiler = new RegexCompiler(captureCount, names);
  compiler.emit(node, RegexDirection.FORWARD);
  compiler.append(Op.MATCH);
  return compiler.finish(startsAnchored(node));
}

class RegexCompiler {
  readonly #instructions: RegexInstruction[] = [];
  readonly #sets: ScalarSet[] = [];
  readonly #loops: RegexLoop[] = [];
  readonly #repeats: RegexSingleRepeat[] = [];
  readonly #looks: RegexLook[] = [];
  readonly #captureCount: number;
  readonly #names: ReadonlyMap<string, number>;
  #splitCount = 0;

  constructor(captureCount: number, names: ReadonlyMap<string, number>) {
    this.#captureCount = captureCount;
    this.#names = names;
  }

  finish(anchoredStart: boolean): RegexProgram {
    return {
      instructions: this.#instructions,
      sets: this.#sets,
      loops: this.#loops,
      repeats: this.#repeats,
      looks: this.#looks,
      captureCount: this.#captureCount,
      anchoredStart,
      registerCount: 2 * this.#captureCount + 2 * this.#loops.length,
      branchSites:
        this.#splitCount + this.#loops.length + this.#repeats.length + this.#looks.length,
    };
  }

  append(op: Op, a = 0, b = 0): number {
    if (this.#instructions.length >= MAX_INSTRUCTIONS) {
      throw new CamlockError(ErrorCode.INVALID_SCHEMA);
    }
    if (op === Op.SPLIT) this.#splitCount += 1;
    this.#instructions.push({ op, a, b });
    return this.#instructions.length - 1;
  }

  #patch(index: number, op: Op, a: number, b = 0): void {
    this.#instructions[index] = { op, a, b };
  }

  get #next(): number {
    return this.#instructions.length;
  }

  emit(node: RegexNode, direction: RegexDirection): void {
    switch (node.kind) {
      case 'empty':
        return;
      case 'scalar':
        this.append(Op.CONSUME, node.value, direction);
        return;
      case 'any':
        this.append(Op.CONSUME, TEST_ANY, direction);
        return;
      case 'set':
        this.append(Op.CONSUME, this.#addSet(node.set), direction);
        return;
      case 'sequence': {
        const terms = direction === RegexDirection.FORWARD ? node.terms : [...node.terms].reverse();
        for (const term of terms) this.emit(term, direction);
        return;
      }
      case 'alternation':
        this.#emitAlternation(node.alternatives, direction);
        return;
      case 'capture':
        this.#emitCapture(node.body, node.index, direction);
        return;
      case 'quantified':
        this.#emitQuantified(node.quantified, direction);
        return;
      case 'backreference':
        this.append(Op.BACKREFERENCE, node.group, direction);
        return;
      case 'namedBackreference':
        this.append(Op.BACKREFERENCE, this.#names.get(node.name) ?? 0, direction);
        return;
      case 'anchor':
        this.append(Op.ANCHOR, node.anchor);
        return;
      case 'lookaround':
        this.#emitLookaround(node.body, node.ahead, node.negated);
        return;
    }
  }

  #addSet(set: ScalarSet): number {
    this.#sets.push(set);
    return -2 - (this.#sets.length - 1);
  }

  #emitAlternation(alternatives: readonly RegexNode[], direction: RegexDirection): void {
    const jumps: number[] = [];
    const last = alternatives.length - 1;
    for (let index = 0; index < last; index += 1) {
      const split = this.append(Op.SPLIT);
      this.emit(alternatives[index] as RegexNode, direction);
      jumps.push(this.append(Op.JUMP));
      this.#patch(split, Op.SPLIT, split + 1, this.#next);
    }
    const final = alternatives[last];
    if (final !== undefined) this.emit(final, direction);
    for (const jump of jumps) this.#patch(jump, Op.JUMP, this.#next);
  }

  #emitCapture(body: RegexNode, index: number, direction: RegexDirection): void {
    const start = 2 * (index - 1);
    const forward = direction === RegexDirection.FORWARD;
    this.append(Op.SAVE, forward ? start : start + 1);
    this.emit(body, direction);
    this.append(Op.SAVE, forward ? start + 1 : start);
  }

  #emitQuantified(quantified: RegexQuantified, direction: RegexDirection): void {
    const max = quantified.max ?? UNBOUNDED;
    if (max === 0) return;
    const test = this.#singleTest(quantified.body);
    if (test !== null) {
      this.#repeats.push({
        test,
        min: quantified.min,
        max,
        greedy: quantified.greedy,
        direction,
      });
      this.append(Op.REPEAT_SINGLE, this.#repeats.length - 1);
      return;
    }
    if (quantified.min === 1 && max === 1) {
      this.emit(quantified.body, direction);
      return;
    }
    this.#emitLoop(quantified, max, direction);
  }

  #singleTest(node: RegexNode): number | null {
    switch (node.kind) {
      case 'scalar':
        return node.value;
      case 'any':
        return TEST_ANY;
      case 'set':
        return this.#addSet(node.set);
      default:
        return null;
    }
  }

  #emitLoop(quantified: RegexQuantified, max: number, direction: RegexDirection): void {
    const loop = this.#loops.length;
    const counter = 2 * this.#captureCount + 2 * loop;
    this.#loops.push({
      min: 0,
      max: 0,
      greedy: false,
      counter,
      start: counter + 1,
      head: 0,
      body: 0,
      exit: 0,
    });
    this.append(Op.LOOP_ENTER, loop);
    const head = this.append(Op.LOOP_HEAD, loop);
    const body = this.#next;
    this.append(Op.SAVE, counter + 1);
    if (quantified.capturesEnd > quantified.capturesStart) {
      this.append(Op.CLEAR, 2 * quantified.capturesStart, 2 * quantified.capturesEnd);
    }
    this.emit(quantified.body, direction);
    this.append(Op.LOOP_TAIL, loop);
    this.#loops[loop] = {
      min: quantified.min,
      max,
      greedy: quantified.greedy,
      counter,
      start: counter + 1,
      head,
      body,
      exit: this.#next,
    };
  }

  #emitLookaround(body: RegexNode, ahead: boolean, negated: boolean): void {
    const look = this.#looks.length;
    this.#looks.push({ negated, continuation: 0 });
    this.append(Op.LOOKAROUND, look);
    this.emit(body, ahead ? RegexDirection.FORWARD : RegexDirection.BACKWARD);
    this.append(Op.LOOKAROUND_END);
    this.#looks[look] = { negated, continuation: this.#next };
  }
}
