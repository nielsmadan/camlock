import { afterEach, describe, expect, it, vi } from 'vitest';
import type {
  AbortSignalLike,
  FetchLike,
  FetchRequestInit,
  ReadableStreamLike,
  ResponseLike,
} from '../src/contracts.js';
import { CamlockError, ErrorCode } from '../src/errors.js';
import {
  decodeBase64,
  hasIdentityContentEncoding,
  littleEndianFloat32s,
  MAX_TIMER_DELAY_MS,
  parseRetryAfter,
  percentEncodePath,
  percentEncodeQueryValue,
  requestURL,
  sendHttp,
  type HttpRequest,
} from '../src/internal/http.js';
import { OpenRouter, type OpenRouterCall } from '../src/internal/openrouter.js';
import { Requesty } from '../src/internal/requesty.js';
import { prepareSchema, STANDARD_LIMITS } from '../src/internal/schema/index.js';
import { Vercel } from '../src/internal/vercel.js';

const encoder = new TextEncoder();
const BODY_LIMIT_BYTES = 16 * 1024 * 1024;

interface StreamControl {
  readonly stream: ReadableStreamLike;
  readonly cancelled: () => boolean;
}

type Step = Uint8Array | 'hang' | 'error' | { readonly delay: number; readonly chunk: Uint8Array };

function scriptedStream(steps: readonly Step[]): StreamControl {
  let cancelled = false;
  let index = 0;
  const stream: ReadableStreamLike = {
    cancel: () => {
      cancelled = true;
      return Promise.resolve();
    },
    getReader: () => ({
      read: () => {
        const step = steps[index];
        index += 1;
        if (step === undefined) return Promise.resolve({ done: true });
        if (step === 'hang') return new Promise(() => undefined);
        if (step === 'error') return Promise.reject(new TypeError('Bearer secret-key dropped'));
        if (step instanceof Uint8Array) return Promise.resolve({ done: false, value: step });
        return new Promise((resolve) => {
          setTimeout(() => resolve({ done: false, value: step.chunk }), step.delay);
        });
      },
      cancel: () => {
        cancelled = true;
        return Promise.resolve();
      },
    }),
  };
  return { stream, cancelled: () => cancelled };
}

interface FakeResponseOptions {
  readonly status?: number;
  readonly type?: string;
  readonly headers?: Record<string, string>;
  readonly body?: string | readonly Step[] | null;
  readonly buffer?: ArrayBuffer;
}

function fakeResponse(options: FakeResponseOptions = {}): {
  readonly response: ResponseLike;
  readonly control: StreamControl | null;
} {
  const body = options.body === undefined ? '{}' : options.body;
  const control =
    body === null ? null : scriptedStream(typeof body === 'string' ? [encoder.encode(body)] : body);
  const response: ResponseLike = {
    status: options.status ?? 200,
    ...(options.type === undefined ? {} : { type: options.type }),
    headers: new Headers(options.headers ?? {}),
    body: control?.stream ?? null,
    arrayBuffer: () => Promise.resolve(options.buffer ?? new ArrayBuffer(2)),
  };
  return { response, control };
}

function json(value: unknown): string {
  return JSON.stringify(value);
}

function respondWith(response: ResponseLike): FetchLike & { calls: [string, FetchRequestInit][] } {
  const calls: [string, FetchRequestInit][] = [];
  const fetchFn = function (this: unknown, url: string, init?: FetchRequestInit) {
    if (this !== undefined && this !== globalThis) throw new TypeError('Illegal invocation');
    if (init !== undefined) calls.push([url, init]);
    return Promise.resolve(response);
  };
  return Object.assign(fetchFn, { calls });
}

function request(fetchFn: FetchLike | null, overrides: Partial<HttpRequest> = {}): HttpRequest {
  return {
    method: 'GET',
    url: 'https://openrouter.ai/api/v1/key',
    headers: { Accept: 'application/json' },
    timeout: 5,
    fetch: fetchFn,
    ...overrides,
  };
}

async function failure(action: () => Promise<unknown>): Promise<CamlockError> {
  try {
    await action();
  } catch (error) {
    if (error instanceof CamlockError) return error;
    throw error;
  }
  throw new Error('expected a CamlockError');
}

function call(overrides: Partial<OpenRouterCall> = {}): OpenRouterCall {
  return {
    apiKey: 'sk-or-v1-synthetic',
    model: 'example/model',
    timeout: 5,
    privacy: 'standard',
    ...overrides,
  };
}

function trackingSignal(): {
  readonly signal: AbortSignalLike;
  readonly abort: (reason: unknown) => void;
  readonly listeners: () => number;
} {
  const controller = new AbortController();
  let active = 0;
  const signal: AbortSignalLike = {
    get aborted() {
      return controller.signal.aborted;
    },
    get reason() {
      return controller.signal.reason as unknown;
    },
    addEventListener: (type, listener, options) => {
      active += 1;
      controller.signal.addEventListener(type, listener, options);
    },
    removeEventListener: (type, listener) => {
      active -= 1;
      controller.signal.removeEventListener(type, listener);
    },
  };
  return { signal, abort: (reason) => controller.abort(reason), listeners: () => active };
}

afterEach(() => {
  vi.useRealTimers();
  vi.unstubAllGlobals();
});

describe('sendHttp', () => {
  it('invokes a custom fetch unbound with manual redirects', async () => {
    const fetchFn = respondWith(fakeResponse().response);
    const response = await sendHttp(request(fetchFn, { method: 'POST', body: '{}' }));
    expect(response.status).toBe(200);
    expect(new TextDecoder().decode(response.body ?? new Uint8Array())).toBe('{}');
    const [, init] = fetchFn.calls[0] ?? [];
    expect(init?.redirect).toBe('manual');
    expect(init?.method).toBe('POST');
    expect(init?.body).toBe('{}');
    expect(init?.signal).toBeDefined();
  });

  it('resolves the global fetch lazily and invokes it unbound', async () => {
    const before = respondWith(fakeResponse({ status: 201 }).response);
    vi.stubGlobal('fetch', before);
    expect((await sendHttp(request(null))).status).toBe(201);
    vi.stubGlobal('fetch', respondWith(fakeResponse({ status: 202 }).response));
    expect((await sendHttp(request(null, { fetch: undefined }))).status).toBe(202);
  });

  it('maps a missing global fetch and fetch failures to network_error without a cause', async () => {
    vi.stubGlobal('fetch', undefined);
    const missing = await failure(() => sendHttp(request(null)));
    expect(missing.code).toBe(ErrorCode.NETWORK_ERROR);
    const rejecting = await failure(() =>
      sendHttp(request(() => Promise.reject(new TypeError('Authorization: Bearer secret')))),
    );
    expect(rejecting.code).toBe(ErrorCode.NETWORK_ERROR);
    expect(rejecting.statusCode).toBeNull();
    expect(rejecting.cause).toBeUndefined();
    expect(rejecting.message).not.toContain('secret');
    const throwing = await failure(() =>
      sendHttp(
        request(() => {
          throw new TypeError('bad header');
        }),
      ),
    );
    expect(throwing.code).toBe(ErrorCode.NETWORK_ERROR);
  });

  it('treats an opaque redirect as provider_error without a status', async () => {
    for (const options of [{ status: 0, type: 'opaqueredirect' }, { status: 0 }]) {
      const error = await failure(() =>
        sendHttp(request(respondWith(fakeResponse(options).response))),
      );
      expect(error.code).toBe(ErrorCode.PROVIDER_ERROR);
      expect(error.statusCode).toBeNull();
    }
  });

  it('rejects out-of-range statuses', async () => {
    const error = await failure(() =>
      sendHttp(request(respondWith(fakeResponse({ status: 700 }).response))),
    );
    expect(error.code).toBe(ErrorCode.INVALID_RESPONSE);
  });

  it('accepts exactly 16 MiB and rejects one more byte, cancelling the stream', async () => {
    const exact = fakeResponse({
      body: [new Uint8Array(BODY_LIMIT_BYTES - 1), new Uint8Array(1)],
    });
    const accepted = await sendHttp(request(respondWith(exact.response)));
    expect(accepted.failure).toBeNull();
    expect(accepted.body?.byteLength).toBe(BODY_LIMIT_BYTES);
    expect(exact.control?.cancelled()).toBe(false);

    const over = fakeResponse({
      body: [new Uint8Array(BODY_LIMIT_BYTES), new Uint8Array(1), 'hang'],
    });
    const rejected = await sendHttp(request(respondWith(over.response)));
    expect(rejected.failure).toBe(ErrorCode.INVALID_RESPONSE);
    expect(rejected.body).toBeNull();
    expect(over.control?.cancelled()).toBe(true);
  });

  it('rejects an oversized Content-Length before reading', async () => {
    const declared = fakeResponse({
      headers: { 'Content-Length': String(BODY_LIMIT_BYTES + 1) },
      body: ['hang'],
    });
    const rejected = await sendHttp(request(respondWith(declared.response)));
    expect(rejected.failure).toBe(ErrorCode.INVALID_RESPONSE);
    expect(declared.control?.cancelled()).toBe(true);
  });

  it('falls back to arrayBuffer when the response has no stream', async () => {
    const small = fakeResponse({ body: null, buffer: encoder.encode('{"a":1}').buffer });
    const accepted = await sendHttp(request(respondWith(small.response)));
    expect(new TextDecoder().decode(accepted.body ?? new Uint8Array())).toBe('{"a":1}');
    const large = fakeResponse({
      body: null,
      buffer: new ArrayBuffer(BODY_LIMIT_BYTES + 1),
    });
    expect((await sendHttp(request(respondWith(large.response)))).failure).toBe(
      ErrorCode.INVALID_RESPONSE,
    );
  });

  it('owns bytes returned by a stream-only adapter that reuses its buffer', async () => {
    const scratch = new Uint8Array(2);
    const chunks = ['ab', 'cd'].values();
    const adapter: ResponseLike = {
      status: 200,
      headers: new Headers(),
      body: {
        getReader: () => ({
          read: () => {
            const chunk = chunks.next();
            if (chunk.done) return Promise.resolve({ done: true });
            scratch.set(encoder.encode(chunk.value));
            return Promise.resolve({ done: false, value: scratch });
          },
        }),
      },
    };
    const response = await sendHttp(request(respondWith(adapter)));
    expect(new TextDecoder().decode(response.body ?? undefined)).toBe('abcd');
  });

  it('releases the native reader after a successful read', async () => {
    const response = new Response('{}');
    const body = response.body;
    expect(body).toBeInstanceOf(ReadableStream);
    expect((await sendHttp(request(respondWith(response)))).failure).toBeNull();
    expect(body?.locked).toBe(false);
  });

  it('classifies a malformed response and catches a throwing body getter', async () => {
    const headers = new Headers();
    const missingBody = { status: 200, headers } as never;
    const unreadable: ResponseLike = {
      status: 200,
      headers,
      get body(): never {
        throw new Error('synthetic adapter failure');
      },
      arrayBuffer: () => Promise.resolve(new ArrayBuffer(0)),
    };
    expect(await sendHttp(request(respondWith(missingBody)))).toMatchObject({
      status: 200,
      failure: ErrorCode.INVALID_RESPONSE,
    });
    expect(await sendHttp(request(respondWith(unreadable)))).toMatchObject({
      status: 200,
      failure: ErrorCode.NETWORK_ERROR,
    });
  });

  it('rejects non-identity Content-Encoding and cancels the body', async () => {
    const gzip = fakeResponse({ headers: { 'Content-Encoding': 'gzip' }, body: ['hang'] });
    const rejected = await sendHttp(request(respondWith(gzip.response)));
    expect(rejected.failure).toBe(ErrorCode.INVALID_RESPONSE);
    expect(rejected.body).toBeNull();
    expect(gzip.control?.cancelled()).toBe(true);
    for (const headers of [
      { 'Content-Encoding': 'identity' },
      { 'Content-Encoding': ' IDENTITY , identity ' },
      {},
    ]) {
      const accepted = await sendHttp(request(respondWith(fakeResponse({ headers }).response)));
      expect(accepted.failure).toBeNull();
    }
  });

  it('reports a timed-out or dropped body as a failure alongside the status', async () => {
    const hanging = await sendHttp(
      request(respondWith(fakeResponse({ status: 429, body: ['hang'] }).response), {
        timeout: 0.02,
      }),
    );
    expect(hanging).toMatchObject({ status: 429, body: null, failure: ErrorCode.TIMEOUT });
    const dropped = await sendHttp(
      request(respondWith(fakeResponse({ body: [encoder.encode('{'), 'error'] }).response)),
    );
    expect(dropped).toMatchObject({ status: 200, body: null, failure: ErrorCode.NETWORK_ERROR });
  });

  it('times out while waiting for headers', async () => {
    const error = await failure(() =>
      sendHttp(request(() => new Promise(() => undefined), { timeout: 0.02 })),
    );
    expect(error.code).toBe(ErrorCode.TIMEOUT);
    expect(error.statusCode).toBeNull();
  });

  it('restarts the timer for each phase', async () => {
    vi.useFakeTimers();
    const chunk = encoder.encode(' ');
    const slow = fakeResponse({
      body: [
        { delay: 40, chunk },
        { delay: 40, chunk },
        { delay: 40, chunk },
        encoder.encode('{}'),
      ],
    });
    const pending = sendHttp(request(respondWith(slow.response), { timeout: 0.08 }));
    await vi.advanceTimersByTimeAsync(120);
    const response = await pending;
    expect(response.failure).toBeNull();
    expect(new TextDecoder().decode(response.body ?? new Uint8Array())).toBe('   {}');
  });

  it('does not fire a huge timeout immediately', async () => {
    const delayed: FetchLike = () =>
      new Promise((resolve) => {
        setTimeout(() => resolve(fakeResponse().response), 30);
      });
    expect((await sendHttp(request(delayed, { timeout: 1e9 }))).status).toBe(200);
    expect((await sendHttp(request(delayed, { timeout: 1e300 }))).status).toBe(200);
  });

  it('clamps timer delays and re-arms until the full timeout elapses', async () => {
    vi.useFakeTimers();
    const spy = vi.spyOn(globalThis, 'setTimeout');
    let settled: unknown = 'pending';
    sendHttp(request(() => new Promise(() => undefined), { timeout: 3e6 })).then(
      (value) => (settled = value),
      (error: unknown) => (settled = error),
    );
    await vi.advanceTimersByTimeAsync(0);
    const delays = spy.mock.calls.map(([, delay]) => delay ?? 0);
    expect(Math.max(...delays)).toBeLessThanOrEqual(MAX_TIMER_DELAY_MS);
    await vi.advanceTimersByTimeAsync(MAX_TIMER_DELAY_MS);
    expect(settled).toBe('pending');
    await vi.advanceTimersByTimeAsync(3e9 - MAX_TIMER_DELAY_MS);
    expect(settled).toBeInstanceOf(CamlockError);
    expect((settled as CamlockError).code).toBe(ErrorCode.TIMEOUT);
    spy.mockRestore();
  });

  it('rethrows the reason of a pre-aborted caller signal without calling fetch', async () => {
    const reason = new Error('caller stop');
    const fetchFn = vi.fn(respondWith(fakeResponse().response));
    await expect(sendHttp(request(fetchFn, { signal: AbortSignal.abort(reason) }))).rejects.toBe(
      reason,
    );
    expect(fetchFn).not.toHaveBeenCalled();
  });

  it('rethrows the reason of a mid-flight abort and removes its listener', async () => {
    const tracking = trackingSignal();
    const reason = new Error('caller stop');
    let seen: AbortSignalLike | undefined;
    const pending = sendHttp(
      request(
        (_url, init) => {
          seen = init?.signal;
          return new Promise(() => undefined);
        },
        { signal: tracking.signal },
      ),
    );
    await Promise.resolve();
    expect(tracking.listeners()).toBe(1);
    tracking.abort(reason);
    await expect(pending).rejects.toBe(reason);
    expect(tracking.listeners()).toBe(0);
    expect(seen?.aborted).toBe(true);
  });

  it('rethrows an abort during the body read even for error statuses', async () => {
    const tracking = trackingSignal();
    const reason = new Error('caller stop');
    let readStarted = (): void => undefined;
    const reading = new Promise<void>((resolve) => {
      readStarted = resolve;
    });
    const cleanup: string[] = [];
    const response: ResponseLike = {
      status: 429,
      headers: new Headers(),
      body: {
        getReader: () => ({
          read: () => {
            readStarted();
            return new Promise(() => undefined);
          },
          releaseLock: () => {
            cleanup.push('release');
          },
        }),
        cancel: () => {
          cleanup.push('cancel');
          return Promise.resolve();
        },
      },
    };
    const pending = sendHttp(
      request(respondWith(response), {
        signal: tracking.signal,
      }),
    );
    await reading;
    tracking.abort(reason);
    await expect(pending).rejects.toBe(reason);
    expect(tracking.listeners()).toBe(0);
    expect(cleanup).toEqual(['release', 'cancel']);
  });

  it('preserves cancellation that arrives just after the body is read', async () => {
    const controller = new AbortController();
    const reason = new Error('caller stop');
    const response: ResponseLike = {
      status: 200,
      headers: new Headers(),
      body: {
        getReader: () => ({
          read: () => Promise.resolve({ done: true }),
          releaseLock: () => queueMicrotask(() => controller.abort(reason)),
        }),
      },
    };
    await expect(
      sendHttp(request(respondWith(response), { signal: controller.signal })),
    ).rejects.toBe(reason);
  });

  it('removes its listener after a successful request', async () => {
    const tracking = trackingSignal();
    await sendHttp(request(respondWith(fakeResponse().response), { signal: tracking.signal }));
    expect(tracking.listeners()).toBe(0);
  });
});

describe('percent-encoding', () => {
  it('matches quote(path, safe="/:~")', () => {
    expect(percentEncodePath("a!'()*b")).toBe('a%21%27%28%29%2Ab');
    expect(percentEncodePath('a\\b c')).toBe('a%5Cb%20c');
    expect(percentEncodePath('vendor/model:free~x_y.z-1')).toBe('vendor/model:free~x_y.z-1');
    expect(percentEncodePath('é/😀')).toBe('%C3%A9/%F0%9F%98%80');
    expect(percentEncodePath('?#%&+=')).toBe('%3F%23%25%26%2B%3D');
  });

  it('encodes query values with spaces as plus', () => {
    expect(percentEncodeQueryValue('a b/c:d~e')).toBe('a+b%2Fc%3Ad~e');
  });

  it('rejects lone surrogates and overlong URLs', () => {
    for (const text of ['\ud800', 'a\udc00b']) {
      expect(() => percentEncodePath(text)).toThrow(CamlockError);
      expect(() => requestURL('https://x', 'v1', [['cursor', text]])).toThrow(CamlockError);
    }
    expect(() => requestURL('https://x', 'a'.repeat(65536))).toThrow(CamlockError);
    expect(requestURL('https://x', 'v1/models', [['output_modalities', 'text']])).toBe(
      'https://x/v1/models?output_modalities=text',
    );
  });
});

describe('headers', () => {
  it('parses Retry-After seconds only', () => {
    const parse = (value: string) => parseRetryAfter(new Headers({ 'Retry-After': value }));
    expect(parse('7')).toBe(7);
    expect(parse(' 1.5 ')).toBe(1.5);
    expect(parse('0')).toBe(0);
    for (const value of [
      '-1',
      '1e3',
      '1.',
      '.5',
      'Wed, 21 Oct 2026 07:28:00 GMT',
      '9'.repeat(400),
    ]) {
      expect(parse(value)).toBeNull();
    }
    expect(parseRetryAfter(new Headers())).toBeNull();
  });

  it('treats hidden headers as absent', () => {
    const hidden = { get: () => null };
    expect(hasIdentityContentEncoding(hidden)).toBe(true);
    expect(parseRetryAfter(hidden)).toBeNull();
    const throwing = {
      get: () => {
        throw new TypeError('forbidden');
      },
    };
    expect(hasIdentityContentEncoding(throwing)).toBe(true);
  });

  it('rejects empty and mixed encodings', () => {
    for (const value of ['', 'gzip, identity', 'identity,', 'br']) {
      expect(hasIdentityContentEncoding(new Headers({ 'Content-Encoding': value }))).toBe(false);
    }
  });
});

describe('base64 float32 decoding', () => {
  it('decodes strict RFC 4648 base64', () => {
    expect(decodeBase64('')).toEqual(new Uint8Array());
    expect(decodeBase64('AAAAPw==')).toEqual(new Uint8Array([0, 0, 0, 0x3f]));
    expect(decodeBase64('AAAAPwA=')).toEqual(new Uint8Array([0, 0, 0, 0x3f, 0]));
    expect(decodeBase64('QR==')).toEqual(new Uint8Array([0x41]));
    for (const text of ['AAA', 'AAAAA', 'AA AA', 'AA\nA', 'AA-_', 'A===', '====', 'AA=A', 'Aé==']) {
      expect(decodeBase64(text)).toBeNull();
    }
  });

  it('unpacks little-endian float32 values and flags non-finite ones', () => {
    expect(littleEndianFloat32s(decodeBase64('AAAAPwAAgL4AAIA/') ?? new Uint8Array())).toEqual([
      0.5, -0.25, 1,
    ]);
    expect(littleEndianFloat32s(new Uint8Array([0, 0, 0xc0, 0x7f, 0, 0, 0x80, 0x7f]))).toEqual([
      null,
      null,
    ]);
    const backing = new Uint8Array([9, 0, 0, 0, 0x3f, 9]);
    expect(littleEndianFloat32s(backing.subarray(1, 5))).toEqual([0.5]);
  });
});

describe('OpenRouter.request', () => {
  it('sends the standard headers and maps 2xx body failures after status checks', async () => {
    const fetchFn = respondWith(
      fakeResponse({ body: json({ data: { is_management_key: false } }) }).response,
    );
    await new OpenRouter({ fetch: fetchFn }).verifyKey('sk-or-v1-synthetic');
    const [url, init] = fetchFn.calls[0] ?? [];
    expect(url).toBe('https://openrouter.ai/api/v1/key');
    expect(init?.headers).toEqual({
      Accept: 'application/json',
      'Accept-Encoding': 'identity',
      Authorization: 'Bearer sk-or-v1-synthetic',
    });
  });

  it('maps a 429 whose body times out or drops to rate_limited with Retry-After', async () => {
    for (const body of [['hang'], [encoder.encode('{'), 'error']] as const) {
      const fetchFn = respondWith(
        fakeResponse({ status: 429, headers: { 'Retry-After': '5' }, body }).response,
      );
      const error = await failure(() =>
        new OpenRouter({ fetch: fetchFn }).complete(call({ timeout: 0.02 }), [], null, null, null),
      );
      expect(error.code).toBe(ErrorCode.RATE_LIMITED);
      expect(error.statusCode).toBe(429);
      expect(error.retryAfter).toBe(5);
    }
  });

  it('maps a 200 whose body times out, drops or is rejected to the body failure', async () => {
    const cases = [
      [{ body: ['hang'] }, ErrorCode.TIMEOUT],
      [{ body: [encoder.encode('{'), 'error'] }, ErrorCode.NETWORK_ERROR],
      [{ headers: { 'Content-Encoding': 'gzip' } }, ErrorCode.INVALID_RESPONSE],
      [{ body: '{"a":' }, ErrorCode.INVALID_RESPONSE],
    ] as const;
    for (const [options, code] of cases) {
      const fetchFn = respondWith(fakeResponse(options).response);
      const error = await failure(() =>
        new OpenRouter({ fetch: fetchFn }).complete(call({ timeout: 0.02 }), [], null, null, null),
      );
      expect(error.code).toBe(code);
      expect(error.statusCode).toBe(200);
    }
  });

  it('maps a gzip error response by status', async () => {
    const fetchFn = respondWith(
      fakeResponse({ status: 401, headers: { 'Content-Encoding': 'gzip' } }).response,
    );
    const error = await failure(() => new OpenRouter({ fetch: fetchFn }).verifyKey('sk-or-v1-x'));
    expect(error.code).toBe(ErrorCode.KEY_REJECTED);
    expect(error.statusCode).toBe(401);
  });

  it('remaps key errors on unauthenticated catalog calls', async () => {
    const fetchFn = respondWith(fakeResponse({ status: 401 }).response);
    const error = await failure(() =>
      new OpenRouter({ fetch: fetchFn }).listModels('completion', 'standard', 5),
    );
    expect(error.code).toBe(ErrorCode.PROVIDER_ERROR);
    expect(error.statusCode).toBe(401);
    expect(fetchFn.calls[0]?.[1].headers).not.toHaveProperty('Authorization');
  });

  it('rejects unencodable payloads as invalid_request', async () => {
    const fetchFn = respondWith(fakeResponse().response);
    const error = await failure(() =>
      new OpenRouter({ fetch: fetchFn }).complete(
        call(),
        [{ role: 'user', content: '\ud800' }],
        null,
        null,
        null,
      ),
    );
    expect(error.code).toBe(ErrorCode.INVALID_REQUEST);
    expect(fetchFn.calls).toHaveLength(0);
  });
});

describe('OpenRouter operations', () => {
  it('isolates an item work timeout while the batch page clock has time left', async () => {
    const body = (values: number[]) => ({
      status_code: 200,
      body: {
        model: 'example/model',
        choices: [{ finish_reason: 'stop', message: { content: JSON.stringify({ values }) } }],
      },
    });
    const response = new Response(
      JSON.stringify({
        data: [
          { custom_id: 'busy', response: body(Array.from({ length: 60 }, (_, index) => index)) },
          { custom_id: 'ready', response: body([1]) },
        ],
        has_more: false,
      }),
    );
    const router = new OpenRouter({
      fetch: respondWith(response),
      limits: { ...STANDARD_LIMITS, maxSteps: 25, now: () => 0 },
    });
    const schema = prepareSchema({ type: 'object', properties: { values: { items: true } } });
    const page = await router.batchResults('key', 'batch', schema, 1, { cursor: null, limit: 10 });
    expect(page.results).toMatchObject([
      { id: 'busy', completion: null, error: 'timeout', statusCode: 200 },
      { id: 'ready', completion: { parsed: { values: [1] } }, error: null, statusCode: 200 },
    ]);
  });

  it('serializes submitBatch with endpoint, model, requests order', async () => {
    const fetchFn = respondWith(
      fakeResponse({ body: json({ id: 'batch-1', status: 'validating' }) }).response,
    );
    const job = await new OpenRouter({ fetch: fetchFn }).submitBatch(
      call(),
      [
        {
          id: 'a',
          messages: [{ role: 'user', content: 'hi' }],
          reasoningEffort: 'low',
          maxTokens: 7,
        },
      ],
      null,
    );
    expect(job.status).toBe('pending');
    expect(fetchFn.calls[0]?.[1].body).toBe(
      '{"endpoint":"/v1/chat/completions","model":"example/model","requests":[{"custom_id":"a","body":{"model":"example/model","messages":[{"role":"user","content":"hi"}],"stream":false,"reasoning":{"effort":"low"},"max_tokens":7}}]}',
    );
    await expect(
      new OpenRouter({ fetch: fetchFn }).submitBatch(call({ privacy: 'zdr' }), [], null),
    ).rejects.toMatchObject({ code: ErrorCode.PRIVACY_UNAVAILABLE });
  });

  it('preserves caller key order in decide and returns an immutable map', async () => {
    const names = ['b', '10', '2', '__proto__'];
    const answers = Object.fromEntries(names.map((name) => [name, { type: 'noul', noul: 0.5 }]));
    const fetchFn = respondWith(fakeResponse({ body: json({ model: 'm', answers }) }).response);
    const decision = await new OpenRouter({ fetch: fetchFn }).decide(
      call(),
      'state',
      new Map(names.map((name) => [name, `ask ${name}`])),
    );
    expect([...decision.answers.keys()]).toEqual(names);
    expect('set' in decision.answers).toBe(false);
    expect(fetchFn.calls[0]?.[1].body).toContain(
      '"questions":{"b":{"type":"noul","instructions":"ask b"},"10":',
    );
  });

  it('preserves option order in choose', async () => {
    const options = new Map([
      ['10', 'ten'],
      ['2', 'two'],
      ['__proto__', 'proto'],
    ]);
    const body =
      '{"model":"m","answers":{"choice":{"type":"choice","choice":"10",' +
      '"probabilities":{"__proto__":0.1,"2":0.2,"10":0.7}}}}';
    const fetchFn = respondWith(fakeResponse({ body }).response);
    const choice = await new OpenRouter({ fetch: fetchFn }).choose(call(), 's', 'pick', options);
    expect(choice.winner).toBe('10');
    expect([...choice.probabilities]).toEqual([
      ['10', 0.7],
      ['2', 0.2],
      ['__proto__', 0.1],
    ]);
    expect(fetchFn.calls[0]?.[1].body).toContain(
      '"criteria":{"10":"ten","2":"two","__proto__":"proto"}',
    );
  });

  it('keeps overflowing key amounts as null and rejects integral floats as integers', async () => {
    const keyFetch = respondWith(
      fakeResponse({
        body: '{"data":{"is_management_key":false,"limit":1e309,"limit_remaining":-0.5,"usage":2}}',
      }).response,
    );
    const status = await new OpenRouter({ fetch: keyFetch }).keyStatus('sk-or-v1-x');
    expect(status).toMatchObject({ kind: 'key_limit', limit: null, remaining: 0, usage: 2 });

    let calls = 0;
    const catalog: FetchLike = () => {
      calls += 1;
      return Promise.resolve(
        fakeResponse({
          body:
            calls === 1
              ? '{"data":{"id":"example/model","context_length":8192.0,"endpoints":["/api/v1/rerank"]}}'
              : '{"data":[]}',
        }).response,
      );
    };
    const info = await new OpenRouter({ fetch: catalog }).modelInfo('example/model', 5, 'standard');
    expect(info.contextLength).toBeNull();
    expect([...info.requestKinds]).toEqual(['rerank']);
    expect(Reflect.get(info.requestKinds, 'clear')).toBeUndefined();
    const union: unknown = Reflect.get(info.requestKinds, 'union');
    if (typeof union !== 'function') throw new Error('expected native Set union');
    expect(Reflect.apply(union, info.requestKinds, [new Set(['completion'])])).toEqual(
      new Set(['rerank', 'completion']),
    );
  });

  it('decodes base64 embeddings in index order', async () => {
    const fetchFn = respondWith(
      fakeResponse({
        body: json({
          model: 'm',
          data: [
            { index: 1, embedding: 'AACAvwAAAAAAAABA' },
            { index: 0, embedding: 'AAAAPwAAgL4AAIA/' },
          ],
        }),
      }).response,
    );
    const result = await new OpenRouter({ fetch: fetchFn }).embed(call(), ['a', 'b'], null, null);
    expect(result.vectors).toEqual([
      [0.5, -0.25, 1],
      [-1, 0, 2],
    ]);
    expect(result.dimensions).toBe(3);
  });

  it('validates structured output when a prepared schema is supplied', async () => {
    const schema = prepareSchema({
      type: 'object',
      properties: { n: { type: 'integer' } },
      required: ['n'],
    });
    const completion = (content: string) =>
      json({
        model: 'm',
        choices: [{ finish_reason: 'stop', message: { role: 'assistant', content } }],
      });
    const valid = respondWith(fakeResponse({ body: completion('{"n":3}') }).response);
    const result = await new OpenRouter({ fetch: valid }).complete(call(), [], schema, null, null);
    expect(result.parsed).toEqual({ n: 3 });
    expect(valid.calls[0]?.[1].body).toContain('"provider":{"require_parameters":true}');
    const invalid = respondWith(fakeResponse({ body: completion('{"n":3.5}') }).response);
    await expect(
      new OpenRouter({ fetch: invalid }).complete(call(), [], schema, null, null),
    ).rejects.toMatchObject({ code: ErrorCode.INVALID_STRUCTURED_OUTPUT, statusCode: 200 });
  });
});

describe('platform Response objects', () => {
  it('reads a native Response stream', async () => {
    const native = respondWith(
      new Response(json({ data: { is_management_key: false } }), { status: 200 }),
    );
    await new OpenRouter({ fetch: native }).verifyKey('sk-or-v1-x');
  });

  it('maps a native 429 Response with Retry-After', async () => {
    const native = respondWith(
      new Response(json({ error: { code: 429 } }), {
        status: 429,
        headers: { 'Retry-After': '2.5' },
      }),
    );
    await expect(new OpenRouter({ fetch: native }).verifyKey('sk-or-v1-x')).rejects.toMatchObject({
      code: ErrorCode.RATE_LIMITED,
      statusCode: 429,
      retryAfter: 2.5,
    });
  });
});

describe('Vercel unsupported adapter methods', () => {
  it('return rejected promises instead of throwing synchronously', async () => {
    const adapter = new Vercel({ fetch: respondWith(fakeResponse().response) });
    const pending = [
      adapter.decide(call(), 'state', new Map([['q', 'question']])),
      adapter.choose(call(), 'state', 'pick one', new Map([['a', 'option A']])),
      adapter.submitBatch(call(), [], null),
      adapter.batchStatus('vck-synthetic', 'batch-1', 5),
      adapter.batchResults('vck-synthetic', 'batch-1', null, 5, { cursor: null, limit: 10 }),
      adapter.cancelBatch('vck-synthetic', 'batch-1', 5),
      adapter.deleteBatch('vck-synthetic', 'batch-1', 5),
    ];
    for (const promise of pending) {
      await expect(promise).rejects.toMatchObject({ code: ErrorCode.INVALID_REQUEST });
    }
    expect(() => adapter.validateBatchPrivacy('standard')).toThrow(CamlockError);
  });
});

describe('Requesty unsupported adapter methods', () => {
  it('return rejected promises instead of throwing synchronously', async () => {
    const adapter = new Requesty({ fetch: respondWith(fakeResponse().response) });
    const pending = [
      adapter.keyStatus('rqy-synthetic'),
      adapter.rerank(call(), 'query', ['doc'], null),
      adapter.decide(call(), 'state', new Map([['q', 'question']])),
      adapter.choose(call(), 'state', 'pick one', new Map([['a', 'option A']])),
      adapter.submitBatch(call(), [], null),
      adapter.batchStatus('rqy-synthetic', 'batch-1', 5),
      adapter.batchResults('rqy-synthetic', 'batch-1', null, 5, { cursor: null, limit: 10 }),
      adapter.cancelBatch('rqy-synthetic', 'batch-1', 5),
      adapter.deleteBatch('rqy-synthetic', 'batch-1', 5),
    ];
    for (const promise of pending) {
      await expect(promise).rejects.toMatchObject({ code: ErrorCode.INVALID_REQUEST });
    }
    expect(() => adapter.validateBatchPrivacy('standard')).toThrow(CamlockError);
  });

  it('preserves a caller abort reason matching forbidden during verifyKey', async () => {
    const controller = new AbortController();
    const reason = new CamlockError(ErrorCode.FORBIDDEN, { statusCode: 403 });
    const fetchFn: FetchLike = () => {
      controller.abort(reason);
      return Promise.resolve(fakeResponse({ body: json({ data: [] }) }).response);
    };
    await expect(
      new Requesty({ fetch: fetchFn }).verifyKey('rqy-synthetic', controller.signal),
    ).rejects.toBe(reason);
  });
});
