import type { AbortSignalLike } from '../../contracts.js';
import { CamlockError, ErrorCode } from '../../errors.js';

export const DEFAULT_REGEX_DEADLINE_MS = 3000;
export const DEFAULT_REGEX_MAX_STEPS = 50_000_000;

export class ValidationBudget {
  readonly deadline: number;
  readonly maxSteps: number;
  readonly #signal: AbortSignalLike | undefined;
  readonly #now: () => number;
  #steps = 0;

  constructor(
    deadlineMs: number,
    maxSteps: number,
    signal?: AbortSignalLike,
    now: () => number = () => performance.now(),
  ) {
    this.#now = now;
    this.#signal = signal;
    this.deadline = now() + deadlineMs;
    this.maxSteps = maxSteps;
  }

  get steps(): number {
    return this.#steps;
  }

  get isExpired(): boolean {
    return this.#steps > this.maxSteps || this.#now() >= this.deadline;
  }

  remainingMs(): number {
    return Math.max(0, this.deadline - this.#now());
  }

  check(): void {
    const signal = this.#signal;
    if (signal?.aborted === true) {
      throw signal.reason;
    }
    if (this.#steps > this.maxSteps || this.#now() >= this.deadline) {
      throw new CamlockError(ErrorCode.TIMEOUT);
    }
  }

  record(steps: number): void {
    this.#steps += steps;
  }

  consume(steps = 1): void {
    this.record(steps);
    this.check();
  }
}
