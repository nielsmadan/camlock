import { CamlockError, ErrorCode } from '../../errors.js';
import { DEFAULT_REGEX_DEADLINE_MS, DEFAULT_REGEX_MAX_STEPS, ValidationBudget } from './budget.js';
import { compileProgram, Op, TEST_ANY, type RegexProgram } from './compiler.js';
import { parseRegex } from './parser.js';
import { isRegexLineTerminator, isRegexWordScalar, RegexAnchor, type ScalarSet } from './syntax.js';

export class RegexEngine {
  readonly program: RegexProgram;

  constructor(pattern: string) {
    const parsed = parseRegex(pattern);
    this.program = compileProgram(parsed.node, parsed.captureCount, parsed.names);
  }

  search(text: string, budget?: ValidationBudget): boolean {
    const active =
      budget ?? new ValidationBudget(DEFAULT_REGEX_DEADLINE_MS, DEFAULT_REGEX_MAX_STEPS);
    active.check();
    const machine = new RegexMachine(this.program, text, active);
    try {
      if (this.program.anchoredStart) return machine.run(0);
      for (let start = 0; start <= text.length;) {
        if (machine.run(start)) return true;
        if (start === text.length) break;
        start += (text.codePointAt(start) as number) > 0xffff ? 2 : 1;
      }
      return false;
    } finally {
      active.record(machine.pendingSteps);
    }
  }
}

export function compileRegex(pattern: string): RegexEngine {
  return new RegexEngine(pattern);
}

const PROCEED = 0;
const FAIL = 1;
const MATCH = 2;
type Outcome = typeof PROCEED | typeof FAIL | typeof MATCH;

const BRANCH = 0;
const LOOKAROUND = 1;
const GREEDY = 2;
const LAZY = 3;

export const MIN_FRAMES = 256_000;
export const MAX_FRAMES = 1 << 20;
export const MIN_UNDO = 1 << 18;
export const MAX_UNDO = 1 << 22;
const INITIAL_CAPACITY = 1024;

function grown(array: Int32Array<ArrayBuffer>): Int32Array<ArrayBuffer> {
  const next = new Int32Array(array.length * 2);
  next.set(array);
  return next;
}
export const CHECK_INTERVAL = 64;

function isHighSurrogate(unit: number): boolean {
  return unit >= 0xd800 && unit <= 0xdbff;
}

function isLowSurrogate(unit: number): boolean {
  return unit >= 0xdc00 && unit <= 0xdfff;
}

function width(value: number): number {
  return value > 0xffff ? 2 : 1;
}

function timeout(): CamlockError {
  return new CamlockError(ErrorCode.TIMEOUT);
}

// Positions are UTF-16 offsets that always sit on code point boundaries.
class RegexMachine {
  readonly #program: RegexProgram;
  readonly #text: string;
  readonly #length: number;
  readonly #sets: readonly ScalarSet[];
  readonly #budget: ValidationBudget;
  readonly #frameLimit: number;
  readonly #undoLimit: number;
  readonly #initialRegisters: readonly number[];
  readonly #registers: number[];
  readonly #stamps: number[];
  #undoRegister = new Int32Array(INITIAL_CAPACITY);
  #undoValue = new Int32Array(INITIAL_CAPACITY);
  #undoTop = 0;
  #frameKind = new Int32Array(INITIAL_CAPACITY);
  #framePc = new Int32Array(INITIAL_CAPACITY);
  #framePos = new Int32Array(INITIAL_CAPACITY);
  #frameAux = new Int32Array(INITIAL_CAPACITY);
  #frameUndo = new Int32Array(INITIAL_CAPACITY);
  #frameGeneration = new Float64Array(INITIAL_CAPACITY);
  #frameTop = 0;
  readonly #barriers: number[] = [];
  #generation = 0;
  #pc = 0;
  #pos = 0;
  pendingSteps = 0;

  constructor(program: RegexProgram, text: string, budget: ValidationBudget) {
    this.#program = program;
    this.#text = text;
    this.#length = text.length;
    this.#sets = program.sets;
    this.#budget = budget;
    // Linear matches keep one frame per branch site per position; only growth beyond that is pathological.
    this.#frameLimit = Math.min(
      MAX_FRAMES,
      Math.max(MIN_FRAMES, (text.length + 1) * Math.max(1, program.branchSites)),
    );
    this.#undoLimit = Math.min(MAX_UNDO, Math.max(MIN_UNDO, 4 * this.#frameLimit));
    const initial = new Array<number>(program.registerCount).fill(0);
    for (let slot = 0; slot < 2 * program.captureCount; slot += 1) initial[slot] = -1;
    this.#initialRegisters = initial;
    this.#registers = initial.slice();
    this.#stamps = new Array<number>(initial.length).fill(0);
  }

  run(start: number): boolean {
    const registers = this.#registers;
    const initial = this.#initialRegisters;
    this.#tick(registers.length);
    for (let slot = 0; slot < registers.length; slot += 1) {
      registers[slot] = initial[slot] as number;
    }
    this.#undoTop = 0;
    this.#frameTop = 0;
    this.#barriers.length = 0;
    this.#pc = 0;
    this.#pos = start;
    for (;;) {
      this.#tick(1);
      const outcome = this.#execute();
      if (outcome === PROCEED) continue;
      if (outcome === MATCH) return true;
      if (!this.#backtrack()) return false;
    }
  }

  #tick(count: number): void {
    this.pendingSteps += count;
    if (this.pendingSteps >= CHECK_INTERVAL) {
      const steps = this.pendingSteps;
      this.pendingSteps = 0;
      this.#budget.consume(steps);
    }
  }

  #execute(): Outcome {
    const program = this.#program;
    const instruction = program.instructions[this.#pc];
    if (instruction === undefined) throw timeout();
    switch (instruction.op) {
      case Op.CONSUME: {
        const next = this.#advance(instruction.a, instruction.b, this.#pos);
        if (next < 0) return FAIL;
        this.#pos = next;
        this.#pc += 1;
        return PROCEED;
      }
      case Op.REPEAT_SINGLE:
        return this.#repeatSingle(instruction.a);
      case Op.SPLIT:
        this.#push(BRANCH, instruction.b, this.#pos, 0);
        this.#pc = instruction.a;
        return PROCEED;
      case Op.JUMP:
        this.#pc = instruction.a;
        return PROCEED;
      case Op.SAVE:
        this.#write(instruction.a, this.#pos);
        this.#pc += 1;
        return PROCEED;
      case Op.CLEAR: {
        this.#tick(instruction.b - instruction.a);
        const registers = this.#registers;
        for (let slot = instruction.a; slot < instruction.b; slot += 1) {
          if (registers[slot] !== -1) this.#write(slot, -1);
        }
        this.#pc += 1;
        return PROCEED;
      }
      case Op.LOOP_ENTER:
        this.#write(this.#loop(instruction.a).counter, 0);
        this.#pc += 1;
        return PROCEED;
      case Op.LOOP_HEAD:
        this.#loopHead(instruction.a);
        return PROCEED;
      case Op.LOOP_TAIL:
        return this.#loopTail(instruction.a);
      case Op.ANCHOR:
        if (!this.#anchorHolds(instruction.a)) return FAIL;
        this.#pc += 1;
        return PROCEED;
      case Op.BACKREFERENCE:
        return this.#backreference(instruction.a, instruction.b);
      case Op.LOOKAROUND: {
        const look = program.looks[instruction.a];
        if (look === undefined) throw timeout();
        this.#push(LOOKAROUND, look.continuation, this.#pos, look.negated ? 1 : 0);
        this.#barriers.push(this.#frameTop - 1);
        this.#pc += 1;
        return PROCEED;
      }
      case Op.LOOKAROUND_END:
        return this.#finishLookaround();
      case Op.MATCH:
        return MATCH;
    }
  }

  #loop(index: number) {
    const loop = this.#program.loops[index];
    if (loop === undefined) throw timeout();
    return loop;
  }

  #repeat(index: number) {
    const repeat = this.#program.repeats[index];
    if (repeat === undefined) throw timeout();
    return repeat;
  }

  #after(pos: number): number {
    if (pos >= this.#length) return -1;
    const text = this.#text;
    const unit = text.charCodeAt(pos);
    if (isHighSurrogate(unit) && pos + 1 < this.#length) {
      const trail = text.charCodeAt(pos + 1);
      if (isLowSurrogate(trail)) return 0x10000 + ((unit - 0xd800) << 10) + (trail - 0xdc00);
    }
    return unit;
  }

  #before(pos: number): number {
    if (pos <= 0) return -1;
    const text = this.#text;
    const unit = text.charCodeAt(pos - 1);
    if (isLowSurrogate(unit) && pos >= 2) {
      const lead = text.charCodeAt(pos - 2);
      if (isHighSurrogate(lead)) return 0x10000 + ((lead - 0xd800) << 10) + (unit - 0xdc00);
    }
    return unit;
  }

  #matches(test: number, value: number): boolean {
    if (test >= 0) return value === test;
    if (test === TEST_ANY) return !isRegexLineTerminator(value);
    return (this.#sets[-2 - test] as ScalarSet).contains(value);
  }

  #advance(test: number, direction: number, pos: number): number {
    const value = direction === 1 ? this.#after(pos) : this.#before(pos);
    if (value < 0 || !this.#matches(test, value)) return -1;
    return pos + direction * width(value);
  }

  #retreat(direction: number, pos: number): number {
    return direction === 1 ? pos - width(this.#before(pos)) : pos + width(this.#after(pos));
  }

  #isBoundary(pos: number): boolean {
    return !(
      pos > 0 &&
      pos < this.#length &&
      isHighSurrogate(this.#text.charCodeAt(pos - 1)) &&
      isLowSurrogate(this.#text.charCodeAt(pos))
    );
  }

  #repeatSingle(index: number): Outcome {
    const repeated = this.#repeat(index);
    const limit = repeated.greedy ? repeated.max : repeated.min;
    let cursor = this.#pos;
    let count = 0;
    let minimum = repeated.min === 0 ? cursor : -1;
    while (count < limit) {
      const next = this.#advance(repeated.test, repeated.direction, cursor);
      if (next < 0) break;
      cursor = next;
      count += 1;
      if (count === repeated.min) minimum = cursor;
      this.#tick(1);
    }
    if (count < repeated.min) return FAIL;
    if (repeated.greedy && count > repeated.min) {
      this.#push(GREEDY, this.#pc, this.#retreat(repeated.direction, cursor), minimum);
    } else if (!repeated.greedy && count < repeated.max) {
      this.#push(LAZY, this.#pc, cursor, count);
    }
    this.#pos = cursor;
    this.#pc += 1;
    return PROCEED;
  }

  #loopHead(index: number): void {
    const loop = this.#loop(index);
    const count = this.#registers[loop.counter] as number;
    if (count < loop.min) {
      this.#pc = loop.body;
    } else if (count < loop.max) {
      this.#push(BRANCH, loop.greedy ? loop.exit : loop.body, this.#pos, 0);
      this.#pc = loop.greedy ? loop.body : loop.exit;
    } else {
      this.#pc = loop.exit;
    }
  }

  #loopTail(index: number): Outcome {
    const loop = this.#loop(index);
    const count = this.#registers[loop.counter] as number;
    if (this.#pos === this.#registers[loop.start] && count >= loop.min) return FAIL;
    this.#write(loop.counter, count + 1);
    this.#pc = loop.head;
    return PROCEED;
  }

  #anchorHolds(anchor: number): boolean {
    const pos = this.#pos;
    switch (anchor) {
      case RegexAnchor.START:
        return pos === 0;
      case RegexAnchor.END:
        return pos === this.#length;
      default: {
        const before = pos > 0 && isRegexWordScalar(this.#text.charCodeAt(pos - 1));
        const after = pos < this.#length && isRegexWordScalar(this.#text.charCodeAt(pos));
        return (before !== after) === (anchor === RegexAnchor.WORD_BOUNDARY);
      }
    }
  }

  #backreference(group: number, direction: number): Outcome {
    const start = this.#registers[2 * (group - 1)] as number;
    const end = this.#registers[2 * (group - 1) + 1] as number;
    if (start < 0 || end < start) {
      this.#pc += 1;
      return PROCEED;
    }
    const length = end - start;
    const from = direction === 1 ? this.#pos : this.#pos - length;
    if (from < 0 || from + length > this.#length) return FAIL;
    const text = this.#text;
    for (let offset = 0; offset < length; offset += 1) {
      if (text.charCodeAt(from + offset) !== text.charCodeAt(start + offset)) {
        this.#tick(offset + 1);
        return FAIL;
      }
    }
    if (!this.#isBoundary(from) || !this.#isBoundary(from + length)) return FAIL;
    this.#tick(length);
    this.#pos = direction === 1 ? this.#pos + length : from;
    this.#pc += 1;
    return PROCEED;
  }

  #finishLookaround(): Outcome {
    const index = this.#barriers.pop();
    if (index === undefined) throw timeout();
    this.#frameTop = index;
    if (this.#frameAux[index] === 1) {
      this.#unwind(this.#frameUndo[index] as number);
      return FAIL;
    }
    this.#pos = this.#framePos[index] as number;
    this.#pc = this.#framePc[index] as number;
    return PROCEED;
  }

  #push(kind: number, pc: number, pos: number, aux: number): void {
    const top = this.#frameTop;
    if (top >= this.#frameLimit) throw timeout();
    if (top >= this.#framePc.length) {
      this.#frameKind = grown(this.#frameKind);
      this.#framePc = grown(this.#framePc);
      this.#framePos = grown(this.#framePos);
      this.#frameAux = grown(this.#frameAux);
      this.#frameUndo = grown(this.#frameUndo);
      const generations = new Float64Array(this.#frameGeneration.length * 2);
      generations.set(this.#frameGeneration);
      this.#frameGeneration = generations;
    }
    this.#generation += 1;
    this.#frameKind[top] = kind;
    this.#framePc[top] = pc;
    this.#framePos[top] = pos;
    this.#frameAux[top] = aux;
    this.#frameUndo[top] = this.#undoTop;
    this.#frameGeneration[top] = this.#generation;
    this.#frameTop = top + 1;
  }

  #write(register: number, value: number): void {
    const current = this.#frameTop > 0 ? (this.#frameGeneration[this.#frameTop - 1] as number) : 0;
    if (this.#stamps[register] !== current) {
      const top = this.#undoTop;
      if (top >= this.#undoLimit) throw timeout();
      if (top >= this.#undoRegister.length) {
        this.#undoRegister = grown(this.#undoRegister);
        this.#undoValue = grown(this.#undoValue);
      }
      this.#undoRegister[top] = register;
      this.#undoValue[top] = this.#registers[register] as number;
      this.#undoTop = top + 1;
      this.#stamps[register] = current;
    }
    this.#registers[register] = value;
  }

  #unwind(height: number): void {
    const registers = this.#registers;
    while (this.#undoTop > height) {
      this.#undoTop -= 1;
      registers[this.#undoRegister[this.#undoTop] as number] = this.#undoValue[
        this.#undoTop
      ] as number;
    }
  }

  #backtrack(): boolean {
    while (this.#frameTop > 0) {
      const top = this.#frameTop - 1;
      this.#frameTop = top;
      this.#tick(1);
      this.#unwind(this.#frameUndo[top] as number);
      if (
        this.#resume(
          this.#frameKind[top] as number,
          this.#framePc[top] as number,
          this.#framePos[top] as number,
          this.#frameAux[top] as number,
        )
      ) {
        return true;
      }
    }
    return false;
  }

  #resume(kind: number, pc: number, pos: number, aux: number): boolean {
    switch (kind) {
      case BRANCH:
        this.#pc = pc;
        this.#pos = pos;
        return true;
      case LOOKAROUND:
        this.#barriers.pop();
        if (aux !== 1) return false;
        this.#pc = pc;
        this.#pos = pos;
        return true;
      case GREEDY:
        return this.#resumeGreedy(pc, pos, aux);
      default:
        return this.#resumeLazy(pc, pos, aux);
    }
  }

  #repeatAt(pc: number) {
    return this.#repeat((this.#program.instructions[pc] as { readonly a: number }).a);
  }

  #resumeGreedy(pc: number, pos: number, minimum: number): boolean {
    if (pos !== minimum) {
      this.#push(GREEDY, pc, this.#retreat(this.#repeatAt(pc).direction, pos), minimum);
    }
    this.#pos = pos;
    this.#pc = pc + 1;
    return true;
  }

  #resumeLazy(pc: number, pos: number, count: number): boolean {
    const repeated = this.#repeatAt(pc);
    const next = this.#advance(repeated.test, repeated.direction, pos);
    if (next < 0) return false;
    if (count + 1 < repeated.max) this.#push(LAZY, pc, next, count + 1);
    this.#pos = next;
    this.#pc = pc + 1;
    return true;
  }
}
