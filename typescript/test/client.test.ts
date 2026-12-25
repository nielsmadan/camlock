import { runInNewContext } from 'node:vm';
import { afterEach, describe, expect, it, vi } from 'vitest';
import {
  CamlockError,
  Client,
  CredentialSource,
  ModelLevel,
  Privacy,
  Provider,
  Settings,
  Task,
  type ErrorCode,
  type KeyStore,
  type ResponseLike,
} from '../src/index.js';
import {
  isStrictJsonObject,
  parseStrictJsonObject,
  type StrictJsonValue,
} from '../src/internal/json.js';
import {
  API,
  captureError,
  ENV_NAME,
  expectFailure,
  jsonObject,
  jsonResponse,
  mockFetch,
  RecordingStore,
  rejectingFetch,
  REQUESTY_API,
  REQUESTY_ENV_NAME,
  respondWith,
  sentPayload,
  SYNTHETIC_KEY,
  VERCEL_API,
  VERCEL_ENV_NAME,
  type MockFetch,
} from './helpers/fixtures.js';
import {
  APP_SETTINGS,
  BATCH_ID,
  BATCH_ITEMS,
  BATCHES_URL,
  chatBody,
  ENV_SETTINGS,
  envClient,
  PINNED_MODEL,
  standardTasks,
  structuredSchema,
  SYNTHETIC_MESSAGES,
} from './helpers/openrouter-drivers.js';

const KEY_BODY = jsonObject([['data', jsonObject([['is_management_key', false]])]]);

function keyResponse(): ResponseLike {
  return jsonResponse(KEY_BODY);
}

function strictClient(tasks: Task[] = standardTasks()): {
  client: Client;
  store: RecordingStore;
  mock: MockFetch;
} {
  const store = new RecordingStore(null, true);
  const mock = rejectingFetch();
  return {
    client: new Client(tasks, { keyStore: store, environment: {}, fetch: mock.fetch }),
    store,
    mock,
  };
}

function appClient(store: KeyStore | null, mock: MockFetch = respondWith(keyResponse())): Client {
  return new Client(standardTasks(), { keyStore: store, environment: {}, fetch: mock.fetch });
}

async function expectCode(
  call: () => Promise<unknown>,
  code: ErrorCode,
  label = '',
): Promise<void> {
  await expectFailure({ code }, call, label);
}

function batchJobBody(status = 'validating'): ResponseLike {
  return jsonResponse(
    jsonObject([
      ['id', BATCH_ID],
      ['status', status],
    ]),
  );
}

function resultRow(id: string, text = '{}') {
  return {
    custom_id: id,
    response: {
      status_code: 200,
      body: {
        model: PINNED_MODEL,
        choices: [{ finish_reason: 'stop', message: { content: text } }],
      },
    },
  };
}

function resultPage(data: readonly unknown[]): ResponseLike {
  return new Response(JSON.stringify({ data, has_more: false }));
}

function sentKeys(body: string | undefined, ...path: string[]): string[] {
  let value: StrictJsonValue | undefined = parseStrictJsonObject(body ?? '');
  for (const key of path) {
    value =
      value !== null && value !== undefined && isStrictJsonObject(value)
        ? value.entries.get(key)
        : undefined;
  }
  return value !== null && value !== undefined && isStrictJsonObject(value)
    ? [...value.entries.keys()]
    : [];
}

afterEach(() => {
  vi.unstubAllEnvs();
  vi.restoreAllMocks();
});

describe('construction', () => {
  it('accepts the platform fetch without a cast', () => {
    const client = new Client([], { fetch: globalThis.fetch });
    expect(client.canSaveKeys).toBe(false);
  });

  it('reports whether keys can be saved', () => {
    expect(new Client().canSaveKeys).toBe(false);
    expect(new Client([], { keyStore: null }).canSaveKeys).toBe(false);
    expect(new Client([], { keyStore: new RecordingStore() }).canSaveKeys).toBe(true);
  });

  it('rejects invalid options and tasks', () => {
    expect(() => new Client([], { fetch: 'fetch' as never })).toThrow('invalid request');
    expect(() => new Client([], { environment: 3 as never })).toThrow('invalid request');
    expect(() => new Client([], { environment: [] as never })).toThrow('invalid request');
    expect(() => new Client([], { environment: new Map() as never })).toThrow('invalid request');
    const inaccessibleStore = {
      get getKey() {
        throw new Error('store unavailable');
      },
      setKey: () => undefined,
    };
    const invalidStores = [
      'store',
      {},
      { getKey: () => null },
      { setKey: () => undefined },
      inaccessibleStore,
    ];
    for (const keyStore of invalidStores) {
      expect(() => new Client([], { keyStore: keyStore as never })).toThrow('invalid request');
    }
    expect(() => new Client([], 'options' as never)).toThrow('invalid request');
    expect(() => new Client([{ name: 'x' } as Task])).toThrow('registered task');
  });
});

describe('status', () => {
  it('returns no key for missing settings', async () => {
    await expect(new Client().status(null)).resolves.toEqual({
      settings: null,
      keyAvailable: false,
    });
  });

  it('rejects settings that are not Settings', async () => {
    const fake = { provider: 'openrouter', credentialSource: 'environment' } as Settings;
    await expectCode(() => new Client().status(fake), 'invalid_settings');
  });

  it('reads environment keys through a record, a function or process.env', async () => {
    const record = new Client([], { environment: { [ENV_NAME]: SYNTHETIC_KEY } });
    expect((await record.status(ENV_SETTINGS)).keyAvailable).toBe(true);
    const blank = new Client([], { environment: { [ENV_NAME]: ' \u3000' } });
    expect((await blank.status(ENV_SETTINGS)).keyAvailable).toBe(false);
    const lookup = new Client([], { environment: (name) => (name === ENV_NAME ? 'k' : undefined) });
    expect((await lookup.status(ENV_SETTINGS)).keyAvailable).toBe(true);
    const inherited = new Client([], {
      environment: Object.create({ [ENV_NAME]: SYNTHETIC_KEY }) as Record<string, string>,
    });
    expect((await inherited.status(ENV_SETTINGS)).keyAvailable).toBe(false);
    const throwing = new Client([], {
      environment: () => {
        throw new Error('boom');
      },
    });
    expect((await throwing.status(ENV_SETTINGS)).keyAvailable).toBe(false);

    const processClient = new Client();
    vi.stubEnv(ENV_NAME, '');
    expect((await processClient.status(ENV_SETTINGS)).keyAvailable).toBe(false);
    vi.stubEnv(ENV_NAME, SYNTHETIC_KEY);
    expect((await processClient.status(ENV_SETTINGS)).keyAvailable).toBe(true);
  });

  it('reads sync and async key stores', async () => {
    const cases: [KeyStore, boolean][] = [
      [new RecordingStore(SYNTHETIC_KEY), true],
      [new RecordingStore(null), false],
      [new RecordingStore(undefined), false],
      [new RecordingStore('  '), false],
      [{ getKey: () => Promise.resolve(SYNTHETIC_KEY), setKey: () => undefined }, true],
      [{ getKey: () => Promise.resolve(undefined), setKey: () => undefined }, false],
    ];
    for (const [store, available] of cases) {
      const status = await appClient(store).status(APP_SETTINGS);
      expect(status).toEqual({ settings: APP_SETTINGS, keyAvailable: available });
    }
  });

  it('maps store failures to store_unavailable', async () => {
    const failing: KeyStore[] = [
      new RecordingStore(null, true),
      { getKey: () => Promise.reject(new Error(SYNTHETIC_KEY)), setKey: () => undefined },
      { getKey: () => 42 as never, setKey: () => undefined },
      { getKey: () => Promise.resolve(42 as never), setKey: () => undefined },
    ];
    for (const store of failing) {
      await expectCode(() => appClient(store).status(APP_SETTINGS), 'store_unavailable');
    }
    await expectCode(() => appClient(null).status(APP_SETTINGS), 'store_unavailable');
  });

  it('cancels a pending status store read', async () => {
    const controller = new AbortController();
    const reason = new Error('stop reading');
    const getKey = vi.fn(() => new Promise<null>(() => undefined));
    const client = appClient({ getKey, setKey: () => undefined });
    const pending = client.status(APP_SETTINGS, { signal: controller.signal });
    expect(getKey).toHaveBeenCalledWith(Provider.OPENROUTER);
    controller.abort(reason);
    await expect(pending).rejects.toBe(reason);
  });
});

describe('testConnection, keyStatus and configure', () => {
  it('uses the selected key or a supplied app key', async () => {
    const env = respondWith(keyResponse());
    await envClient(env).testConnection(ENV_SETTINGS);
    expect(env.requests[0]?.headers['Authorization']).toBe(`Bearer ${SYNTHETIC_KEY}`);

    const store = new RecordingStore('stored-key');
    const mock = respondWith(keyResponse());
    await appClient(store, mock).testConnection(APP_SETTINGS, { apiKey: 'supplied-key' });
    expect(mock.requests[0]?.headers['Authorization']).toBe('Bearer supplied-key');
    expect(store.actions).toEqual([]);
    await appClient(store, mock).testConnection(APP_SETTINGS);
    expect(mock.requests[1]?.headers['Authorization']).toBe('Bearer stored-key');
  });

  it('validates keys before any request', async () => {
    const mock = rejectingFetch();
    const client = new Client([], {
      environment: {},
      keyStore: new RecordingStore(),
      fetch: mock.fetch,
    });
    await expectCode(() => client.testConnection(ENV_SETTINGS, { apiKey: 'k' }), 'invalid_request');
    await expectCode(() => client.testConnection(ENV_SETTINGS), 'missing_key');
    await expectCode(() => client.keyStatus(ENV_SETTINGS), 'missing_key');
    for (const apiKey of ['', ' \u2028']) {
      await expectCode(() => client.testConnection(APP_SETTINGS, { apiKey }), 'missing_key');
    }
    for (const apiKey of ['a b', 'caf\u00e9', 'a\u0000', 42]) {
      await expectCode(
        () => client.testConnection(APP_SETTINGS, { apiKey: apiKey as string }),
        'malformed_key',
      );
    }
    const spaced = new Client([], { environment: { [ENV_NAME]: 'two words' }, fetch: mock.fetch });
    await expectCode(() => spaced.keyStatus(ENV_SETTINGS), 'malformed_key');
    await expectCode(() => client.keyStatus({} as Settings), 'invalid_settings');
    expect(mock.requests).toEqual([]);
  });

  it('configures environment settings by testing the connection', async () => {
    const mock = respondWith(keyResponse());
    await expect(envClient(mock).configure(ENV_SETTINGS)).resolves.toBe(ENV_SETTINGS);
    expect(mock.requests.length).toBe(1);
    await expectCode(
      () => envClient(rejectingFetch()).configure(ENV_SETTINGS, { apiKey: 'k' }),
      'invalid_request',
    );
  });

  it('verifies then saves an app key', async () => {
    const store = new RecordingStore();
    const mock = respondWith(keyResponse());
    await expect(
      appClient(store, mock).configure(APP_SETTINGS, { apiKey: 'new-key' }),
    ).resolves.toBe(APP_SETTINGS);
    expect(mock.requests[0]?.headers['Authorization']).toBe('Bearer new-key');
    expect(store.actions).toEqual(['set:new-key']);
  });

  it('fails configure without a store, key or working store', async () => {
    await expectCode(
      () => appClient(null).configure(APP_SETTINGS, { apiKey: 'k' }),
      'store_unavailable',
    );
    await expectCode(() => appClient(new RecordingStore()).configure(APP_SETTINGS), 'missing_key');
    await expectCode(
      () => appClient(new RecordingStore(null, true)).configure(APP_SETTINGS, { apiKey: 'k' }),
      'store_unavailable',
    );
    const rejecting: KeyStore = {
      getKey: () => null,
      setKey: () => Promise.reject(new Error(SYNTHETIC_KEY)),
    };
    await expectCode(
      () => appClient(rejecting).configure(APP_SETTINGS, { apiKey: 'k' }),
      'store_unavailable',
    );
    const store = new RecordingStore();
    const rejected = respondWith(
      jsonResponse(jsonObject([['error', jsonObject([['message', SYNTHETIC_KEY]])]]), 401),
    );
    await expectFailure({ code: 'key_rejected', statusCode: 401 }, () =>
      appClient(store, rejected).configure(APP_SETTINGS, { apiKey: 'k' }),
    );
    expect(store.actions).toEqual([]);
  });
});

describe('catalog validation', () => {
  it('checks provider, task, kind, privacy and timeout before any request', async () => {
    const { client, mock } = strictClient();
    await expectCode(() => client.modelInfo('other' as Provider, 'summary'), 'invalid_request');
    await expectCode(() => client.modelInfo(Provider.OPENROUTER, ' '), 'invalid_task');
    await expectCode(() => client.modelInfo(Provider.OPENROUTER, 'toString'), 'unknown_task');
    await expectCode(
      () => client.modelInfo(Provider.OPENROUTER, 'summary', { timeout: 0 }),
      'invalid_request',
    );
    await expectCode(() => client.listModels('other' as Provider, 'completion'), 'invalid_request');
    await expectCode(
      () => client.listModels(Provider.OPENROUTER, 'chat' as never),
      'invalid_request',
    );
    await expectCode(
      () => client.listModels(Provider.OPENROUTER, 'completion', { privacy: 'private' as never }),
      'invalid_request',
    );
    await expectCode(
      () => client.listModels(Provider.OPENROUTER, 'completion', { timeout: Infinity }),
      'invalid_request',
    );
    expect(mock.requests).toEqual([]);
  });
});

describe('request validation before key lookup', () => {
  const badTimeouts: unknown[] = [0, -1, Number.NaN, Infinity, '5', null];

  it('rejects a malformed pinned model before reading the key', async () => {
    const task = new Task('summary', { openrouter: '\ud800' });
    const { client, store } = strictClient([task]);
    await expectCode(
      () => client.complete(APP_SETTINGS, task.name, SYNTHETIC_MESSAGES),
      'invalid_request',
    );
    expect(store.actions).toEqual([]);
  });

  it('rejects invalid complete arguments', async () => {
    const { client, store, mock } = strictClient();
    const call = (task: string, messages: unknown, options?: unknown) =>
      client.complete(APP_SETTINGS, task, messages as never, options as never);
    await expectCode(
      () => client.complete({} as Settings, 'summary', SYNTHETIC_MESSAGES),
      'invalid_settings',
    );
    await expectCode(() => call(' ', SYNTHETIC_MESSAGES), 'invalid_task');
    await expectCode(() => call(42 as never, SYNTHETIC_MESSAGES), 'invalid_task');
    await expectCode(() => call('missing', SYNTHETIC_MESSAGES), 'unknown_task');
    for (const timeout of badTimeouts) {
      await expectCode(() => call('summary', SYNTHETIC_MESSAGES, { timeout }), 'invalid_request');
    }
    for (const reasoningEffort of ['HIGH', 'extreme', 3, true]) {
      await expectCode(
        () => call('summary', SYNTHETIC_MESSAGES, { reasoningEffort }),
        'invalid_request',
      );
    }
    for (const maxOutputTokens of [0, -1, 1.5, true, '100', 2 ** 53]) {
      await expectCode(
        () => call('summary', SYNTHETIC_MESSAGES, { maxOutputTokens }),
        'invalid_request',
      );
    }
    const badMessages: unknown[] = [
      [],
      'hello',
      null,
      { 0: SYNTHETIC_MESSAGES[0], length: 1 },
      [null],
      [{ role: 'tool', content: 'x' }],
      [{ role: 'user', content: 3 }],
      [{ role: 'user' }],
      [{ role: 'user', content: '\ud800' }],
    ];
    for (const messages of badMessages) {
      await expectCode(
        () => call('summary', messages),
        'invalid_request',
        JSON.stringify(messages),
      );
    }
    await expectCode(() => call('summary', SYNTHETIC_MESSAGES, 5), 'invalid_request');
    await expectCode(
      () => call('summary', SYNTHETIC_MESSAGES, { signal: { aborted: 'no' } }),
      'invalid_request',
    );
    await expectCode(
      () => call('summary', SYNTHETIC_MESSAGES, { schema: { type: 'array' } }),
      'invalid_schema',
    );
    await expectCode(() => call('summary', SYNTHETIC_MESSAGES, { schema: [] }), 'invalid_schema');
    expect(store.actions).toEqual([]);
    expect(mock.requests).toEqual([]);
  });

  it('accepts empty message content and checks the key last', async () => {
    const client = appClient(new RecordingStore(), rejectingFetch());
    await expectCode(
      () => client.complete(APP_SETTINGS, 'summary', [{ role: 'user', content: '' }]),
      'missing_key',
    );
  });

  it('rejects invalid decide and choose arguments', async () => {
    const { client, store, mock } = strictClient();
    const decide = (params: unknown, task = 'labels') =>
      client.decide(APP_SETTINGS, task, params as never);
    await expectCode(
      () => decide({ state: 's', questions: { a: 'b' } }, 'summary'),
      'invalid_task',
    );
    for (const timeout of badTimeouts) {
      await expectCode(
        () => decide({ state: 's', questions: { a: 'b' }, timeout }),
        'invalid_request',
      );
    }
    const badQuestions: unknown[] = [
      {},
      new Map(),
      [['a', 'b']],
      { 'has space': 'x' },
      { ['x'.repeat(65)]: 'x' },
      { a: ' ' },
      { a: 3 },
      new Map([[1, 'x']]),
      new (class Questions {
        a = 'b';
      })(),
    ];
    for (const questions of badQuestions) {
      await expectCode(() => decide({ state: 's', questions }), 'invalid_request');
    }
    await expectCode(() => decide({ state: 3, questions: { a: 'b' } }), 'invalid_request');
    await expectCode(() => decide(undefined), 'invalid_request');

    const choose = (params: unknown) => client.choose(APP_SETTINGS, 'labels', params as never);
    const options = { a: 'first', b: 'second' };
    await expectCode(() => choose({ state: 's', instructions: ' ', options }), 'invalid_request');
    for (const bad of [{ a: 'x' }, { a: 'x', ' ': 'y' }, { a: 'x', b: '' }, ['x', 'y'], null]) {
      await expectCode(
        () => choose({ state: 's', instructions: 'i', options: bad }),
        'invalid_request',
      );
    }
    expect(store.actions).toEqual([]);
    expect(mock.requests).toEqual([]);
  });

  it('rejects invalid embed and rerank arguments', async () => {
    const { client, store, mock } = strictClient();
    const embed = (texts: unknown, options?: unknown, task = 'labels') =>
      client.embed(APP_SETTINGS, task, texts as never, options as never);
    await expectCode(() => embed(['x'], undefined, 'summary'), 'invalid_task');
    for (const texts of [[], [''], 'text', [3], ['\udc00']]) {
      await expectCode(() => embed(texts), 'invalid_request');
    }
    for (const dimensions of [0, 65537, 1.5, '2']) {
      await expectCode(() => embed(['x'], { dimensions }), 'invalid_request');
    }
    await expectCode(() => embed(['x'], { inputType: ' ' }), 'invalid_request');

    const rerank = (params: unknown) => client.rerank(APP_SETTINGS, 'labels', params as never);
    await expectCode(() => rerank({ query: ' ', documents: ['d'] }), 'invalid_request');
    await expectCode(() => rerank({ query: 'q', documents: [] }), 'invalid_request');
    await expectCode(() => rerank({ query: 'q', documents: ['d'], topN: 0 }), 'invalid_request');
    await expectCode(() => rerank({ query: 'q', documents: ['d'], topN: true }), 'invalid_request');
    expect(store.actions).toEqual([]);
    expect(mock.requests).toEqual([]);
  });

  it('rejects invalid batch submissions', async () => {
    const { client, store, mock } = strictClient();
    const messages = [{ role: 'user' as const, content: 'Synthetic prompt' }];
    const submit = (requests: unknown, options?: unknown, task = 'labels') =>
      client.submitBatch(APP_SETTINGS, task, requests as never, options as never);
    await expectCode(() => submit(BATCH_ITEMS, undefined, ' '), 'invalid_task');
    await expectCode(() => submit(BATCH_ITEMS, undefined, 'unknown'), 'unknown_task');
    const badRequests: unknown[] = [
      [],
      [{ id: ' ', messages }],
      [{ id: '\u001c\u001f', messages }],
      [
        { id: 'a', messages },
        { id: 'a', messages },
      ],
      [
        { id: '__proto__', messages },
        { id: '__proto__', messages },
      ],
      [{ id: 'a', messages: [] }],
      [{ id: 'a', messages, maxOutputTokens: 0 }],
      [{ id: 'a', messages, reasoningEffort: 'HIGH' }],
      [null],
    ];
    for (const requests of badRequests) {
      await expectCode(() => submit(requests), 'invalid_request', JSON.stringify(requests));
    }
    await expectCode(() => submit(BATCH_ITEMS, { maxOutputTokens: 0 }), 'invalid_request');
    await expectCode(() => submit(BATCH_ITEMS, { schema: { type: 'array' } }), 'invalid_schema');
    for (const timeout of badTimeouts) {
      await expectCode(() => submit(BATCH_ITEMS, { timeout }), 'invalid_request');
    }
    expect(store.actions).toEqual([]);
    expect(mock.requests).toEqual([]);
  });

  it('rejects zdr batches before validating items or reading the key', async () => {
    const task = new Task('labels', { openrouter: PINNED_MODEL }, 'zdr');
    for (const failing of [false, true]) {
      const store = new RecordingStore(SYNTHETIC_KEY, failing);
      const client = new Client([task], { keyStore: store, fetch: rejectingFetch().fetch });
      await expectCode(() => client.submitBatch(APP_SETTINGS, 'labels', []), 'privacy_unavailable');
      await expectCode(
        () =>
          client.submitBatch(APP_SETTINGS, 'labels', BATCH_ITEMS, { schema: { type: 'array' } }),
        'privacy_unavailable',
      );
      expect(store.actions).toEqual([]);
    }
  });

  it('rejects unsafe batch ids and options for every batch method', async () => {
    const unsafe = [
      '',
      ' ',
      '\u001c\u3000',
      'a/b',
      '../key',
      '.',
      '..',
      'a/\u0301',
      '/',
      '\ud800',
      7,
    ];
    const { client, store, mock } = strictClient();
    const methods = [
      (id: unknown, options?: unknown) =>
        client.batchStatus(APP_SETTINGS, id as string, options as never),
      (id: unknown, options?: unknown) =>
        client.batchResults(APP_SETTINGS, id as string, options as never),
      (id: unknown, options?: unknown) =>
        client.cancelBatch(APP_SETTINGS, id as string, options as never),
      (id: unknown, options?: unknown) =>
        client.deleteBatch(APP_SETTINGS, id as string, options as never),
    ];
    for (const method of methods) {
      for (const id of unsafe) await expectCode(() => method(id), 'invalid_request', String(id));
      for (const timeout of badTimeouts) {
        await expectCode(() => method(BATCH_ID, { timeout }), 'invalid_request');
      }
    }
    const results = (options: unknown) =>
      client.batchResults(APP_SETTINGS, BATCH_ID, options as never);
    for (const options of [
      { cursor: ' ' },
      { cursor: '' },
      { limit: 0 },
      { limit: 1001 },
      { limit: -1 },
    ]) {
      await expectCode(() => results(options), 'invalid_request', JSON.stringify(options));
    }
    await expectCode(() => results({ schema: { type: 'array' } }), 'invalid_schema');
    await expectCode(
      () => client.batchResults(APP_SETTINGS, 'a/b', { schema: { type: 'array' } }),
      'invalid_request',
    );
    expect(store.actions).toEqual([]);
    expect(mock.requests).toEqual([]);
    const missing = appClient(new RecordingStore(), rejectingFetch());
    await expectCode(() => missing.batchStatus(APP_SETTINGS, BATCH_ID), 'missing_key');
  });
});

describe('requests', () => {
  it.each([
    { privacy: Privacy.NO_TRAINING, provider: { data_collection: 'deny' } },
    { privacy: Privacy.ZDR, provider: { zdr: true } },
  ])('sends $privacy routing for each operation', async ({ privacy, provider }) => {
    const mock = mockFetch(() => new Response('{}', { status: 400 }));
    const client = envClient(mock, [new Task('labels', { openrouter: PINNED_MODEL }, privacy)]);
    const calls = [
      () =>
        client.complete(ENV_SETTINGS, 'labels', SYNTHETIC_MESSAGES, { schema: { type: 'object' } }),
      () => client.complete(ENV_SETTINGS, 'labels', SYNTHETIC_MESSAGES),
      () =>
        client.decide(ENV_SETTINGS, 'labels', { state: 'Draft', questions: { review: 'Review?' } }),
      () =>
        client.choose(ENV_SETTINGS, 'labels', {
          state: 'Draft',
          instructions: 'Pick a team',
          options: { one: 'Team one', two: 'Team two' },
        }),
      () => client.embed(ENV_SETTINGS, 'labels', ['Draft']),
      () => client.rerank(ENV_SETTINGS, 'labels', { query: 'Draft', documents: ['Draft'] }),
    ];
    for (const call of calls)
      await expectFailure({ code: 'invalid_request', statusCode: 400 }, call);
    expect(mock.requests.map(sentPayload)).toEqual([
      expect.objectContaining({ provider: { require_parameters: true, ...provider } }),
      ...Array.from({ length: 5 }, () => expect.objectContaining({ provider })),
    ]);
  });

  it('uses an async key store and sends ordered batch payloads', async () => {
    const mock = respondWith(batchJobBody());
    const store: KeyStore = { getKey: async () => 'async-key', setKey: async () => undefined };
    const client = new Client(standardTasks(), { keyStore: store, fetch: mock.fetch });
    const job = await client.submitBatch(APP_SETTINGS, 'labels', BATCH_ITEMS, {
      reasoningEffort: 'low',
      maxOutputTokens: 64,
    });
    expect(job.status).toBe('pending');
    const request = mock.requests[0];
    expect(request?.url).toBe(BATCHES_URL);
    expect(request?.headers['Authorization']).toBe('Bearer async-key');
    expect(request?.body?.startsWith('{"endpoint":"/v1/chat/completions","model":')).toBe(true);
    const payload = sentPayload(request) as { requests: { body: Record<string, unknown> }[] };
    expect(payload.requests.map((entry) => entry.body['reasoning'])).toEqual([
      { effort: 'low' },
      { effort: 'high' },
    ]);
    expect(payload.requests.map((entry) => entry.body['max_tokens'])).toEqual([64, 128]);
  });

  it('percent-encodes batch ids', async () => {
    const cases = [
      ['a?b', 'a%3Fb'],
      ['c#d', 'c%23d'],
      ['e%2Ff', 'e%252Ff'],
      ['sp ace', 'sp%20ace'],
      ['...', '...'],
      ['caf\u00e9', 'caf%C3%A9'],
    ];
    for (const [id, encoded] of cases) {
      const mock = respondWith(batchJobBody('in_progress'));
      await envClient(mock).batchStatus(ENV_SETTINGS, id ?? '');
      expect(mock.requests[0]?.url).toBe(`${BATCHES_URL}/${encoded ?? ''}`);
    }
  });

  it('keeps prototype-named keys, tasks and ids as data', async () => {
    const tasks = [
      new Task('__proto__', { openrouter: PINNED_MODEL }),
      new Task('constructor', ModelLevel.SMALL),
    ];
    const answers = jsonObject(
      ['__proto__', 'constructor', 'toString'].map((name) => [
        name,
        jsonObject([
          ['type', 'noul'],
          ['noul', { kind: 'number', lexeme: '0.5', isInteger: false, value: 0.5 }],
        ]),
      ]),
    );
    const mock = respondWith(
      jsonResponse(
        jsonObject([
          ['model', 'example/model'],
          ['answers', answers],
        ]),
      ),
    );
    const client = new Client(tasks, {
      environment: { [ENV_NAME]: SYNTHETIC_KEY },
      fetch: mock.fetch,
    });
    const questions: Record<string, string> = {};
    for (const name of ['__proto__', 'constructor', 'toString']) {
      Object.defineProperty(questions, name, { value: `Is it ${name}?`, enumerable: true });
    }
    const decision = await client.decide(ENV_SETTINGS, '__proto__', { state: 's', questions });
    expect([...decision.answers.keys()]).toEqual(['__proto__', 'constructor', 'toString']);
    expect(sentKeys(mock.requests[0]?.body, 'questions')).toEqual([
      '__proto__',
      'constructor',
      'toString',
    ]);
    await expectCode(
      () => client.complete(ENV_SETTINGS, 'toString', SYNTHETIC_MESSAGES),
      'unknown_task',
    );
    const batch = respondWith(batchJobBody());
    await envClient(batch).submitBatch(ENV_SETTINGS, 'labels', [
      { id: '__proto__', messages: SYNTHETIC_MESSAGES },
      { id: 'constructor', messages: SYNTHETIC_MESSAGES },
    ]);
    const ids = (sentPayload(batch.requests[0]) as { requests: { custom_id: string }[] }).requests;
    expect(ids.map((entry) => entry.custom_id)).toEqual(['__proto__', 'constructor']);
  });

  it('keeps Map option order for choose, including numeric names', async () => {
    const names = ['10', '2', '__proto__', 'b'];
    const probabilities = jsonObject(
      names.map((name, index) => [
        name,
        {
          kind: 'number',
          lexeme: index === 0 ? '1' : '0',
          isInteger: true,
          value: index === 0 ? 1 : 0,
        },
      ]),
    );
    const mock = respondWith(
      jsonResponse(
        jsonObject([
          ['model', 'example/model'],
          [
            'answers',
            jsonObject([
              [
                'choice',
                jsonObject([
                  ['type', 'choice'],
                  ['choice', '10'],
                  ['probabilities', probabilities],
                ]),
              ],
            ]),
          ],
        ]),
      ),
    );
    const options = new Map(names.map((name) => [name, `Option ${name}`]));
    const choice = await envClient(mock).choose(ENV_SETTINGS, 'labels', {
      state: '',
      instructions: 'Pick one',
      options,
    });
    expect(choice.winner).toBe('10');
    expect([...choice.probabilities.keys()]).toEqual(names);
    expect('set' in choice.probabilities).toBe(false);
    expect(sentKeys(mock.requests[0]?.body, 'questions', 'choice', 'criteria')).toEqual(names);
  });
});

describe('abort signals', () => {
  it('rethrows a pre-aborted reason without reading the key', async () => {
    const store = new RecordingStore(SYNTHETIC_KEY);
    const mock = rejectingFetch();
    const client = new Client(standardTasks(), { keyStore: store, fetch: mock.fetch });
    const controller = new AbortController();
    const reason = new Error('caller stopped');
    controller.abort(reason);
    const signal = controller.signal;
    expect(
      await captureError(() =>
        client.complete(APP_SETTINGS, 'summary', SYNTHETIC_MESSAGES, { signal }),
      ),
    ).toBe(reason);
    expect(await captureError(() => client.keyStatus(APP_SETTINGS, { signal }))).toBe(reason);
    expect(await captureError(() => client.batchStatus(APP_SETTINGS, BATCH_ID, { signal }))).toBe(
      reason,
    );
    expect(store.actions).toEqual([]);
    expect(mock.requests).toEqual([]);
  });

  it('rethrows a mid-flight abort reason', async () => {
    const controller = new AbortController();
    const reason = new Error('caller stopped');
    const mock = mockFetch(() => {
      setTimeout(() => controller.abort(reason), 0);
      return {
        status: 200,
        headers: { get: () => null },
        body: { getReader: () => ({ read: () => new Promise(() => undefined) }) },
        arrayBuffer: () => new Promise(() => undefined),
      };
    });
    const error = await captureError(() =>
      envClient(mock).complete(ENV_SETTINGS, 'summary', SYNTHETIC_MESSAGES, {
        signal: controller.signal,
      }),
    );
    expect(error).toBe(reason);
  });

  it('handles a key-store rejection after the lookup cancels the call', async () => {
    const controller = new AbortController();
    const reason = new Error('caller stopped');
    const client = appClient(
      {
        getKey: async () => {
          controller.abort(reason);
          throw new Error('store failed');
        },
        setKey: () => undefined,
      },
      rejectingFetch(),
    );

    await expect(client.testConnection(APP_SETTINGS, { signal: controller.signal })).rejects.toBe(
      reason,
    );
  });

  it('reports the saved key when cancellation arrives during the store write', async () => {
    const controller = new AbortController();
    const store = new RecordingStore();
    const client = appClient({
      getKey: (provider) => store.getKey(provider),
      setKey: async (provider, key) => {
        controller.abort();
        await Promise.resolve();
        await store.setKey(provider, key);
      },
    });

    await expect(
      client.configure(APP_SETTINGS, { apiKey: SYNTHETIC_KEY, signal: controller.signal }),
    ).resolves.toBe(APP_SETTINGS);
    expect(await store.getKey(Provider.OPENROUTER)).toBe(SYNTHETIC_KEY);
  });

  it('preserves an abort reason with an HTTP status across request error mapping', async () => {
    const reason = new CamlockError('invalid_request', { statusCode: 404 });
    for (const request of ['modelInfo', 'batchStatus'] as const) {
      const controller = new AbortController();
      const signal = controller.signal;
      const client = envClient(
        mockFetch(() => {
          controller.abort(reason);
          return keyResponse();
        }),
      );
      const result =
        request === 'modelInfo'
          ? client.modelInfo(Provider.OPENROUTER, 'summary', { signal })
          : client.batchStatus(ENV_SETTINGS, BATCH_ID, { signal });
      await expect(result).rejects.toBe(reason);
    }
  });

  it('rejects a batch page when cancellation arrives during item validation', async () => {
    const controller = new AbortController();
    const reason = new CamlockError('invalid_request', { statusCode: 404 });
    const schedule = globalThis.setTimeout;
    const timer = vi.spyOn(globalThis, 'setTimeout').mockImplementation((callback, delay) => {
      if (delay === 0) controller.abort(reason);
      return schedule(callback, delay);
    });
    const client = envClient(respondWith(resultPage([resultRow('summary')])));
    await expect(
      client.batchResults(ENV_SETTINGS, BATCH_ID, {
        schema: { type: 'object' },
        signal: controller.signal,
      }),
    ).rejects.toBe(reason);
    expect(timer).toHaveBeenCalledWith(expect.any(Function), 0);
  });

  it('preserves cancellation from the environment callback before reporting a missing key', async () => {
    const controller = new AbortController();
    const reason = new Error('stop lookup');
    const client = new Client([], {
      environment: () => {
        controller.abort(reason);
        return undefined;
      },
      fetch: rejectingFetch().fetch,
    });
    await expect(client.keyStatus(ENV_SETTINGS, { signal: controller.signal })).rejects.toBe(
      reason,
    );
  });
});

describe('url base', () => {
  it('targets the OpenRouter API', async () => {
    const mock = respondWith(keyResponse());
    await envClient(mock).keyStatus(ENV_SETTINGS);
    expect(mock.requests[0]?.url).toBe(`${API}/v1/key`);
  });
});

describe('cross-provider isolation', () => {
  const VERCEL_ENV = new Settings(Provider.VERCEL, CredentialSource.ENVIRONMENT);
  const VERCEL_APP = new Settings(Provider.VERCEL, CredentialSource.APP_KEY);
  const REQUESTY_ENV = new Settings(Provider.REQUESTY, CredentialSource.ENVIRONMENT);
  const REQUESTY_APP = new Settings(Provider.REQUESTY, CredentialSource.APP_KEY);

  it('resolves environment variables independently per provider', async () => {
    const mock = rejectingFetch();
    const openRouterOnly = new Client([new Task('summary', ModelLevel.SMALL)], {
      environment: { [ENV_NAME]: SYNTHETIC_KEY },
      fetch: mock.fetch,
    });
    expect((await openRouterOnly.status(ENV_SETTINGS)).keyAvailable).toBe(true);
    expect((await openRouterOnly.status(VERCEL_ENV)).keyAvailable).toBe(false);
    expect((await openRouterOnly.status(REQUESTY_ENV)).keyAvailable).toBe(false);
    await expectCode(() => openRouterOnly.keyStatus(VERCEL_ENV), 'missing_key');
    await expectCode(
      () => openRouterOnly.complete(REQUESTY_ENV, 'summary', SYNTHETIC_MESSAGES),
      'missing_key',
    );

    const vercelOnly = new Client([new Task('summary', ModelLevel.SMALL)], {
      environment: { [VERCEL_ENV_NAME]: 'vercel-key' },
      fetch: mock.fetch,
    });
    expect((await vercelOnly.status(VERCEL_ENV)).keyAvailable).toBe(true);
    expect((await vercelOnly.status(ENV_SETTINGS)).keyAvailable).toBe(false);
    expect((await vercelOnly.status(REQUESTY_ENV)).keyAvailable).toBe(false);
    await expectCode(() => vercelOnly.keyStatus(ENV_SETTINGS), 'missing_key');
    await expectCode(
      () => vercelOnly.complete(REQUESTY_ENV, 'summary', SYNTHETIC_MESSAGES),
      'missing_key',
    );

    const requestyOnly = new Client([new Task('summary', ModelLevel.SMALL)], {
      environment: { [REQUESTY_ENV_NAME]: 'requesty-key' },
      fetch: mock.fetch,
    });
    expect((await requestyOnly.status(REQUESTY_ENV)).keyAvailable).toBe(true);
    expect((await requestyOnly.status(ENV_SETTINGS)).keyAvailable).toBe(false);
    expect((await requestyOnly.status(VERCEL_ENV)).keyAvailable).toBe(false);
    await expectCode(() => requestyOnly.keyStatus(ENV_SETTINGS), 'missing_key');
    await expectCode(() => requestyOnly.keyStatus(VERCEL_ENV), 'missing_key');
    expect(mock.requests).toEqual([]);
  });

  it('keeps keys isolated per provider in a shared store', async () => {
    const keys = new Map<Provider, string>();
    const store: KeyStore = {
      getKey: (provider) => keys.get(provider) ?? null,
      setKey: (provider, key) => {
        keys.set(provider, key);
      },
    };
    const mock = mockFetch((request) => {
      if (request.url === `${VERCEL_API}/credits`) {
        return jsonResponse(
          jsonObject([['balance', { kind: 'number', lexeme: '5', isInteger: true, value: 5 }]]),
        );
      }
      if (request.url === `${REQUESTY_API}/models`) {
        return jsonResponse(jsonObject([['data', []]]));
      }
      return keyResponse();
    });
    const client = new Client([new Task('summary', ModelLevel.SMALL)], {
      keyStore: store,
      environment: {},
      fetch: mock.fetch,
    });
    await client.configure(APP_SETTINGS, { apiKey: 'openrouter-key' });
    await client.configure(VERCEL_APP, { apiKey: 'vercel-key' });
    await client.configure(REQUESTY_APP, { apiKey: 'requesty-key' });
    expect(keys.get(Provider.OPENROUTER)).toBe('openrouter-key');
    expect(keys.get(Provider.VERCEL)).toBe('vercel-key');
    expect(keys.get(Provider.REQUESTY)).toBe('requesty-key');
    expect(mock.requests.map((request) => [request.url, request.headers['Authorization']])).toEqual(
      [
        [`${API}/v1/key`, 'Bearer openrouter-key'],
        [`${VERCEL_API}/credits`, 'Bearer vercel-key'],
        [`${REQUESTY_API}/models`, 'Bearer requesty-key'],
      ],
    );
  });

  it('rejects OpenRouter-only pinned tasks on Vercel and Requesty before reading keys', async () => {
    const store = new RecordingStore(null, true);
    const mock = rejectingFetch();
    const client = new Client([new Task('labels', { openrouter: PINNED_MODEL })], {
      keyStore: store,
      environment: {},
      fetch: mock.fetch,
    });
    await expectCode(
      () => client.complete(VERCEL_APP, 'labels', SYNTHETIC_MESSAGES),
      'invalid_task',
    );
    await expectCode(() => client.modelInfo(Provider.VERCEL, 'labels'), 'invalid_task');
    await expectCode(
      () => client.complete(REQUESTY_APP, 'labels', SYNTHETIC_MESSAGES),
      'invalid_task',
    );
    await expectCode(() => client.embed(REQUESTY_APP, 'labels', ['Draft']), 'invalid_task');
    await expectCode(() => client.modelInfo(Provider.REQUESTY, 'labels'), 'invalid_task');
    expect(store.actions).toEqual([]);
    expect(mock.requests).toEqual([]);
  });

  it('validates settings before rejecting unsupported Vercel and Requesty operations', async () => {
    const store = new RecordingStore(null, true);
    const mock = rejectingFetch();
    const client = new Client([], { keyStore: store, environment: {}, fetch: mock.fetch });
    await expectCode(
      () => client.decide({} as Settings, 'missing', { state: 's', questions: { q: 'Ask?' } }),
      'invalid_settings',
    );
    await expectCode(
      () => client.batchStatus(VERCEL_APP, 'a/b', { timeout: 0 }),
      'invalid_request',
    );
    await expectCode(
      () => client.batchResults(VERCEL_APP, 'a/b', { schema: { type: 'array' } }),
      'invalid_request',
    );
    await expectCode(() => client.keyStatus({} as Settings), 'invalid_settings');
    await expectCode(() => client.keyStatus(REQUESTY_APP), 'invalid_request');
    await expectCode(
      () => client.rerank(REQUESTY_APP, 'missing', { query: 'q', documents: ['d'] }),
      'invalid_request',
    );
    await expectCode(
      () => client.decide(REQUESTY_APP, 'missing', { state: 's', questions: { q: 'Ask?' } }),
      'invalid_request',
    );
    await expectCode(
      () =>
        client.choose(REQUESTY_APP, 'missing', {
          state: 's',
          instructions: 'Pick',
          options: { a: 'A', b: 'B' },
        }),
      'invalid_request',
    );
    await expectCode(
      () => client.batchStatus(REQUESTY_APP, 'a/b', { timeout: 0 }),
      'invalid_request',
    );
    await expectCode(
      () => client.batchResults(REQUESTY_APP, 'a/b', { schema: { type: 'array' } }),
      'invalid_request',
    );
    expect(store.actions).toEqual([]);
    expect(mock.requests).toEqual([]);
  });

  it.each([Privacy.NO_TRAINING, Privacy.ZDR])(
    'rejects Requesty %s privacy after model resolution and before schema or key lookup',
    async (privacy) => {
      const store = new RecordingStore(SYNTHETIC_KEY, true);
      const mock = rejectingFetch();
      const tasks = [
        new Task('labels', { requesty: PINNED_MODEL }, privacy),
        new Task('other', { openrouter: PINNED_MODEL }, privacy),
      ];
      const client = new Client(tasks, { keyStore: store, environment: {}, fetch: mock.fetch });
      await expectCode(
        () => client.complete(REQUESTY_APP, 'other', SYNTHETIC_MESSAGES),
        'invalid_task',
      );
      await expectCode(() => client.embed(REQUESTY_APP, 'other', ['Draft']), 'invalid_task');
      await expectCode(
        () =>
          client.complete(REQUESTY_APP, 'labels', SYNTHETIC_MESSAGES, {
            schema: { type: 'object' },
          }),
        'invalid_request',
      );
      await expectCode(
        () =>
          client.complete(REQUESTY_APP, 'labels', SYNTHETIC_MESSAGES, {
            schema: { type: 'array' },
          }),
        'invalid_request',
      );
      await expectCode(() => client.embed(REQUESTY_APP, 'labels', ['Draft']), 'invalid_request');
      expect(store.actions).toEqual([]);
      expect(mock.requests).toEqual([]);
    },
  );

  it('sends providerOptions for embed and rerank on Vercel without provider object', async () => {
    const mock = mockFetch(() => jsonResponse(jsonObject([['error', jsonObject([])]]), 400));
    const client = new Client([new Task('labels', { vercel: PINNED_MODEL }, Privacy.NO_TRAINING)], {
      environment: { [VERCEL_ENV_NAME]: SYNTHETIC_KEY },
      fetch: mock.fetch,
    });
    await expectFailure({ code: 'invalid_request', statusCode: 400 }, () =>
      client.embed(VERCEL_ENV, 'labels', ['Draft']),
    );
    await expectFailure({ code: 'invalid_request', statusCode: 400 }, () =>
      client.rerank(VERCEL_ENV, 'labels', { query: 'Draft', documents: ['Draft'] }),
    );
    for (const request of mock.requests) {
      const payload = sentPayload(request) as Record<string, unknown>;
      expect(payload).not.toHaveProperty('provider');
      expect(payload['providerOptions']).toEqual({ gateway: { disallowPromptTraining: true } });
    }
  });
});

describe('batch result pages', () => {
  it('returns text for schema-free rows and rejects responses beyond the requested limit', async () => {
    const rows = [resultRow('first'), resultRow('second')];
    const plain = envClient(respondWith(resultPage(rows)));
    const page = await plain.batchResults(ENV_SETTINGS, BATCH_ID);
    expect(page.results).toMatchObject([
      { id: 'first', error: null, completion: { text: '{}', parsed: null } },
      { id: 'second', error: null, completion: { text: '{}', parsed: null } },
    ]);

    const limited = envClient(respondWith(resultPage(rows)));
    await expectFailure({ code: 'invalid_response', statusCode: 200 }, () =>
      limited.batchResults(ENV_SETTINGS, BATCH_ID, { limit: 1 }),
    );
  });

  it('checks every result identifier before validating the first completion', async () => {
    const { BatchSchemaValidator } = await import('../src/internal/schema/index.js');
    const validate = vi.spyOn(BatchSchemaValidator.prototype, 'validate');
    const client = envClient(respondWith(resultPage([resultRow('first'), resultRow(' ')])));
    await expectFailure({ code: 'invalid_response', statusCode: 200 }, () =>
      client.batchResults(ENV_SETTINGS, BATCH_ID, { schema: { type: 'object' } }),
    );
    expect(validate).not.toHaveBeenCalled();
  });

  it('validates a full page with a bounded number of timer yields', async () => {
    vi.spyOn(performance, 'now').mockReturnValue(0);
    const timer = vi.spyOn(globalThis, 'setTimeout');
    const rows = Array.from({ length: 1000 }, (_, index) => resultRow(String(index)));
    const client = envClient(respondWith(resultPage(rows)));
    const page = await client.batchResults(ENV_SETTINGS, BATCH_ID, {
      schema: { type: 'object' },
      limit: 1000,
      timeout: 1,
    });
    expect(page.results.map(({ completion }) => completion?.parsed)).toEqual(rows.map(() => ({})));
    expect(timer.mock.calls.filter(([, delay]) => delay === 0)).toHaveLength(1);
  });

  it('rejects a page whose validation budget expires at the first yield', async () => {
    const clock = vi.spyOn(performance, 'now').mockReturnValue(0);
    const schedule = globalThis.setTimeout;
    vi.spyOn(globalThis, 'setTimeout').mockImplementation((callback, delay) => {
      if (delay === 0) clock.mockReturnValue(1_000);
      return schedule(callback, delay);
    });
    const client = envClient(respondWith(resultPage([resultRow('first')])));
    await expect(
      client.batchResults(ENV_SETTINGS, BATCH_ID, {
        schema: { type: 'object' },
        timeout: 1,
      }),
    ).rejects.toMatchObject({ code: 'timeout', statusCode: 200 });
  });
});

describe('schema preparation', () => {
  it('accepts settings and schemas made in a separate realm', async () => {
    const settings = Settings.fromMapping(
      runInNewContext('({ provider: "openrouter", credential_source: "environment" })'),
    );
    const schema = runInNewContext(
      '({ type: "object", properties: { label: { type: "string" } } })',
    ) as { type: 'object' };
    const client = envClient(respondWith(jsonResponse(chatBody('{"label":"Draft"}'))));
    const result = await client.complete(settings, 'labels', SYNTHETIC_MESSAGES, { schema });
    expect(result.parsed).toEqual({ label: 'Draft' });
  });

  it('snapshots the caller schema before yielding in each schema-aware operation', async () => {
    const schema = { type: 'object', properties: { label: { const: 'Draft' } } };
    const text = '{"label":"Draft"}';
    const completion = envClient(respondWith(jsonResponse(chatBody(text))));
    const pendingCompletion = completion.complete(ENV_SETTINGS, 'labels', SYNTHETIC_MESSAGES, {
      schema,
    });
    schema.properties.label.const = 'Updated';
    expect((await pendingCompletion).parsed).toEqual({ label: 'Draft' });

    schema.properties.label.const = 'Draft';
    const mock = respondWith(batchJobBody());
    const pendingSubmit = envClient(mock).submitBatch(ENV_SETTINGS, 'labels', BATCH_ITEMS, {
      schema,
    });
    schema.properties.label.const = 'Updated';
    expect((await pendingSubmit).id).toBe(BATCH_ID);
    const sent = sentPayload(mock.requests[0]);
    expect(sent).toMatchObject({
      requests: [
        {
          body: {
            response_format: {
              json_schema: { schema: { properties: { label: { const: 'Draft' } } } },
            },
          },
        },
        {
          body: {
            response_format: {
              json_schema: { schema: { properties: { label: { const: 'Draft' } } } },
            },
          },
        },
      ],
    });

    schema.properties.label.const = 'Draft';
    const batch = envClient(respondWith(resultPage([resultRow('summary', text)])));
    const pendingPage = batch.batchResults(ENV_SETTINGS, BATCH_ID, { schema });
    schema.properties.label.const = 'Updated';
    expect((await pendingPage).results[0]?.completion?.parsed).toEqual({ label: 'Draft' });
  });

  it('preserves exact completion text and projects finite numbers to JavaScript values', async () => {
    const schema = {
      type: 'object',
      properties: { total: { exclusiveMinimum: 9007199254740992 } },
    };
    const text = '{"total":9007199254740993}';
    const client = envClient(respondWith(jsonResponse(chatBody(text))));
    const result = await client.complete(ENV_SETTINGS, 'labels', SYNTHETIC_MESSAGES, { schema });
    expect(result.text).toBe(text);
    expect(result.parsed['total']).toBe(9007199254740992);
    const tooLarge = envClient(respondWith(jsonResponse(chatBody(`{"total":${'9'.repeat(311)}}`))));
    await expectFailure({ code: 'invalid_structured_output', statusCode: 200 }, () =>
      tooLarge.complete(ENV_SETTINGS, 'labels', SYNTHETIC_MESSAGES, { schema }),
    );
  });

  it('prepares the schema before reading the key', async () => {
    const store = new RecordingStore(SYNTHETIC_KEY);
    const client = new Client(standardTasks(), { keyStore: store, fetch: rejectingFetch().fetch });
    await expectCode(
      () =>
        client.complete(APP_SETTINGS, 'labels', SYNTHETIC_MESSAGES, { schema: { type: 'string' } }),
      'invalid_schema',
    );
    expect(store.actions).toEqual([]);
  });
});

// Resets the module registry, so it runs last.
describe('schema loading', () => {
  it('imports the schema validator only when a schema is given', async () => {
    vi.resetModules();
    let loaded = 0;
    vi.doMock('../src/internal/schema/index.js', async (importOriginal) => {
      loaded += 1;
      return importOriginal();
    });
    try {
      const fresh = await import('../src/index.js');
      const settings = new fresh.Settings(Provider.OPENROUTER, CredentialSource.ENVIRONMENT);
      const tasks = [new fresh.Task('labels', { openrouter: PINNED_MODEL })];
      const answer = (text: string) => {
        const mock = respondWith(jsonResponse(chatBody(text)));
        return new fresh.Client(tasks, {
          environment: { [ENV_NAME]: SYNTHETIC_KEY },
          fetch: mock.fetch,
        });
      };
      const plain = await answer('Synthetic answer').complete(
        settings,
        'labels',
        SYNTHETIC_MESSAGES,
      );
      expect(plain.parsed).toBeNull();
      expect(loaded).toBe(0);
      const structured = await answer('{"labels":[]}').complete(
        settings,
        'labels',
        SYNTHETIC_MESSAGES,
        {
          schema: structuredSchema(),
        },
      );
      expect(structured.parsed).toEqual({ labels: [] });
      expect(loaded).toBe(1);
    } finally {
      vi.doUnmock('../src/internal/schema/index.js');
      vi.resetModules();
    }
  });
});
