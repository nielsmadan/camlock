import type {
  AbortSignalLike,
  FetchLike,
  FetchRequestInit,
  FetchSignalLike,
  HeadersLike,
  ReadableStreamLike,
  ReadableStreamReaderLike,
  ResponseLike,
} from '../contracts.js';
import { CamlockError, ErrorCode } from '../errors.js';
import { hasLoneSurrogate, stripUnicodeWhitespace } from './text.js';

export const MAX_RESPONSE_BODY_BYTES = 16 * 1024 * 1024;
export const MAX_URL_LENGTH = 65536;
export const MAX_TRANSPORT_TIMEOUT_SECONDS = 1e9;
export const MAX_TIMER_DELAY_MS = 2_147_483_647;

export type HttpMethod = 'GET' | 'POST' | 'DELETE';

export interface HttpRequest {
  readonly method: HttpMethod;
  readonly url: string;
  readonly headers: Readonly<Record<string, string>>;
  readonly body?: string | undefined;
  readonly timeout: number;
  readonly signal?: AbortSignalLike | undefined;
  readonly fetch?: FetchLike | null | undefined;
}

export type BodyFailure =
  typeof ErrorCode.TIMEOUT | typeof ErrorCode.NETWORK_ERROR | typeof ErrorCode.INVALID_RESPONSE;

export interface HttpResponse {
  readonly status: number;
  readonly headers: HeadersLike;
  readonly body: Uint8Array | null;
  readonly failure: BodyFailure | null;
}

const HEX = '0123456789ABCDEF';
const encoder = /* @__PURE__ */ new TextEncoder();

function isUnreservedByte(byte: number): boolean {
  return (
    (byte >= 0x41 && byte <= 0x5a) ||
    (byte >= 0x61 && byte <= 0x7a) ||
    (byte >= 0x30 && byte <= 0x39) ||
    byte === 0x2d ||
    byte === 0x2e ||
    byte === 0x5f ||
    byte === 0x7e
  );
}

function percentEncode(
  text: string,
  safe: (byte: number) => boolean,
  spaceAsPlus: boolean,
): string {
  if (hasLoneSurrogate(text)) throw new CamlockError(ErrorCode.INVALID_REQUEST);
  let encoded = '';
  for (const byte of encoder.encode(text)) {
    if (safe(byte)) encoded += String.fromCharCode(byte);
    else if (spaceAsPlus && byte === 0x20) encoded += '+';
    else encoded += `%${HEX.charAt(byte >> 4)}${HEX.charAt(byte & 0x0f)}`;
  }
  return encoded;
}

export function percentEncodePath(path: string): string {
  return percentEncode(
    path,
    (byte) => isUnreservedByte(byte) || byte === 0x2f || byte === 0x3a,
    false,
  );
}

export function percentEncodeQueryValue(value: string): string {
  return percentEncode(value, isUnreservedByte, true);
}

export type QueryItems = readonly (readonly [name: string, value: string])[];

export function requestURL(base: string, path: string, query: QueryItems = []): string {
  const address = `${base}/${percentEncodePath(path)}`;
  const queryText = query
    .map(([name, value]) => `${percentEncodeQueryValue(name)}=${percentEncodeQueryValue(value)}`)
    .join('&');
  if (address.length > MAX_URL_LENGTH || queryText.length > MAX_URL_LENGTH) {
    throw new CamlockError(ErrorCode.INVALID_REQUEST);
  }
  return query.length === 0 ? address : `${address}?${queryText}`;
}

function asciiLower(text: string): string {
  return text.replace(/[A-Z]/g, (letter) => String.fromCharCode(letter.charCodeAt(0) | 0x20));
}

function headerValue(headers: HeadersLike, name: string): string | null {
  try {
    const value = headers.get(name);
    return typeof value === 'string' ? value : null;
  } catch {
    return null;
  }
}

export function hasIdentityContentEncoding(headers: HeadersLike): boolean {
  const value = headerValue(headers, 'Content-Encoding');
  if (value === null) return true;
  return value
    .split(',')
    .every((token) => asciiLower(stripUnicodeWhitespace(token)) === 'identity');
}

const RETRY_AFTER = /^[0-9]+(?:\.[0-9]+)?$/;

export function parseRetryAfter(headers: HeadersLike): number | null {
  const value = headerValue(headers, 'Retry-After');
  if (value === null) return null;
  const text = stripUnicodeWhitespace(value);
  if (!RETRY_AFTER.test(text)) return null;
  const seconds = Number(text);
  return Number.isFinite(seconds) ? seconds : null;
}

function declaredLengthTooLarge(headers: HeadersLike): boolean {
  const value = headerValue(headers, 'Content-Length');
  if (value === null) return false;
  const text = stripUnicodeWhitespace(value);
  return /^[0-9]+$/.test(text) && Number(text) > MAX_RESPONSE_BODY_BYTES;
}

const BASE64_VALUES: ReadonlyMap<number, number> = /* @__PURE__ */ new Map(
  Array.from('ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/', (ch, index) => [
    ch.charCodeAt(0),
    index,
  ]),
);

export function decodeBase64(text: string): Uint8Array | null {
  if (text.length % 4 !== 0) return null;
  let padding = 0;
  while (padding < text.length && text.charCodeAt(text.length - 1 - padding) === 0x3d) {
    padding += 1;
  }
  if (padding > 2) return null;
  const length = text.length - padding;
  const output = new Uint8Array(Math.floor((length * 6) / 8));
  let accumulator = 0;
  let bits = 0;
  let offset = 0;
  for (let index = 0; index < length; index += 1) {
    const sextet = BASE64_VALUES.get(text.charCodeAt(index));
    if (sextet === undefined) return null;
    accumulator = ((accumulator << 6) | sextet) & 0xffffff;
    bits += 6;
    if (bits >= 8) {
      bits -= 8;
      output[offset] = (accumulator >> bits) & 0xff;
      offset += 1;
    }
  }
  return output;
}

export function littleEndianFloat32s(bytes: Uint8Array): (number | null)[] {
  const view = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
  const numbers: (number | null)[] = [];
  for (let offset = 0; offset + 4 <= bytes.byteLength; offset += 4) {
    const number = view.getFloat32(offset, true);
    numbers.push(Number.isFinite(number) ? number : null);
  }
  return numbers;
}

const STOPPED: unique symbol = Symbol('stopped');

class Session {
  readonly #signal: AbortSignalLike | undefined;
  readonly #controller: AbortController | null;
  readonly #phaseMs: number;
  #handle: ReturnType<typeof setTimeout> | undefined;
  #remainingMs = 0;
  #stopped = false;
  #timedOut = false;
  #rejectPending: ((reason: unknown) => void) | null = null;
  readonly #onAbort = (): void => {
    this.#stop();
  };

  constructor(timeoutSeconds: number, signal: AbortSignalLike | undefined) {
    this.#signal = signal;
    this.#controller = typeof AbortController === 'function' ? new AbortController() : null;
    this.#phaseMs = Math.min(timeoutSeconds, MAX_TRANSPORT_TIMEOUT_SECONDS) * 1000;
    signal?.addEventListener('abort', this.#onAbort, { once: true });
  }

  get fetchSignal(): FetchSignalLike | undefined {
    return this.#controller?.signal;
  }

  get callerAborted(): boolean {
    return this.#signal?.aborted === true;
  }

  get timedOut(): boolean {
    return this.#timedOut;
  }

  get stopped(): boolean {
    return this.#stopped;
  }

  startPhase(): void {
    this.#clearTimer();
    if (this.#stopped) return;
    this.#remainingMs = this.#phaseMs;
    this.#arm();
  }

  #arm(): void {
    const delay = Math.min(this.#remainingMs, MAX_TIMER_DELAY_MS);
    this.#handle = setTimeout(() => {
      this.#handle = undefined;
      this.#remainingMs -= delay;
      if (this.#remainingMs > 0) {
        this.#arm();
        return;
      }
      this.#timedOut = true;
      this.#stop();
    }, delay);
  }

  #clearTimer(): void {
    if (this.#handle !== undefined) clearTimeout(this.#handle);
    this.#handle = undefined;
  }

  #stop(): void {
    if (this.#stopped) return;
    this.#stopped = true;
    this.#clearTimer();
    try {
      this.#controller?.abort(this.callerAborted ? this.#signal?.reason : undefined);
    } catch {
      // The transport can still settle if abort itself throws.
    }
    this.#rejectPending?.(STOPPED);
  }

  guard<T>(start: () => Promise<T>): Promise<T> {
    return new Promise<T>((resolve, reject) => {
      if (this.#stopped) {
        reject(STOPPED);
        return;
      }
      this.#rejectPending = reject;
      let pending: Promise<T>;
      try {
        pending = start();
      } catch (error) {
        reject(error);
        return;
      }
      Promise.resolve(pending).then(resolve, reject);
    }).finally(() => {
      this.#rejectPending = null;
    });
  }

  dispose(): void {
    this.#clearTimer();
    this.#signal?.removeEventListener('abort', this.#onAbort);
  }
}

function abortReason(signal: AbortSignalLike | undefined): unknown {
  return signal?.reason;
}

interface Cancellable {
  cancel?(reason?: unknown): Promise<unknown>;
}

function cancelQuietly(target: Cancellable | null | undefined): boolean {
  try {
    if (typeof target?.cancel !== 'function') return false;
    Promise.resolve(target.cancel()).catch(() => undefined);
    return true;
  } catch {
    return false;
  }
}

function cancelResponse(response: unknown): void {
  try {
    cancelQuietly((response as Partial<ResponseLike> | null | undefined)?.body);
  } catch {
    // The response is discarded even if its adapter fails to provide a stream.
  }
}

function releaseReader(reader: ReadableStreamReaderLike | null): void {
  try {
    reader?.releaseLock?.();
  } catch {
    // Preserve the request's outcome if the adapter fails to release its reader.
  }
}

interface BodyOutcome {
  readonly body: Uint8Array | null;
  readonly failure: BodyFailure | null;
}

function isUint8Array(value: unknown): value is Uint8Array {
  return Object.prototype.toString.call(value) === '[object Uint8Array]';
}

function isArrayBuffer(value: unknown): value is ArrayBuffer {
  return Object.prototype.toString.call(value) === '[object ArrayBuffer]';
}

function concatenate(chunks: readonly Uint8Array[], total: number): Uint8Array {
  if (chunks.length === 1 && chunks[0] !== undefined) return chunks[0];
  const output = new Uint8Array(total);
  let offset = 0;
  for (const chunk of chunks) {
    output.set(chunk, offset);
    offset += chunk.byteLength;
  }
  return output;
}

function bodyFailure(session: Session, signal: AbortSignalLike | undefined): BodyOutcome {
  if (session.callerAborted) throw abortReason(signal);
  return { body: null, failure: session.timedOut ? ErrorCode.TIMEOUT : ErrorCode.NETWORK_ERROR };
}

const REJECTED: BodyOutcome = { body: null, failure: ErrorCode.INVALID_RESPONSE };

async function readStream(
  stream: ReadableStreamLike,
  session: Session,
  signal: AbortSignalLike | undefined,
): Promise<BodyOutcome> {
  let reader: ReadableStreamReaderLike | null = null;
  let complete = false;
  try {
    reader = stream.getReader();
    if (reader === null) return REJECTED;
    const active = reader;
    const chunks: Uint8Array[] = [];
    let total = 0;
    for (;;) {
      session.startPhase();
      const { done, value } = await session.guard(() => active.read());
      if (done) break;
      if (!isUint8Array(value)) return REJECTED;
      if (total + value.byteLength > MAX_RESPONSE_BODY_BYTES) return REJECTED;
      if (value.byteLength > 0) chunks.push(new Uint8Array(value));
      total += value.byteLength;
    }
    complete = true;
    return { body: concatenate(chunks, total), failure: null };
  } catch {
    return bodyFailure(session, signal);
  } finally {
    const cancelled = !complete && cancelQuietly(reader);
    releaseReader(reader);
    if (!complete && !cancelled) cancelQuietly(stream);
  }
}

async function readBuffered(
  response: ResponseLike,
  session: Session,
  signal: AbortSignalLike | undefined,
): Promise<BodyOutcome> {
  try {
    const { arrayBuffer } = response;
    if (typeof arrayBuffer !== 'function') return REJECTED;
    session.startPhase();
    const buffer = await session.guard(() => arrayBuffer.call(response));
    if (!isArrayBuffer(buffer)) return REJECTED;
    if (buffer.byteLength > MAX_RESPONSE_BODY_BYTES) return REJECTED;
    return { body: new Uint8Array(buffer), failure: null };
  } catch {
    return bodyFailure(session, signal);
  }
}

async function readBody(
  response: ResponseLike,
  headers: HeadersLike,
  session: Session,
  signal: AbortSignalLike | undefined,
): Promise<BodyOutcome> {
  if (!hasIdentityContentEncoding(headers) || declaredLengthTooLarge(headers)) {
    cancelResponse(response);
    return REJECTED;
  }
  try {
    const stream = response.body;
    if (stream !== null && stream !== undefined && typeof stream.getReader === 'function') {
      return readStream(stream, session, signal);
    }
    return readBuffered(response, session, signal);
  } catch {
    return bodyFailure(session, signal);
  }
}

function resolveFetch(custom: FetchLike | null | undefined): FetchLike | undefined {
  if (custom !== null && custom !== undefined) return custom;
  const global = (globalThis as { readonly fetch?: unknown }).fetch;
  return typeof global === 'function' ? (global as FetchLike) : undefined;
}

function responseMetadata(value: unknown): Pick<ResponseLike, 'status' | 'type' | 'headers'> {
  if (value !== null && typeof value === 'object') {
    try {
      const { status, type, headers } = value as Partial<ResponseLike>;
      if (typeof status === 'number' && typeof headers?.get === 'function') {
        return { status, type, headers };
      }
    } catch {
      throw new CamlockError(ErrorCode.INVALID_RESPONSE);
    }
  }
  throw new CamlockError(ErrorCode.INVALID_RESPONSE);
}

export async function sendHttp(request: HttpRequest): Promise<HttpResponse> {
  const { signal } = request;
  if (signal?.aborted === true) throw abortReason(signal);
  if (!(request.timeout > 0)) throw new CamlockError(ErrorCode.INVALID_REQUEST);
  const fetchFn = resolveFetch(request.fetch);
  if (fetchFn === undefined) throw new CamlockError(ErrorCode.NETWORK_ERROR);
  const session = new Session(request.timeout, signal);
  try {
    const init: FetchRequestInit = {
      method: request.method,
      headers: request.headers,
      redirect: 'manual',
      ...(request.body === undefined ? {} : { body: request.body }),
      ...(session.fetchSignal === undefined ? {} : { signal: session.fetchSignal }),
    };
    let response: unknown;
    session.startPhase();
    try {
      response = await session.guard(() =>
        Promise.resolve(fetchFn(request.url, init)).then((late) => {
          if (session.stopped) cancelResponse(late);
          return late;
        }),
      );
    } catch {
      if (session.callerAborted) throw abortReason(signal);
      throw new CamlockError(session.timedOut ? ErrorCode.TIMEOUT : ErrorCode.NETWORK_ERROR);
    }
    if (session.callerAborted) {
      cancelResponse(response);
      throw abortReason(signal);
    }
    const { status, type, headers } = responseMetadata(response);
    if (type === 'opaqueredirect' || status === 0) {
      cancelResponse(response);
      throw new CamlockError(ErrorCode.PROVIDER_ERROR, { statusCode: null });
    }
    if (!Number.isInteger(status) || status < 100 || status > 599) {
      cancelResponse(response);
      throw new CamlockError(ErrorCode.INVALID_RESPONSE);
    }
    const outcome = await readBody(response as ResponseLike, headers, session, signal);
    if (session.callerAborted) throw abortReason(signal);
    return { status, headers, body: outcome.body, failure: outcome.failure };
  } finally {
    session.dispose();
  }
}
