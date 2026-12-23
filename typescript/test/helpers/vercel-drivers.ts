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
  required,
  respondWith,
  sentPayload,
  str,
  SYNTHETIC_KEY,
  syntheticResponse,
  VERCEL_API,
  VERCEL_ENV_NAME,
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

export const VERCEL_ENV_SETTINGS = new Settings(Provider.VERCEL, CredentialSource.ENVIRONMENT);
export const VERCEL_APP_SETTINGS = new Settings(Provider.VERCEL, CredentialSource.APP_KEY);

export const VERCEL_UNREPRESENTABLE_FIXTURE_CASES: Readonly<Record<string, readonly string[]>> = {
  request_options: ['integral_float_max_output_tokens'],
};

const CATALOG_MODEL = 'example/chat-model';
const EMBED_TEXTS = ['Synthetic prompt one', 'Synthetic prompt two'];
const RERANK_QUERY = 'Synthetic prompt query';
const RERANK_DOCUMENTS = ['Synthetic prompt one', 'Synthetic prompt two', 'Synthetic prompt three'];

function vercelTasks(): Task[] {
  return [
    new Task('summary', ModelLevel.SMALL),
    new Task('labels', { [Provider.VERCEL]: PINNED_MODEL }),
  ];
}

function vercelClient(mock: MockFetch, tasks: Task[] = vercelTasks()): Client {
  return new Client(tasks, {
    environment: { [VERCEL_ENV_NAME]: SYNTHETIC_KEY },
    fetch: mock.fetch,
  });
}

function vercelStructuredSchema(): JSONObject {
  const structured = required(obj(member(loadFixture('vercel'), 'structured')), 'structured');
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
    expect(request.url, label).toBe(`${VERCEL_API}/models`);
    expect(request.headers['Authorization'], label).toBeUndefined();
    expect(request.body, label).toBeUndefined();
    expect(request.url.includes(SYNTHETIC_KEY), label).toBe(false);
  }
}

async function completeWithBody(item: StrictJsonObject, body: StrictJsonObject): Promise<void> {
  const client = vercelClient(respondWith(syntheticResponse(200, encodeJson(body))));
  const code = required(str(member(item, 'error')), 'error') as Parameters<
    typeof expectFailure
  >[0]['code'];
  await expectFailure(
    { code, statusCode: 200 },
    () => client.complete(VERCEL_ENV_SETTINGS, 'summary', SYNTHETIC_MESSAGES),
    caseName(item),
  );
}

export const vercelDrivers: Readonly<Record<string, FixtureDriver>> = {
  key_checks: async (item) => {
    const mock = respondWith(fixtureResponse(item));
    const client = vercelClient(mock);
    await run(
      item,
      () => client.testConnection(VERCEL_ENV_SETTINGS),
      (result) => expect(result).toBeUndefined(),
    );
    const request = expectSingleRequest(mock, 'GET', `${VERCEL_API}/credits`, caseName(item));
    expect(request.body).toBeUndefined();
  },

  key_status_responses: async (item) => {
    const mock = respondWith(fixtureResponse(item));
    const client = vercelClient(mock);
    await run(
      item,
      () => client.keyStatus(VERCEL_ENV_SETTINGS),
      (status) => {
        const expected = required(obj(member(item, 'expected')), 'expected');
        expect(status, caseName(item)).toEqual({
          kind: 'account_credits',
          provider: Provider.VERCEL,
          balance: float(member(expected, 'balance')),
          totalUsed: float(member(expected, 'total_used')),
        });
      },
    );
    expectSingleRequest(mock, 'GET', `${VERCEL_API}/credits`, caseName(item));
  },

  model_info_responses: async (item) => {
    const args = obj(member(item, 'arguments'));
    const model = str(member(args, 'model')) ?? CATALOG_MODEL;
    const privacy = (str(member(args, 'privacy')) ?? 'standard') as Privacy;
    const task = new Task('catalog', { [Provider.VERCEL]: model }, privacy);
    const mock = catalogFetch(item);
    const client = new Client([task], {
      keyStore: new RecordingStore(null, true),
      environment: { [VERCEL_ENV_NAME]: SYNTHETIC_KEY },
      fetch: mock.fetch,
    });
    await run(
      item,
      () => client.modelInfo(Provider.VERCEL, 'catalog'),
      (info) => {
        const expected = required(obj(member(item, 'expected')), 'expected');
        const actual = info as ModelInfo;
        expect({ ...actual, requestKinds: new Set(actual.requestKinds) }, caseName(item)).toEqual(
          catalogInfo(expected, Provider.VERCEL),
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
      environment: { [VERCEL_ENV_NAME]: SYNTHETIC_KEY },
      fetch: mock.fetch,
    });
    await run(
      item,
      () => client.listModels(Provider.VERCEL, kind, { privacy }),
      (models) => {
        const expected = required(arr(member(item, 'expected')), 'expected').map((entry) =>
          catalogInfo(required(obj(entry), 'expected model'), Provider.VERCEL),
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
    const client = vercelClient(respondWith(fixtureResponse(item, fallback)));
    await expectFailure(
      required(expectedError(item), 'error'),
      () => client.complete(VERCEL_ENV_SETTINGS, 'summary', SYNTHETIC_MESSAGES),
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
    const client = vercelClient(respondWith(fixtureResponse(item)));
    await expectFailure(
      required(expectedError(item), 'error'),
      () => client.complete(VERCEL_ENV_SETTINGS, 'summary', SYNTHETIC_MESSAGES),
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
      client.complete(VERCEL_APP_SETTINGS, 'summary', SYNTHETIC_MESSAGES, callOptions as never);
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
    expect(sentPayload(mock.requests[0]), caseName(item)).toEqual(
      merged(base, plain(member(item, 'payload'))),
    );
  },

  usage: async (item) => {
    let body = chatBody();
    const usage = member(item, 'usage');
    if (usage !== undefined) body = replacing(body, 'usage', usage);
    const client = vercelClient(respondWith(syntheticResponse(200, encodeJson(body))));
    const completion = await client.complete(VERCEL_ENV_SETTINGS, 'summary', SYNTHETIC_MESSAGES);
    expect(completion, caseName(item)).toEqual({
      provider: Provider.VERCEL,
      model: SERVING_MODEL,
      text: 'Synthetic answer',
      parsed: null,
      usage: expectedUsage(member(item, 'expected')),
    });
  },

  structured: async (structured) => {
    const schema = plain(member(structured, 'schema')) as JSONObject;
    const validText = required(str(member(structured, 'valid_text')), 'valid_text');
    const privacyCases: ReadonlyArray<readonly [Privacy, Record<string, unknown> | undefined]> = [
      [Privacy.STANDARD, undefined],
      [Privacy.NO_TRAINING, { gateway: { disallowPromptTraining: true } }],
      [Privacy.ZDR, { gateway: { zeroDataRetention: true } }],
    ];
    for (const [privacy, expectedOptions] of privacyCases) {
      const task = new Task('labels', { [Provider.VERCEL]: PINNED_MODEL }, privacy);
      const mock = respondWith(syntheticResponse(200, encodeJson(chatBody(validText))));
      const original = structuredClone(schema);
      const completion = await vercelClient(mock, [task]).complete(
        VERCEL_ENV_SETTINGS,
        'labels',
        SYNTHETIC_MESSAGES,
        { schema },
      );
      expect(completion, privacy).toEqual({
        provider: Provider.VERCEL,
        model: SERVING_MODEL,
        text: validText,
        parsed: plain(member(structured, 'expected')),
        usage: null,
      });
      expect(schema, privacy).toEqual(original);
      const payload = sentPayload(mock.requests[0]) as Record<string, unknown>;
      expect(payload['model'], privacy).toBe(PINNED_MODEL);
      expect(payload, privacy).not.toHaveProperty('provider');
      expect(payload['providerOptions'], privacy).toEqual(expectedOptions);
      expect(payload['response_format'], privacy).toEqual({
        type: 'json_schema',
        json_schema: { name: 'camlock_response', strict: true, schema },
      });
    }
  },

  'structured.invalid_text': async (item) => {
    const text = required(str(member(item, 'text')), 'text');
    const mock = respondWith(syntheticResponse(200, encodeJson(chatBody(text))));
    await expectFailure(
      { code: 'invalid_structured_output', statusCode: 200 },
      () =>
        vercelClient(mock).complete(VERCEL_ENV_SETTINGS, 'labels', SYNTHETIC_MESSAGES, {
          schema: vercelStructuredSchema(),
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
    const client = vercelClient(mock);
    await run(
      item,
      () => client.embed(VERCEL_ENV_SETTINGS, 'labels', EMBED_TEXTS, { dimensions, inputType }),
      (result) => {
        const expected = required(obj(member(item, 'expected')), 'expected');
        const vectors = required(arr(member(expected, 'vectors')), 'vectors').map((vector) =>
          required(arr(vector), 'vector').map((value) => required(float(value), 'element')),
        );
        expect(result, caseName(item)).toEqual({
          provider: Provider.VERCEL,
          model: str(member(member(item, 'body'), 'model')),
          vectors,
          dimensions: int(member(expected, 'dimensions')),
          usage: expectedUsage(member(expected, 'usage')),
        });
      },
    );
    const request = expectSingleRequest(mock, 'POST', `${VERCEL_API}/embeddings`, caseName(item));
    const base = { model: PINNED_MODEL, input: EMBED_TEXTS, encoding_format: 'base64' };
    expect(sentPayload(request), caseName(item)).toEqual(merged(base, plain(args ?? undefined)));
  },

  rerank_responses: async (item) => {
    const topN = int(member(obj(member(item, 'arguments')), 'top_n'));
    const mock = respondWith(fixtureResponse(item));
    const client = vercelClient(mock);
    await run(
      item,
      () =>
        client.rerank(VERCEL_ENV_SETTINGS, 'labels', {
          query: RERANK_QUERY,
          documents: RERANK_DOCUMENTS,
          topN,
        }),
      (result) => {
        const expected = required(obj(member(item, 'expected')), 'expected');
        const results = required(arr(member(expected, 'results')), 'results').map((value) => ({
          index: int(member(value, 'index')),
          relevanceScore: float(member(value, 'relevance_score')),
        }));
        expect(result, caseName(item)).toEqual({
          provider: Provider.VERCEL,
          model: required(str(member(expected, 'model')), 'expected model'),
          results,
          usage: expectedUsage(member(expected, 'usage')),
        });
      },
    );
    const request = expectSingleRequest(mock, 'POST', `${VERCEL_API}/rerank`, caseName(item));
    const sent: Record<string, unknown> = {
      model: PINNED_MODEL,
      query: RERANK_QUERY,
      documents: RERANK_DOCUMENTS,
      return_documents: false,
    };
    if (topN !== null) sent['top_n'] = Math.min(topN, RERANK_DOCUMENTS.length);
    expect(sentPayload(request), caseName(item)).toEqual(sent);
  },

  unsupported_operations: async (item) => {
    const operation = required(str(member(item, 'operation')), 'operation');
    const store = new RecordingStore(null, true);
    const mock = rejectingFetch();
    const client = new Client([], { keyStore: store, environment: {}, fetch: mock.fetch });
    const badSchema = { type: 'array' } as unknown as JSONObject;
    const invoke = (): Promise<unknown> => {
      switch (operation) {
        case 'decide':
          return client.decide(VERCEL_APP_SETTINGS, 'missing', {
            state: 's',
            questions: { q: 'Ask?' },
          });
        case 'choose':
          return client.choose(VERCEL_APP_SETTINGS, 'missing', {
            state: 's',
            instructions: 'Pick',
            options: { a: 'A', b: 'B' },
          });
        case 'submit_batch':
          return client.submitBatch(VERCEL_APP_SETTINGS, 'missing', BATCH_ITEMS, {
            schema: badSchema,
          });
        case 'batch_status':
          return client.batchStatus(VERCEL_APP_SETTINGS, BATCH_ID);
        case 'batch_results':
          return client.batchResults(VERCEL_APP_SETTINGS, BATCH_ID, { schema: badSchema });
        case 'cancel_batch':
          return client.cancelBatch(VERCEL_APP_SETTINGS, BATCH_ID);
        case 'delete_batch':
          return client.deleteBatch(VERCEL_APP_SETTINGS, BATCH_ID);
        default:
          throw new Error(`unknown unsupported operation ${operation}`);
      }
    };
    await expectFailure(required(expectedError(item), 'error'), invoke, caseName(item));
    expect(store.actions, caseName(item)).toEqual([]);
    expect(mock.requests, caseName(item)).toEqual([]);
  },
};
