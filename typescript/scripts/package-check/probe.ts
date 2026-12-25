import {
  Client,
  CamlockError,
  CredentialSource,
  ErrorCode,
  Privacy,
  Provider,
  RequestKind,
  Settings,
  Task,
  providers,
  type FetchLike,
  type JSONObject,
  type KeyStore,
  type ResponseLike,
} from 'camlock';
import { CamlockError as SubpathError } from 'camlock/errors';

const KEY = 'synthetic-key';
const VERCEL_KEY = 'synthetic-vercel-key';
const REQUESTY_KEY = 'synthetic-requesty-key';
const ENTRY = {
  id: 'example/embedding-model',
  name: 'Example: Embedding Model',
  context_length: 8192,
  pricing: { prompt: '0.00000002', completion: '0' },
  supported_parameters: [],
  endpoints: ['/api/v1/embeddings'],
};
const VERCEL_ENTRY = {
  id: 'example/vercel-embed-model',
  name: 'Example: Vercel Embed Model',
  type: 'embedding',
  context_window: 8192,
  pricing: { input: '0.00000002', output: '0' },
};
const REQUESTY_ENTRY = {
  id: 'example/requesty-embed-model',
  name: 'Example: Requesty Embed Model',
  api: 'embedding',
  context_window: 8192,
  pricing: [{ prompt_tokens_threshold: 0, input_price: 0.00000002, output_price: 0 }],
};
const LABEL = '{"label":{"category":"billing","reason":"Duplicate"}}';

const LABEL_SCHEMA: JSONObject = {
  type: 'object',
  properties: {
    label: {
      type: 'object',
      properties: { category: { type: 'string' }, reason: { type: 'string' } },
      required: ['category', 'reason'],
      additionalProperties: false,
    },
  },
  required: ['label'],
  additionalProperties: false,
};

function expect(condition: boolean, message: string): void {
  if (!condition) throw new Error(`probe failed: ${message}`);
}

function reply(body: unknown, status = 200): ResponseLike {
  const text = JSON.stringify(body);
  const bytes = Uint8Array.from(text, (character) => character.charCodeAt(0));
  return {
    status,
    headers: { get: (name) => (name.toLowerCase() === 'content-type' ? 'application/json' : null) },
    body: null,
    arrayBuffer: () => Promise.resolve(bytes.buffer),
  };
}

function record(value: unknown): Record<string, unknown> {
  return typeof value === 'object' && value !== null ? (value as Record<string, unknown>) : {};
}

function syntheticFetch(steps: string[]): FetchLike {
  return (url, init) => {
    const method = init?.method ?? 'GET';
    const isVercel = url.startsWith('https://ai-gateway.vercel.sh');
    const isRequesty = url.startsWith('https://router.requesty.ai');
    const origin = isVercel
      ? 'https://ai-gateway.vercel.sh'
      : isRequesty
        ? 'https://router.requesty.ai'
        : 'https://openrouter.ai';
    const [path = '', search] = url.replace(origin, '').split('?');
    const query = search === undefined ? '' : `?${search}`;
    const prefix = isVercel ? 'vercel:' : isRequesty ? 'requesty:' : '';
    const auth = init?.headers['Authorization'];
    steps.push(
      isRequesty && method === 'GET' && path === '/v1/models'
        ? `${prefix}${method} ${path}${auth === undefined ? ' (public)' : ' (auth)'}`
        : `${prefix}${method} ${path}${query}`,
    );
    const catalog = isVercel
      ? path === '/v1/models'
      : isRequesty
        ? path === '/v1/models' && auth === undefined
        : /^\/api\/v1\/(?:models|model\/|endpoints\/zdr)/.test(path);
    const expectedKey = isVercel ? VERCEL_KEY : isRequesty ? REQUESTY_KEY : KEY;
    expect(catalog || auth === `Bearer ${expectedKey}`, `authorization for ${path}`);
    const body = record(init?.body === undefined ? undefined : JSON.parse(init.body));
    const route = `${method} ${path}`;
    if (isRequesty) {
      switch (route) {
        case 'GET /v1/models':
          return Promise.resolve(reply({ data: [REQUESTY_ENTRY] }));
        case 'POST /v1/chat/completions': {
          expect(body['provider'] === undefined, 'requesty omits OpenRouter provider routing');
          expect(body['providerOptions'] === undefined, 'requesty omits Vercel providerOptions');
          const structured = record(body['response_format'])['json_schema'] !== undefined;
          return Promise.resolve(
            reply({
              model: body['model'],
              choices: [
                { finish_reason: 'stop', message: { content: structured ? LABEL : 'Synthetic.' } },
              ],
              usage: { prompt_tokens: 3, completion_tokens: 2, cost: 0.0001 },
            }),
          );
        }
        case 'POST /v1/embeddings':
          return Promise.resolve(
            reply({
              model: 'example/serving-requesty-embed',
              data: [
                { index: 0, embedding: 'AACAPgAAAD8=' },
                { index: 1, embedding: 'AACAPwAAAEA=' },
              ],
              usage: { prompt_tokens: 6, total_tokens: 6 },
            }),
          );
        default:
          throw new Error(`unexpected requesty request ${route}`);
      }
    }
    if (isVercel) {
      switch (route) {
        case 'GET /v1/credits':
          return Promise.resolve(reply({ balance: '12.50', total_used: '3.25' }));
        case 'GET /v1/models':
          return Promise.resolve(reply({ data: [VERCEL_ENTRY] }));
        case 'POST /v1/chat/completions': {
          expect(body['provider'] === undefined, 'vercel omits OpenRouter provider routing');
          const structured = record(body['response_format'])['json_schema'] !== undefined;
          return Promise.resolve(
            reply({
              model: body['model'],
              choices: [
                { finish_reason: 'stop', message: { content: structured ? LABEL : 'Synthetic.' } },
              ],
              usage: { prompt_tokens: 3, completion_tokens: 2, cost: 0.0001 },
            }),
          );
        }
        case 'POST /v1/embeddings':
          return Promise.resolve(
            reply({
              model: 'example/serving-vercel-embed',
              data: [
                { index: 0, embedding: 'AACAPgAAAD8=' },
                { index: 1, embedding: 'AACAPwAAAEA=' },
              ],
              usage: { prompt_tokens: 6, total_tokens: 6 },
            }),
          );
        case 'POST /v1/rerank':
          expect(body['return_documents'] === false, 'vercel rerank return_documents');
          return Promise.resolve(
            reply({
              results: [
                { index: 0, relevance_score: 0.25 },
                { index: 1, relevance_score: 0.75 },
              ],
            }),
          );
        default:
          throw new Error(`unexpected vercel request ${route}`);
      }
    }
    switch (route) {
      case 'GET /api/v1/key':
        return Promise.resolve(
          reply({ data: { is_management_key: false, limit: 10, usage: 1, limit_remaining: 9 } }),
        );
      case 'POST /api/v1/chat/completions': {
        const structured = record(body['response_format'])['json_schema'] !== undefined;
        return Promise.resolve(
          reply({
            model: body['model'],
            choices: [
              { finish_reason: 'stop', message: { content: structured ? LABEL : 'Synthetic.' } },
            ],
            usage: { prompt_tokens: 3, completion_tokens: 2, cost: 0.0001 },
          }),
        );
      }
      case 'POST /api/alpha/decisions': {
        const answers =
          record(body['questions'])['choice'] === undefined
            ? { overdue: { type: 'noul', noul: 0.93 } }
            : {
                choice: {
                  type: 'choice',
                  choice: 'billing',
                  probabilities: { support: 0.25, billing: 0.75 },
                },
              };
        return Promise.resolve(
          reply({
            model: 'example/serving-decision-model',
            answers,
            usage: { input_tokens: 10, output_tokens: 0, cost: 0.0001 },
          }),
        );
      }
      case 'POST /api/v1/embeddings':
        return Promise.resolve(
          reply({
            model: 'example/serving-embedding-model',
            data: [
              { index: 0, embedding: 'AACAPgAAAD8=' },
              { index: 1, embedding: 'AACAPwAAAEA=' },
            ],
            usage: { prompt_tokens: 6, total_tokens: 6 },
          }),
        );
      case 'POST /api/v1/rerank':
        return Promise.resolve(
          reply({
            model: 'example/serving-rerank-model',
            results: [
              { index: 0, relevance_score: 0.25 },
              { index: 2, relevance_score: 0.75 },
            ],
          }),
        );
      case 'GET /api/v1/model/example/embedding-model':
        return Promise.resolve(reply({ data: ENTRY }));
      case 'GET /api/v1/models':
        expect(query === '?output_modalities=embeddings', 'models query');
        return Promise.resolve(reply({ data: [ENTRY] }));
      case 'GET /api/v1/endpoints/zdr':
        return Promise.resolve(
          reply({ data: [{ model_id: 'example/embedding-model', safety_retention: false }] }),
        );
      case 'POST /api/v1/batches':
        return Promise.resolve(reply({ id: 'batch_probe', status: 'validating' }, 202));
      case 'GET /api/v1/batches/batch_probe':
        return Promise.resolve(
          reply({
            id: 'batch_probe',
            status: 'completed',
            model: 'example/batch-model',
            request_counts: { total: 2, completed: 1, failed: 1 },
          }),
        );
      case 'GET /api/v1/batches/batch_probe/results':
        expect(query.includes('cursor=cursor-1') && query.includes('limit=100'), 'results query');
        return Promise.resolve(
          reply({
            data: [
              {
                custom_id: 'invoice-1',
                error: null,
                response: {
                  status_code: 200,
                  body: {
                    model: 'example/serving-batch-model',
                    choices: [
                      { finish_reason: 'stop', message: { role: 'assistant', content: LABEL } },
                    ],
                  },
                },
              },
              {
                custom_id: 'invoice-2',
                response: null,
                error: { code: 500, message: 'synthetic' },
              },
            ],
            has_more: false,
            next_cursor: null,
          }),
        );
      case 'POST /api/v1/batches/batch_probe/cancel':
        return Promise.resolve(reply({ id: 'batch_probe', status: 'cancelling' }));
      case 'DELETE /api/v1/batches/batch_probe':
        return Promise.resolve(reply({ id: 'batch_probe', object: 'batch' }));
      default:
        throw new Error(`unexpected request ${route}`);
    }
  };
}

async function expectCode(call: () => Promise<unknown>, code: ErrorCode): Promise<void> {
  try {
    await call();
  } catch (error) {
    expect(error instanceof CamlockError && error.code === code, `expected ${code}`);
    return;
  }
  throw new Error(`probe failed: ${code} not thrown`);
}

export async function runProcesslessProbe(): Promise<void> {
  const settings = new Settings(Provider.OPENROUTER, CredentialSource.ENVIRONMENT);
  const client = new Client([new Task('summary', 'small')], {
    fetch: () => Promise.reject(new Error('probe failed: unexpected request')),
  });
  await expectCode(
    () => client.complete(settings, 'summary', [{ role: 'user', content: 'Synthetic prompt' }]),
    ErrorCode.MISSING_KEY,
  );
}

export async function runProbe(): Promise<number> {
  expect(CamlockError === SubpathError, 'camlock and camlock/errors share CamlockError');
  expect(
    providers()
      .map((info) => info.provider)
      .join(',') === `${Provider.OPENROUTER},${Provider.VERCEL},${Provider.REQUESTY}`,
    'providers',
  );

  const settings = new Settings(Provider.OPENROUTER, CredentialSource.ENVIRONMENT);
  const vercelSettings = new Settings(Provider.VERCEL, CredentialSource.ENVIRONMENT);
  const requestySettings = new Settings(Provider.REQUESTY, CredentialSource.ENVIRONMENT);
  const round = Settings.fromMapping(settings.toMapping());
  expect(round.credentialSource === 'environment', 'settings mapping');
  await expectCode(
    () => Promise.resolve(Settings.fromMapping({ provider: 'openrouter' })),
    ErrorCode.INVALID_SETTINGS,
  );

  const stored = new Map<Provider, string>();
  const keyStore: KeyStore = {
    getKey: (provider) => stored.get(provider) ?? null,
    setKey: (provider, key) => {
      stored.set(provider, key);
    },
  };
  const tasks = [
    new Task('summary', 'small'),
    new Task('labels', 'standard'),
    new Task('review', { openrouter: 'example/decision-model' }),
    new Task(
      'embed',
      {
        openrouter: 'example/embedding-model',
        vercel: 'example/vercel-embed-model',
        requesty: 'example/requesty-embed-model',
      },
      Privacy.STANDARD,
    ),
    new Task('rank', {
      openrouter: 'example/rerank-model',
      vercel: 'example/vercel-rerank-model',
    }),
    new Task('batch', { openrouter: 'example/batch-model' }),
  ];
  const steps: string[] = [];
  const client = new Client(tasks, {
    keyStore,
    environment: {
      OPENROUTER_API_KEY: KEY,
      AI_GATEWAY_API_KEY: VERCEL_KEY,
      REQUESTY_API_KEY: REQUESTY_KEY,
    },
    fetch: syntheticFetch(steps),
  });
  expect(client.canSaveKeys, 'canSaveKeys');
  expect((await client.status(settings)).keyAvailable, 'status');
  expect((await client.status(null)).settings === null, 'status without settings');
  const noSettings = await client.status(undefined);
  expect(
    noSettings.settings === null && !noSettings.keyAvailable,
    'status with undefined settings',
  );

  await client.testConnection(settings);
  const keyStatus = await client.keyStatus(settings);
  expect(keyStatus.kind === 'key_limit' && keyStatus.remaining === 9, 'keyStatus');
  const appSettings = new Settings(Provider.OPENROUTER, CredentialSource.APP_KEY);
  await client.configure(appSettings, { apiKey: KEY });
  expect(stored.get(Provider.OPENROUTER) === KEY, 'configure stores the key');
  expect((await client.status(appSettings)).keyAvailable, 'app key status');

  const messages = [{ role: 'user', content: 'Synthetic prompt' }] as const;
  const summary = await client.complete(settings, 'summary', messages);
  expect(summary.text === 'Synthetic.' && summary.parsed === null, 'plain completion');
  const structured = await client.complete(settings, 'labels', messages, {
    schema: LABEL_SCHEMA,
  });
  expect(record(record(structured.parsed)['label'])['category'] === 'billing', 'structured');

  const decision = await client.decide(settings, 'review', {
    state: 's',
    questions: { overdue: 'Is it?' },
  });
  expect(decision.answers.get('overdue') === 0.93, 'decide');
  const choice = await client.choose(settings, 'review', {
    state: 's',
    instructions: 'Pick',
    options: { support: 'Support', billing: 'Billing' },
  });
  expect(choice.winner === 'billing' && choice.probabilities.get('support') === 0.25, 'choose');
  const embeddings = await client.embed(settings, 'embed', ['a', 'b'], { dimensions: 2 });
  expect(embeddings.dimensions === 2 && embeddings.vectors[1]?.[1] === 2, 'embed');
  const ranking = await client.rerank(settings, 'rank', {
    query: 'q',
    documents: ['a', 'b', 'c'],
    topN: 2,
  });
  expect(
    ranking.results.some((item) => item.index === 2),
    'rerank',
  );

  const info = await client.modelInfo(Provider.OPENROUTER, 'embed');
  expect(info.requestKinds.has(RequestKind.EMBEDDING), 'modelInfo kinds');
  expect(info.pricing.prompt === '0.00000002', 'modelInfo exact decimal price');
  const models = await client.listModels(Provider.OPENROUTER, RequestKind.EMBEDDING, {
    privacy: Privacy.ZDR,
  });
  expect(models.length === 1 && models[0]?.zdrAvailable === true, 'listModels');

  const job = await client.submitBatch(
    settings,
    'batch',
    [
      { id: 'invoice-1', messages },
      { id: 'invoice-2', messages },
    ],
    { schema: LABEL_SCHEMA },
  );
  expect(job.id === 'batch_probe', 'submitBatch');
  const status = await client.batchStatus(settings, job.id);
  expect(status.status === 'completed' && status.counts?.failed === 1, 'batchStatus');
  const page = await client.batchResults(settings, job.id, {
    schema: LABEL_SCHEMA,
    cursor: 'cursor-1',
    limit: 100,
  });
  expect(page.results.length === 2 && !page.hasMore, 'batchResults');
  const batchLabel = record(record(page.results[0]?.completion?.parsed)['label']);
  expect(
    batchLabel['category'] === 'billing' && batchLabel['reason'] === 'Duplicate',
    'batch structured result',
  );
  expect(page.results[1]?.completion === null && page.results[1].error !== null, 'batch error');
  expect((await client.cancelBatch(settings, job.id)).status === 'cancelling', 'cancelBatch');
  await client.deleteBatch(settings, job.id);

  expect((await client.status(vercelSettings)).keyAvailable, 'vercel status');
  await client.testConnection(vercelSettings);
  const vercelStatus = await client.keyStatus(vercelSettings);
  expect(
    vercelStatus.kind === 'account_credits' &&
      vercelStatus.balance === 12.5 &&
      vercelStatus.totalUsed === 3.25,
    'vercel keyStatus',
  );
  const vercelApp = new Settings(Provider.VERCEL, CredentialSource.APP_KEY);
  await client.configure(vercelApp, { apiKey: VERCEL_KEY });
  expect(stored.get(Provider.VERCEL) === VERCEL_KEY, 'configure stores vercel key');
  const vercelSummary = await client.complete(vercelSettings, 'summary', messages);
  expect(
    vercelSummary.provider === Provider.VERCEL && vercelSummary.text === 'Synthetic.',
    'vercel complete',
  );
  const vercelStructured = await client.complete(vercelSettings, 'labels', messages, {
    schema: LABEL_SCHEMA,
  });
  expect(
    record(record(vercelStructured.parsed)['label'])['category'] === 'billing',
    'vercel structured',
  );
  const vercelEmbeddings = await client.embed(vercelSettings, 'embed', ['a', 'b'], {
    dimensions: 2,
  });
  expect(
    vercelEmbeddings.provider === Provider.VERCEL && vercelEmbeddings.dimensions === 2,
    'vercel embed',
  );
  const vercelRanking = await client.rerank(vercelSettings, 'rank', {
    query: 'q',
    documents: ['a', 'b'],
  });
  expect(
    vercelRanking.provider === Provider.VERCEL &&
      vercelRanking.model === 'example/vercel-rerank-model',
    'vercel rerank model fallback',
  );
  const vercelInfo = await client.modelInfo(Provider.VERCEL, 'embed');
  expect(
    vercelInfo.provider === Provider.VERCEL &&
      vercelInfo.requestKinds.has(RequestKind.EMBEDDING) &&
      !vercelInfo.zdrAvailable,
    'vercel modelInfo',
  );
  const vercelModels = await client.listModels(Provider.VERCEL, RequestKind.EMBEDDING);
  expect(
    vercelModels.length === 1 && vercelModels[0]?.provider === Provider.VERCEL,
    'vercel listModels',
  );
  const vercelZdr = await client.listModels(Provider.VERCEL, RequestKind.EMBEDDING, {
    privacy: Privacy.ZDR,
  });
  expect(vercelZdr.length === 0, 'vercel listModels zdr empty');
  await expectCode(
    () => client.decide(vercelSettings, 'review', { state: 's', questions: { q: 'Is it?' } }),
    ErrorCode.INVALID_REQUEST,
  );

  expect((await client.status(requestySettings)).keyAvailable, 'requesty status');
  await client.testConnection(requestySettings);
  const requestyApp = new Settings(Provider.REQUESTY, CredentialSource.APP_KEY);
  await client.configure(requestyApp, { apiKey: REQUESTY_KEY });
  expect(stored.get(Provider.REQUESTY) === REQUESTY_KEY, 'configure stores requesty key');
  const requestySummary = await client.complete(requestySettings, 'summary', messages);
  expect(
    requestySummary.provider === Provider.REQUESTY && requestySummary.text === 'Synthetic.',
    'requesty complete',
  );
  const requestyStructured = await client.complete(requestySettings, 'labels', messages, {
    schema: LABEL_SCHEMA,
  });
  expect(
    record(record(requestyStructured.parsed)['label'])['category'] === 'billing',
    'requesty structured',
  );
  const requestyEmbeddings = await client.embed(requestySettings, 'embed', ['a', 'b'], {
    dimensions: 2,
  });
  expect(
    requestyEmbeddings.provider === Provider.REQUESTY && requestyEmbeddings.dimensions === 2,
    'requesty embed',
  );
  const requestyInfo = await client.modelInfo(Provider.REQUESTY, 'embed');
  expect(
    requestyInfo.provider === Provider.REQUESTY &&
      requestyInfo.requestKinds.has(RequestKind.EMBEDDING) &&
      requestyInfo.pricing.prompt === '2e-8' &&
      !requestyInfo.zdrAvailable,
    'requesty modelInfo',
  );
  const requestyModels = await client.listModels(Provider.REQUESTY, RequestKind.EMBEDDING);
  expect(
    requestyModels.length === 1 && requestyModels[0]?.provider === Provider.REQUESTY,
    'requesty listModels',
  );
  const requestyZdr = await client.listModels(Provider.REQUESTY, RequestKind.EMBEDDING, {
    privacy: Privacy.ZDR,
  });
  expect(requestyZdr.length === 0, 'requesty listModels zdr empty');
  await expectCode(() => client.keyStatus(requestySettings), ErrorCode.INVALID_REQUEST);
  await expectCode(
    () => client.rerank(requestySettings, 'rank', { query: 'q', documents: ['a'] }),
    ErrorCode.INVALID_REQUEST,
  );
  expect(
    steps.filter((step) => step === 'requesty:GET /v1/models (auth)').length === 2,
    'requesty auth models count',
  );
  expect(
    steps.filter((step) => step === 'requesty:GET /v1/models (public)').length === 2,
    'requesty public models count',
  );

  expect(steps.length === 34, `request count ${String(steps.length)}`);
  return steps.length;
}
