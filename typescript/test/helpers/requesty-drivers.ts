import { expect } from 'vitest';
import {
  Client,
  CredentialSource,
  ModelLevel,
  Privacy,
  Provider,
  Settings,
  Task,
  type JSONObject,
  type ListModelsOptions,
  type ModelInfo,
  type RequestKind,
} from '../../src/index.js';
import type { StrictJsonObject } from '../../src/internal/json.js';
import type { FixtureDriver } from './contract-drivers.js';
import {
  arr,
  encodeJson,
  expectedError,
  expectedUsage,
  expectFailure,
  fixtureResponse,
  float,
  has,
  int,
  jsonObject,
  loadFixture,
  member,
  mockFetch,
  obj,
  plain,
  RecordingStore,
  rejectingFetch,
  replacing,
  REQUESTY_API,
  REQUESTY_ENV_NAME,
  required,
  respondWith,
  sentPayload,
  str,
  SYNTHETIC_KEY,
  syntheticResponse,
  type MockFetch,
} from './fixtures.js';
import {
  BATCH_ID,
  BATCH_ITEMS,
  caseName,
  catalogInfo,
  chatBody,
  expectSingleRequest,
  merged,
  PINNED_MODEL,
  run,
  SERVING_MODEL,
  SYNTHETIC_MESSAGES,
} from './openrouter-drivers.js';

export const REQUESTY_ENV_SETTINGS = new Settings(Provider.REQUESTY, CredentialSource.ENVIRONMENT);
export const REQUESTY_APP_SETTINGS = new Settings(Provider.REQUESTY, CredentialSource.APP_KEY);

export const REQUESTY_UNREPRESENTABLE_FIXTURE_CASES: Readonly<Record<string, readonly string[]>> = {
  request_options: ['integral_float_max_output_tokens'],
};

const CATALOG_MODEL = 'example/chat-model';
const EMBED_TEXTS = ['Synthetic prompt one', 'Synthetic prompt two'];

function requestyTasks(): Task[] {
  return [
    new Task('summary', ModelLevel.SMALL),
    new Task('labels', { [Provider.REQUESTY]: PINNED_MODEL }),
  ];
}

function requestyClient(mock: MockFetch, tasks: Task[] = requestyTasks()): Client {
  return new Client(tasks, {
    environment: { [REQUESTY_ENV_NAME]: SYNTHETIC_KEY },
    fetch: mock.fetch,
  });
}

function requestyStructuredSchema(): JSONObject {
  const structured = required(obj(member(loadFixture('requesty'), 'structured')), 'structured');
  return plain(member(structured, 'schema')) as JSONObject;
}

function catalogFetch(item: StrictJsonObject): MockFetch {
  const responses = required(obj(member(item, 'responses')), 'responses');
  return mockFetch((request) => {
    const response = obj(member(responses, 'list'));
    if (response === null) throw new Error(`unexpected catalog request to ${request.url}`);
    return fixtureResponse(response);
  });
}

function checkCatalogRequests(mock: MockFetch, item: StrictJsonObject): void {
  const label = caseName(item);
  const responses = required(obj(member(item, 'responses')), 'responses');
  expect(mock.requests.length, label).toBe(responses.entries.size);
  for (const request of mock.requests) {
    expect(request.method, label).toBe('GET');
    expect(request.url, label).toBe(`${REQUESTY_API}/models`);
    expect(request.headers['Authorization'], label).toBeUndefined();
    expect(request.body, label).toBeUndefined();
    expect(request.url.includes(SYNTHETIC_KEY), label).toBe(false);
  }
}

async function completeWithBody(item: StrictJsonObject, body: StrictJsonObject): Promise<void> {
  const client = requestyClient(respondWith(syntheticResponse(200, encodeJson(body))));
  const code = required(str(member(item, 'error')), 'error') as Parameters<
    typeof expectFailure
  >[0]['code'];
  await expectFailure(
    { code, statusCode: 200 },
    () => client.complete(REQUESTY_ENV_SETTINGS, 'summary', SYNTHETIC_MESSAGES),
    caseName(item),
  );
}

export const requestyDrivers: Readonly<Record<string, FixtureDriver>> = {
  key_checks: async (item) => {
    const mock = respondWith(fixtureResponse(item));
    const client = requestyClient(mock);
    await run(
      item,
      () => client.testConnection(REQUESTY_ENV_SETTINGS),
      (result) => expect(result).toBeUndefined(),
    );
    const request = expectSingleRequest(mock, 'GET', `${REQUESTY_API}/models`, caseName(item));
    expect(request.body).toBeUndefined();
  },

  model_info_responses: async (item) => {
    const args = obj(member(item, 'arguments'));
    const model = str(member(args, 'model')) ?? CATALOG_MODEL;
    const privacy = (str(member(args, 'privacy')) ?? 'standard') as Privacy;
    const task = new Task('catalog', { [Provider.REQUESTY]: model }, privacy);
    const mock = catalogFetch(item);
    const client = new Client([task], {
      keyStore: new RecordingStore(null, true),
      environment: { [REQUESTY_ENV_NAME]: SYNTHETIC_KEY },
      fetch: mock.fetch,
    });
    await run(
      item,
      () => client.modelInfo(Provider.REQUESTY, 'catalog'),
      (info) => {
        const expected = required(obj(member(item, 'expected')), 'expected');
        const actual = info as ModelInfo;
        expect({ ...actual, requestKinds: new Set(actual.requestKinds) }, caseName(item)).toEqual(
          catalogInfo(expected, Provider.REQUESTY),
        );
      },
    );
    checkCatalogRequests(mock, item);
  },

  model_list_responses: async (item) => {
    const args = required(obj(member(item, 'arguments')), 'arguments');
    const kind = required(str(member(args, 'kind')), 'kind') as RequestKind;
    const privacy = (str(member(args, 'privacy')) ?? 'standard') as ListModelsOptions['privacy'];
    const mock = catalogFetch(item);
    const client = new Client([], {
      keyStore: new RecordingStore(null, true),
      environment: { [REQUESTY_ENV_NAME]: SYNTHETIC_KEY },
      fetch: mock.fetch,
    });
    await run(
      item,
      () => client.listModels(Provider.REQUESTY, kind, { privacy }),
      (models) => {
        const expected = required(arr(member(item, 'expected')), 'expected').map((entry) =>
          catalogInfo(required(obj(entry), 'expected model'), Provider.REQUESTY),
        );
        const actual = (models as readonly ModelInfo[]).map((model) => ({
          ...model,
          requestKinds: new Set(model.requestKinds),
        }));
        expect(actual, caseName(item)).toEqual(expected);
      },
    );
    checkCatalogRequests(mock, item);
  },

  http_errors: async (item) => {
    const fallback = has(item, 'body') ? undefined : new TextEncoder().encode(SYNTHETIC_KEY);
    const client = requestyClient(respondWith(fixtureResponse(item, fallback)));
    await expectFailure(
      required(expectedError(item), 'error'),
      () => client.complete(REQUESTY_ENV_SETTINGS, 'summary', SYNTHETIC_MESSAGES),
      caseName(item),
    );
  },

  completion_choices: async (item) => {
    const body = jsonObject([
      ['model', SERVING_MODEL],
      ['choices', [required(member(item, 'choice'), 'choice')]],
    ]);
    await completeWithBody(item, body);
  },

  completion_responses: async (item) => {
    const client = requestyClient(respondWith(fixtureResponse(item)));
    await expectFailure(
      required(expectedError(item), 'error'),
      () => client.complete(REQUESTY_ENV_SETTINGS, 'summary', SYNTHETIC_MESSAGES),
      caseName(item),
    );
  },

  request_options: async (item) => {
    const options = required(obj(member(item, 'options')), 'options');
    const privacy = (str(member(item, 'privacy')) ?? 'standard') as Privacy;
    const mock = respondWith(syntheticResponse(200, encodeJson(chatBody())));
    const store = new RecordingStore(SYNTHETIC_KEY);
    const client = new Client([new Task('summary', ModelLevel.SMALL, privacy)], {
      keyStore: store,
      environment: {},
      fetch: mock.fetch,
    });
    const callOptions: Record<string, unknown> = {};
    if (has(options, 'reasoning_effort')) {
      callOptions['reasoningEffort'] = plain(member(options, 'reasoning_effort'));
    }
    if (has(options, 'max_output_tokens')) {
      callOptions['maxOutputTokens'] = plain(member(options, 'max_output_tokens'));
    }
    const call = (): Promise<unknown> =>
      client.complete(REQUESTY_APP_SETTINGS, 'summary', SYNTHETIC_MESSAGES, callOptions as never);
    const expected = expectedError(item);
    if (expected !== null) {
      await expectFailure(expected, call, caseName(item));
      expect(mock.requests).toEqual([]);
      expect(store.actions).toEqual([]);
      return;
    }
    await call();
    const base = {
      model: 'openai/gpt-5.6-luna',
      stream: false,
      messages: [
        { role: 'system', content: 'Keep it short.' },
        { role: 'user', content: 'Synthetic prompt' },
      ],
    };
    const payload = sentPayload(mock.requests[0]) as Record<string, unknown>;
    expect(payload, caseName(item)).toEqual(merged(base, plain(member(item, 'payload'))));
    expect(payload, caseName(item)).not.toHaveProperty('reasoning');
  },

  usage: async (item) => {
    let body = chatBody();
    const usage = member(item, 'usage');
    if (usage !== undefined) body = replacing(body, 'usage', usage);
    const client = requestyClient(respondWith(syntheticResponse(200, encodeJson(body))));
    const completion = await client.complete(REQUESTY_ENV_SETTINGS, 'summary', SYNTHETIC_MESSAGES);
    expect(completion, caseName(item)).toEqual({
      provider: Provider.REQUESTY,
      model: SERVING_MODEL,
      text: 'Synthetic answer',
      parsed: null,
      usage: expectedUsage(member(item, 'expected')),
    });
  },

  structured: async (structured) => {
    const schema = plain(member(structured, 'schema')) as JSONObject;
    const validText = required(str(member(structured, 'valid_text')), 'valid_text');
    const task = new Task('labels', { [Provider.REQUESTY]: PINNED_MODEL }, Privacy.STANDARD);
    const mock = respondWith(syntheticResponse(200, encodeJson(chatBody(validText))));
    const original = structuredClone(schema);
    const completion = await requestyClient(mock, [task]).complete(
      REQUESTY_ENV_SETTINGS,
      'labels',
      SYNTHETIC_MESSAGES,
      { schema },
    );
    expect(completion).toEqual({
      provider: Provider.REQUESTY,
      model: SERVING_MODEL,
      text: validText,
      parsed: plain(member(structured, 'expected')),
      usage: null,
    });
    expect(schema).toEqual(original);
    const payload = sentPayload(mock.requests[0]) as Record<string, unknown>;
    expect(payload['model']).toBe(PINNED_MODEL);
    expect(payload).not.toHaveProperty('provider');
    expect(payload).not.toHaveProperty('providerOptions');
    expect(payload['response_format']).toEqual({
      type: 'json_schema',
      json_schema: { name: 'camlock_response', strict: true, schema },
    });
  },

  'structured.invalid_text': async (item) => {
    const text = required(str(member(item, 'text')), 'text');
    const mock = respondWith(syntheticResponse(200, encodeJson(chatBody(text))));
    await expectFailure(
      { code: 'invalid_structured_output', statusCode: 200 },
      () =>
        requestyClient(mock).complete(REQUESTY_ENV_SETTINGS, 'labels', SYNTHETIC_MESSAGES, {
          schema: requestyStructuredSchema(),
        }),
      caseName(item),
    );
    expect(mock.requests.length).toBe(1);
  },

  embedding_responses: async (item) => {
    const args = obj(member(item, 'arguments'));
    const dimensions = int(member(args, 'dimensions'));
    const inputType = str(member(args, 'input_type'));
    const mock = respondWith(fixtureResponse(item));
    const client = requestyClient(mock);
    await run(
      item,
      () => client.embed(REQUESTY_ENV_SETTINGS, 'labels', EMBED_TEXTS, { dimensions, inputType }),
      (result) => {
        const expected = required(obj(member(item, 'expected')), 'expected');
        const vectors = required(arr(member(expected, 'vectors')), 'vectors').map((vector) =>
          required(arr(vector), 'vector').map((value) => required(float(value), 'element')),
        );
        expect(result, caseName(item)).toEqual({
          provider: Provider.REQUESTY,
          model: str(member(member(item, 'body'), 'model')),
          vectors,
          dimensions: int(member(expected, 'dimensions')),
          usage: expectedUsage(member(expected, 'usage')),
        });
      },
    );
    const request = expectSingleRequest(mock, 'POST', `${REQUESTY_API}/embeddings`, caseName(item));
    const base = { model: PINNED_MODEL, input: EMBED_TEXTS, encoding_format: 'base64' };
    expect(sentPayload(request), caseName(item)).toEqual(merged(base, plain(args ?? undefined)));
  },

  unsupported_operations: async (item) => {
    const operation = required(str(member(item, 'operation')), 'operation');
    const store = new RecordingStore(null, true);
    const mock = rejectingFetch();
    const client = new Client([], { keyStore: store, environment: {}, fetch: mock.fetch });
    const badSchema = { type: 'array' } as unknown as JSONObject;
    const invoke = (): Promise<unknown> => {
      switch (operation) {
        case 'key_status':
          return client.keyStatus(REQUESTY_APP_SETTINGS);
        case 'rerank':
          return client.rerank(REQUESTY_APP_SETTINGS, 'missing', {
            query: 'q',
            documents: ['d'],
          });
        case 'decide':
          return client.decide(REQUESTY_APP_SETTINGS, 'missing', {
            state: 's',
            questions: { q: 'Ask?' },
          });
        case 'choose':
          return client.choose(REQUESTY_APP_SETTINGS, 'missing', {
            state: 's',
            instructions: 'Pick',
            options: { a: 'A', b: 'B' },
          });
        case 'submit_batch':
          return client.submitBatch(REQUESTY_APP_SETTINGS, 'missing', BATCH_ITEMS, {
            schema: badSchema,
          });
        case 'batch_status':
          return client.batchStatus(REQUESTY_APP_SETTINGS, BATCH_ID);
        case 'batch_results':
          return client.batchResults(REQUESTY_APP_SETTINGS, BATCH_ID, { schema: badSchema });
        case 'cancel_batch':
          return client.cancelBatch(REQUESTY_APP_SETTINGS, BATCH_ID);
        case 'delete_batch':
          return client.deleteBatch(REQUESTY_APP_SETTINGS, BATCH_ID);
        default:
          throw new Error(`unknown unsupported operation ${operation}`);
      }
    };
    await expectFailure(required(expectedError(item), 'error'), invoke, caseName(item));
    expect(store.actions, caseName(item)).toEqual([]);
    expect(mock.requests, caseName(item)).toEqual([]);
  },
};
