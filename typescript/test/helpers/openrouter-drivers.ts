import { expect } from 'vitest';
import {
  Client,
  CredentialSource,
  ModelLevel,
  Provider,
  Settings,
  Task,
  type BatchJob,
  type BatchRequest,
  type ErrorCode,
  type JSONObject,
  type ListModelsOptions,
  type Message,
  type ModelInfo,
  type Privacy,
  type RequestKind,
} from '../../src/index.js';
import { isStrictJsonNumber, type StrictJsonObject } from '../../src/internal/json.js';
import {
  API,
  arr,
  encodeJson,
  ENV_NAME,
  expectedError,
  expectedUsage,
  expectFailure,
  expectRedacted,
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
  replacing,
  required,
  respondWith,
  sentPayload,
  str,
  SYNTHETIC_KEY,
  syntheticResponse,
  type MockFetch,
  type SentRequest,
} from './fixtures.js';
import type { FixtureDriver } from './contract-drivers.js';

export const PINNED_MODEL = 'example/pinned-model-v2';
export const SERVING_MODEL = 'example/serving-model-v2';
export const ENV_SETTINGS = new Settings(Provider.OPENROUTER, CredentialSource.ENVIRONMENT);
export const APP_SETTINGS = new Settings(Provider.OPENROUTER, CredentialSource.APP_KEY);
export const SYNTHETIC_MESSAGES: readonly Message[] = [
  { role: 'system', content: 'Keep it short.' },
  { role: 'user', content: 'Synthetic prompt' },
];
export const BATCH_ID = 'batch_synthetic01';
export const BATCHES_URL = `${API}/v1/batches`;
export const BATCH_URL = `${BATCHES_URL}/${BATCH_ID}`;
export const VALID_STRUCTURED_TEXT = '{"labels":[{"name":"draft","confidence":0.5}]}';
export const BATCH_ITEMS: readonly BatchRequest[] = [
  { id: 'first', messages: [{ role: 'user', content: 'Synthetic prompt one' }] },
  {
    id: 'second',
    messages: [
      { role: 'system', content: 'Keep it short.' },
      { role: 'user', content: 'Synthetic prompt two' },
    ],
    reasoningEffort: 'high',
    maxOutputTokens: 128,
  },
];

export const UNREPRESENTABLE_FIXTURE_CASES: Readonly<Record<string, readonly string[]>> = {
  request_options: ['integral_float_max_output_tokens'],
};

const CATALOG_MODEL = 'example/chat-model';
const DECISION_STATE = 'Synthetic prompt';
const DECISION_QUESTIONS = {
  'needs-review': 'Does the record need more review?',
  seen: 'Has a reviewer already read the record?',
};
const CHOICE_INSTRUCTIONS = 'Synthetic prompt: which team owns this?';
const CHOICE_OPTIONS = {
  account: 'Synthetic prompt: sign-in and profile',
  frontend: 'Synthetic prompt: screens and layout',
  payments: 'Synthetic prompt: billing & refunds',
};
const EMBED_TEXTS = ['Synthetic prompt one', 'Synthetic prompt two'];
const RERANK_QUERY = 'Synthetic prompt query';
const RERANK_DOCUMENTS = ['Synthetic prompt one', 'Synthetic prompt two', 'Synthetic prompt three'];
const MODALITIES: Readonly<Record<string, string>> = {
  completion: 'text',
  decision: 'decisions',
  embedding: 'embeddings',
  rerank: 'rerank',
};

export function standardTasks(): Task[] {
  return [
    new Task('summary', ModelLevel.SMALL),
    new Task('labels', { [Provider.OPENROUTER]: PINNED_MODEL }),
  ];
}

export function envClient(mock: MockFetch, tasks: Task[] = standardTasks()): Client {
  return new Client(tasks, { environment: { [ENV_NAME]: SYNTHETIC_KEY }, fetch: mock.fetch });
}

export function chatBody(text = 'Synthetic answer'): StrictJsonObject {
  return jsonObject([
    ['model', SERVING_MODEL],
    [
      'choices',
      [
        jsonObject([
          ['finish_reason', 'stop'],
          [
            'message',
            jsonObject([
              ['role', 'assistant'],
              ['content', text],
            ]),
          ],
        ]),
      ],
    ],
  ]);
}

export function structuredSchema(): JSONObject {
  const structured = required(obj(member(loadFixture('openrouter'), 'structured')), 'structured');
  return plain(member(structured, 'schema')) as JSONObject;
}

export function caseName(item: StrictJsonObject): string {
  return str(member(item, 'name')) ?? String(int(member(item, 'status')));
}

export function expectSingleRequest(
  mock: MockFetch,
  method: string,
  url: string,
  label: string,
): SentRequest {
  expect(mock.requests.length, label).toBe(1);
  const request = required(mock.requests[0], 'request');
  expect(request.method, label).toBe(method);
  expect(request.url, label).toBe(url);
  expect(request.headers['Authorization'], label).toBe(`Bearer ${SYNTHETIC_KEY}`);
  expect(request.headers['Accept-Encoding'], label).toBe('identity');
  return request;
}

export function merged(base: Record<string, unknown>, extra: unknown): Record<string, unknown> {
  return { ...base, ...(extra as Record<string, unknown>) };
}

export async function run(
  item: StrictJsonObject,
  call: () => Promise<unknown>,
  check: (result: unknown) => void,
): Promise<void> {
  const expected = expectedError(item);
  if (expected !== null) {
    await expectFailure(expected, call, caseName(item));
    return;
  }
  check(await call());
}

function catalogRoute(request: SentRequest): string {
  const path = new URL(request.url).pathname;
  if (path === '/api/v1/endpoints/zdr') return 'zdr';
  if (path === '/api/v1/models') return 'list';
  return 'model';
}

function catalogFetch(item: StrictJsonObject): MockFetch {
  const responses = required(obj(member(item, 'responses')), 'responses');
  return mockFetch((request) => {
    const response = obj(member(responses, catalogRoute(request)));
    if (response === null) throw new Error(`unexpected catalog request to ${request.url}`);
    return fixtureResponse(response);
  });
}

function checkCatalogRequests(
  mock: MockFetch,
  item: StrictJsonObject,
  urls: Readonly<Record<string, string>>,
): void {
  const label = caseName(item);
  const responses = required(obj(member(item, 'responses')), 'responses');
  expect(mock.requests.map(catalogRoute).sort(), label).toEqual(
    [...responses.entries.keys()].sort(),
  );
  for (const request of mock.requests) {
    expect(request.method, label).toBe('GET');
    expect(request.url, label).toBe(urls[catalogRoute(request)]);
    expect(request.headers['Authorization'], label).toBeUndefined();
    expect(request.body, label).toBeUndefined();
    expect(request.url.includes(SYNTHETIC_KEY), label).toBe(false);
  }
}

function catalogInfo(
  expected: StrictJsonObject,
  provider: Provider = Provider.OPENROUTER,
): ModelInfo {
  const pricing = required(obj(member(expected, 'pricing')), 'pricing');
  const price = (field: string): string | null => str(member(pricing, field));
  const kinds = required(arr(member(expected, 'request_kinds')), 'request_kinds').map(
    (kind) => required(str(kind), 'kind') as RequestKind,
  );
  return {
    provider,
    model: required(str(member(expected, 'model')), 'model'),
    name: str(member(expected, 'name')),
    contextLength: int(member(expected, 'context_length')),
    pricing: {
      prompt: price('prompt'),
      completion: price('completion'),
      request: price('request'),
      inputCacheRead: price('input_cache_read'),
      inputCacheWrite: price('input_cache_write'),
    },
    requestKinds: new Set(kinds),
    structuredOutput: member(expected, 'structured_output') === true,
    zdrAvailable: member(expected, 'zdr_available') === true,
  };
}

export { catalogInfo };

export function expectedJob(expected: StrictJsonObject): BatchJob {
  const counts = obj(member(expected, 'counts'));
  return {
    provider: Provider.OPENROUTER,
    id: required(str(member(expected, 'id')), 'id'),
    status: required(str(member(expected, 'status')), 'status') as BatchJob['status'],
    model: str(member(expected, 'model')),
    counts:
      counts === null
        ? null
        : {
            total: int(member(counts, 'total')) ?? -1,
            completed: int(member(counts, 'completed')) ?? -1,
            failed: int(member(counts, 'failed')) ?? -1,
          },
    createdAt: int(member(expected, 'created_at')),
    expiresAt: int(member(expected, 'expires_at')),
    finalizedAt: int(member(expected, 'finalized_at')),
    usage: expectedUsage(member(expected, 'usage')),
  };
}

export function isUnrepresentableRequestOption(item: StrictJsonObject): boolean {
  const tokens = member(obj(member(item, 'options')), 'max_output_tokens');
  return (
    tokens !== undefined &&
    tokens !== null &&
    isStrictJsonNumber(tokens) &&
    !tokens.isInteger &&
    Number.isSafeInteger(tokens.value)
  );
}

async function completeWithBody(
  item: StrictJsonObject,
  body: StrictJsonObject,
  code: ErrorCode,
): Promise<void> {
  const client = envClient(respondWith(syntheticResponse(200, encodeJson(body))));
  await expectFailure(
    { code, statusCode: 200 },
    () => client.complete(ENV_SETTINGS, 'summary', SYNTHETIC_MESSAGES),
    caseName(item),
  );
}

function expectedCode(item: StrictJsonObject): ErrorCode {
  return required(str(member(item, 'error')), 'error') as ErrorCode;
}

export const openRouterDrivers: Readonly<Record<string, FixtureDriver>> = {
  key_checks: async (item) => {
    const mock = respondWith(fixtureResponse(item));
    const client = envClient(mock);
    await run(
      item,
      () => client.testConnection(ENV_SETTINGS),
      (result) => expect(result).toBeUndefined(),
    );
    const request = expectSingleRequest(mock, 'GET', `${API}/v1/key`, caseName(item));
    expect(request.body).toBeUndefined();
  },

  key_status_responses: async (item) => {
    const mock = respondWith(fixtureResponse(item));
    const client = envClient(mock);
    await run(
      item,
      () => client.keyStatus(ENV_SETTINGS),
      (status) => {
        const expected = required(obj(member(item, 'expected')), 'expected');
        expect(status, caseName(item)).toEqual({
          kind: 'key_limit',
          provider: Provider.OPENROUTER,
          limit: float(member(expected, 'limit')),
          remaining: float(member(expected, 'remaining')),
          limitReset: str(member(expected, 'limit_reset')),
          usage: float(member(expected, 'usage')),
          expiresAt: str(member(expected, 'expires_at')),
        });
      },
    );
    expectSingleRequest(mock, 'GET', `${API}/v1/key`, caseName(item));
  },

  model_info_responses: async (item) => {
    const args = obj(member(item, 'arguments'));
    const model = str(member(args, 'model')) ?? CATALOG_MODEL;
    const privacy = (str(member(args, 'privacy')) ?? 'standard') as Privacy;
    const task = new Task('catalog', { [Provider.OPENROUTER]: model }, privacy);
    const mock = catalogFetch(item);
    const client = new Client([task], {
      keyStore: new RecordingStore(null, true),
      environment: { [ENV_NAME]: SYNTHETIC_KEY },
      fetch: mock.fetch,
    });
    await run(
      item,
      () => client.modelInfo(Provider.OPENROUTER, 'catalog'),
      (info) => {
        const expected = required(obj(member(item, 'expected')), 'expected');
        const model = info as ModelInfo;
        expect({ ...model, requestKinds: new Set(model.requestKinds) }, caseName(item)).toEqual(
          catalogInfo(expected),
        );
      },
    );
    checkCatalogRequests(mock, item, {
      model: `${API}/v1/model/${model}`,
      zdr: `${API}/v1/endpoints/zdr`,
    });
  },

  model_list_responses: async (item) => {
    const args = required(obj(member(item, 'arguments')), 'arguments');
    const kind = required(str(member(args, 'kind')), 'kind') as RequestKind;
    const privacy = (str(member(args, 'privacy')) ?? 'standard') as ListModelsOptions['privacy'];
    const mock = catalogFetch(item);
    const client = new Client([], {
      keyStore: new RecordingStore(null, true),
      environment: { [ENV_NAME]: SYNTHETIC_KEY },
      fetch: mock.fetch,
    });
    await run(
      item,
      () => client.listModels(Provider.OPENROUTER, kind, { privacy }),
      (models) => {
        const expected = required(arr(member(item, 'expected')), 'expected').map((entry) =>
          catalogInfo(required(obj(entry), 'expected model')),
        );
        const actual = (models as readonly ModelInfo[]).map((model) => ({
          ...model,
          requestKinds: new Set(model.requestKinds),
        }));
        expect(actual, caseName(item)).toEqual(expected);
      },
    );
    checkCatalogRequests(mock, item, {
      list: `${API}/v1/models?output_modalities=${MODALITIES[kind] ?? ''}`,
      zdr: `${API}/v1/endpoints/zdr`,
    });
  },

  http_errors: async (item) => {
    const fallback = has(item, 'body') ? undefined : new TextEncoder().encode(SYNTHETIC_KEY);
    const client = envClient(respondWith(fixtureResponse(item, fallback)));
    await expectFailure(
      required(expectedError(item), 'error'),
      () => client.complete(ENV_SETTINGS, 'summary', SYNTHETIC_MESSAGES),
      caseName(item),
    );
  },

  embedded_errors: async (item) => {
    const details = required(member(item, 'details'), 'details');
    let body = chatBody();
    const choices = [...required(arr(member(body, 'choices')), 'choices')];
    const field = str(member(item, 'field'));
    if (field === 'top_level') {
      body = replacing(body, 'error', details);
    } else if (field === 'first_choice') {
      choices[0] = replacing(required(obj(choices[0]), 'choice'), 'error', details);
      body = replacing(body, 'choices', choices);
    } else {
      choices.push(jsonObject([['error', details]]));
      body = replacing(body, 'choices', choices);
    }
    await completeWithBody(item, body, expectedCode(item));
  },

  completion_choices: async (item) => {
    const body = jsonObject([
      ['model', SERVING_MODEL],
      ['choices', [required(member(item, 'choice'), 'choice')]],
    ]);
    await completeWithBody(item, body, expectedCode(item));
  },

  completion_responses: async (item) => {
    const client = envClient(respondWith(fixtureResponse(item)));
    await expectFailure(
      required(expectedError(item), 'error'),
      () => client.complete(ENV_SETTINGS, 'summary', SYNTHETIC_MESSAGES),
      caseName(item),
    );
  },

  request_options: async (item) => {
    const options = required(obj(member(item, 'options')), 'options');
    const mock = respondWith(syntheticResponse(200, encodeJson(chatBody())));
    const store = new RecordingStore(SYNTHETIC_KEY);
    const client = new Client(standardTasks(), {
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
      client.complete(APP_SETTINGS, 'summary', SYNTHETIC_MESSAGES, callOptions as never);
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
    const client = envClient(respondWith(syntheticResponse(200, encodeJson(body))));
    const completion = await client.complete(ENV_SETTINGS, 'summary', SYNTHETIC_MESSAGES);
    expect(completion, caseName(item)).toEqual({
      provider: Provider.OPENROUTER,
      model: SERVING_MODEL,
      text: 'Synthetic answer',
      parsed: null,
      usage: expectedUsage(member(item, 'expected')),
    });
  },

  decision_responses: async (item) => {
    const mock = respondWith(fixtureResponse(item));
    const client = envClient(mock);
    await run(
      item,
      () =>
        client.decide(ENV_SETTINGS, 'labels', {
          state: DECISION_STATE,
          questions: DECISION_QUESTIONS,
        }),
      (result) => {
        const decision = result as Awaited<ReturnType<Client['decide']>>;
        const answers = required(obj(member(item, 'answers')), 'answers');
        expect(decision.provider).toBe(Provider.OPENROUTER);
        expect(decision.model).toBe(str(member(member(item, 'body'), 'model')));
        expect([...decision.answers.keys()]).toEqual(Object.keys(DECISION_QUESTIONS));
        expect(Object.fromEntries(decision.answers), caseName(item)).toEqual(
          Object.fromEntries([...answers.entries].map(([key, value]) => [key, float(value)])),
        );
        expect(decision.usage, caseName(item)).toEqual(expectedUsage(member(item, 'usage')));
      },
    );
    const request = expectSingleRequest(mock, 'POST', `${API}/alpha/decisions`, caseName(item));
    expect(sentPayload(request)).toEqual({
      model: PINNED_MODEL,
      state: DECISION_STATE,
      questions: {
        'needs-review': { type: 'noul', instructions: DECISION_QUESTIONS['needs-review'] },
        seen: { type: 'noul', instructions: DECISION_QUESTIONS.seen },
      },
    });
  },

  choice_responses: async (item) => {
    const mock = respondWith(fixtureResponse(item));
    const client = envClient(mock);
    await run(
      item,
      () =>
        client.choose(ENV_SETTINGS, 'labels', {
          state: DECISION_STATE,
          instructions: CHOICE_INSTRUCTIONS,
          options: CHOICE_OPTIONS,
        }),
      (result) => {
        const choice = result as Awaited<ReturnType<Client['choose']>>;
        const expected = required(obj(member(item, 'expected')), 'expected');
        const probabilities = required(obj(member(expected, 'probabilities')), 'probabilities');
        expect(choice.provider).toBe(Provider.OPENROUTER);
        expect(choice.model).toBe(str(member(member(item, 'body'), 'model')));
        expect(choice.winner, caseName(item)).toBe(str(member(expected, 'winner')));
        expect([...choice.probabilities], caseName(item)).toEqual(
          Object.keys(CHOICE_OPTIONS).map((name) => [
            name,
            required(float(member(probabilities, name)), name),
          ]),
        );
        expect(choice.usage, caseName(item)).toEqual(expectedUsage(member(expected, 'usage')));
      },
    );
    const request = expectSingleRequest(mock, 'POST', `${API}/alpha/decisions`, caseName(item));
    const payload = sentPayload(request) as { questions: { choice: { criteria: object } } };
    expect(payload).toEqual({
      model: PINNED_MODEL,
      state: DECISION_STATE,
      questions: {
        choice: { type: 'choice', instructions: CHOICE_INSTRUCTIONS, criteria: CHOICE_OPTIONS },
      },
    });
    expect(Object.keys(payload.questions.choice.criteria)).toEqual(Object.keys(CHOICE_OPTIONS));
  },

  embedding_responses: async (item) => {
    const args = obj(member(item, 'arguments'));
    const dimensions = int(member(args, 'dimensions'));
    const inputType = str(member(args, 'input_type'));
    const mock = respondWith(fixtureResponse(item));
    const client = envClient(mock);
    await run(
      item,
      () => client.embed(ENV_SETTINGS, 'labels', EMBED_TEXTS, { dimensions, inputType }),
      (result) => {
        const expected = required(obj(member(item, 'expected')), 'expected');
        const vectors = required(arr(member(expected, 'vectors')), 'vectors').map((vector) =>
          required(arr(vector), 'vector').map((value) => required(float(value), 'element')),
        );
        expect(result, caseName(item)).toEqual({
          provider: Provider.OPENROUTER,
          model: str(member(member(item, 'body'), 'model')),
          vectors,
          dimensions: int(member(expected, 'dimensions')),
          usage: expectedUsage(member(expected, 'usage')),
        });
      },
    );
    const request = expectSingleRequest(mock, 'POST', `${API}/v1/embeddings`, caseName(item));
    const base = { model: PINNED_MODEL, input: EMBED_TEXTS, encoding_format: 'base64' };
    expect(sentPayload(request), caseName(item)).toEqual(merged(base, plain(args ?? undefined)));
  },

  rerank_responses: async (item) => {
    const topN = int(member(obj(member(item, 'arguments')), 'top_n'));
    const mock = respondWith(fixtureResponse(item));
    const client = envClient(mock);
    await run(
      item,
      () =>
        client.rerank(ENV_SETTINGS, 'labels', {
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
          provider: Provider.OPENROUTER,
          model: str(member(member(item, 'body'), 'model')),
          results,
          usage: expectedUsage(member(expected, 'usage')),
        });
      },
    );
    const request = expectSingleRequest(mock, 'POST', `${API}/v1/rerank`, caseName(item));
    const sent: Record<string, unknown> = {
      model: PINNED_MODEL,
      query: RERANK_QUERY,
      documents: RERANK_DOCUMENTS,
    };
    if (topN !== null) sent['top_n'] = Math.min(topN, RERANK_DOCUMENTS.length);
    expect(sentPayload(request), caseName(item)).toEqual(sent);
  },

  structured: async (structured) => {
    const schema = plain(member(structured, 'schema')) as JSONObject;
    const validText = required(str(member(structured, 'valid_text')), 'valid_text');
    const mock = respondWith(syntheticResponse(200, encodeJson(chatBody(validText))));
    const original = structuredClone(schema);
    const completion = await envClient(mock).complete(ENV_SETTINGS, 'labels', SYNTHETIC_MESSAGES, {
      schema,
    });
    expect(completion).toEqual({
      provider: Provider.OPENROUTER,
      model: SERVING_MODEL,
      text: validText,
      parsed: plain(member(structured, 'expected')),
      usage: null,
    });
    expect(schema).toEqual(original);
    const payload = sentPayload(mock.requests[0]) as Record<string, unknown>;
    expect(payload['model']).toBe(PINNED_MODEL);
    expect(payload['provider']).toEqual({ require_parameters: true });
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
        envClient(mock).complete(ENV_SETTINGS, 'labels', SYNTHETIC_MESSAGES, {
          schema: structuredSchema(),
        }),
      caseName(item),
    );
    expect(mock.requests.length).toBe(1);
  },

  batch_submit_responses: async (item) => {
    const mock = respondWith(fixtureResponse(item));
    const client = envClient(mock);
    await run(
      item,
      () => client.submitBatch(ENV_SETTINGS, 'labels', BATCH_ITEMS),
      (job) => {
        const expected = required(obj(member(item, 'expected')), 'expected');
        expect(job, caseName(item)).toEqual(expectedJob(expected));
      },
    );
    expectSingleRequest(mock, 'POST', BATCHES_URL, caseName(item));
  },

  batch_status_responses: async (item) => {
    const mock = respondWith(fixtureResponse(item));
    const client = envClient(mock);
    await run(
      item,
      () => client.batchStatus(ENV_SETTINGS, BATCH_ID),
      (job) => {
        const expected = required(obj(member(item, 'expected')), 'expected');
        expect(job, caseName(item)).toEqual(expectedJob(expected));
        expectRedacted(job, caseName(item));
      },
    );
    const request = expectSingleRequest(mock, 'GET', BATCH_URL, caseName(item));
    expect(request.body).toBeUndefined();
  },

  batch_results_responses: async (item) => {
    const label = caseName(item);
    const mock = respondWith(fixtureResponse(item));
    const client = envClient(mock);
    const expectedFailure = expectedError(item);
    if (expectedFailure !== null) {
      await expectFailure(
        expectedFailure,
        () => client.batchResults(ENV_SETTINGS, BATCH_ID),
        label,
      );
      expectSingleRequest(mock, 'GET', `${BATCH_URL}/results`, label);
      return;
    }
    const page = await client.batchResults(ENV_SETTINGS, BATCH_ID, {
      schema: structuredSchema(),
      cursor: 'cursor-synthetic-1',
      limit: 500,
      timeout: 3.5,
    });
    expectSingleRequest(
      mock,
      'GET',
      `${BATCH_URL}/results?cursor=cursor-synthetic-1&limit=500`,
      label,
    );
    const expected = required(obj(member(item, 'expected')), 'expected');
    const structured = obj(member(loadFixture('openrouter'), 'structured'));
    expect(page.provider, label).toBe(Provider.OPENROUTER);
    expect(page.batchId, label).toBe(BATCH_ID);
    expect(page.hasMore, label).toBe(member(expected, 'has_more') === true);
    expect(page.nextCursor, label).toBe(str(member(expected, 'next_cursor')));
    const outcomes = required(obj(member(expected, 'results')), 'results');
    expect(
      page.results.map((result) => result.id),
      label,
    ).toEqual([...outcomes.entries.keys()]);
    for (const result of page.results) {
      const outcome = required(obj(outcomes.entries.get(result.id)), result.id);
      const code = str(member(outcome, 'error'));
      expect(result.error, `${label} ${result.id}`).toBe(code);
      expect(result.statusCode, `${label} ${result.id}`).toBe(int(member(outcome, 'status_code')));
      if (code === null) {
        const completion = required(result.completion, `${label} ${result.id} completion`);
        expect(completion.text).toBe(VALID_STRUCTURED_TEXT);
        expect(completion.model).toBe(SERVING_MODEL);
        expect(completion.parsed).toEqual(plain(member(structured, 'expected')));
        if (result.id === 'ok-1') {
          expect(completion.usage).toEqual({
            promptTokens: 10,
            completionTokens: 5,
            reasoningTokens: null,
            cost: 0.0001,
          });
        }
      } else {
        expect(result.completion, `${label} ${result.id}`).toBeNull();
      }
    }
    expectRedacted(page, label);
  },

  batch_cancel_responses: async (item) => {
    const mock = respondWith(fixtureResponse(item));
    const client = envClient(mock);
    await run(
      item,
      () => client.cancelBatch(ENV_SETTINGS, BATCH_ID),
      (job) => {
        const expected = required(obj(member(item, 'expected')), 'expected');
        expect(job, caseName(item)).toEqual(expectedJob(expected));
      },
    );
    const request = expectSingleRequest(mock, 'POST', `${BATCH_URL}/cancel`, caseName(item));
    expect(request.body).toBeUndefined();
  },

  batch_delete_responses: async (item) => {
    const mock = respondWith(fixtureResponse(item));
    const client = envClient(mock);
    await run(
      item,
      () => client.deleteBatch(ENV_SETTINGS, BATCH_ID),
      (result) => expect(result).toBeUndefined(),
    );
    const request = expectSingleRequest(mock, 'DELETE', BATCH_URL, caseName(item));
    expect(request.body).toBeUndefined();
  },
};
