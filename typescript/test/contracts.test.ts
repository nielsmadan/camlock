import { afterEach, describe, expect, it, vi } from 'vitest';
import {
  CamlockError,
  Client,
  ErrorCode,
  ModelLevel,
  Privacy,
  Provider,
  providers,
  Settings,
  Task,
} from '../src/index.js';
import { freezeMap } from '../src/internal/readonly-map.js';
import { readProcessEnv } from '../src/internal/env.js';
import {
  hasLoneSurrogate,
  isAsciiPrintableNoSpace,
  isBlank,
  stripUnicodeWhitespace,
} from '../src/internal/text.js';
import { CamlockError as ErrorsEntryError } from '../src/errors.js';
import { contractDrivers } from './helpers/contract-drivers.js';
import { groupCases } from './helpers/fixtures.js';

function codeOf(fn: () => unknown): string {
  try {
    fn();
  } catch (error) {
    expect(error).toBeInstanceOf(CamlockError);
    return (error as CamlockError).code;
  }
  return 'no error';
}

describe('fixtures', () => {
  for (const group of Object.keys(contractDrivers)) {
    const driver = contractDrivers[group];
    it.each(groupCases('contracts', group))(`${group}: $id`, async ({ item }) => {
      await driver?.(item);
    });
  }
});

const EXPECTED_MESSAGES: readonly (readonly [string, string])[] = [
  ['invalid_settings', 'Use a supported provider and credential_source in settings.'],
  [
    'invalid_task',
    'Use a registered task with a unique nonblank name and a model policy this request supports.',
  ],
  ['unknown_task', 'Choose a task registered with this Camlock client.'],
  ['invalid_request', 'Camlock received an invalid request.'],
  ['invalid_schema', 'Supply a valid object JSON Schema.'],
  ['validation_unavailable', 'Camlock could not run structured output validation.'],
  ['missing_key', "Set the selected provider's API key variable or configure a dedicated app key."],
  ['malformed_key', 'Replace the selected key with a regular provider API key without whitespace.'],
  ['key_rejected', 'The provider rejected the selected API key.'],
  ['management_key', 'Use a regular OpenRouter API key for this operation.'],
  ['store_unavailable', 'Camlock could not access the app credential store.'],
  ['credits_required', 'The provider requires available credits for this request.'],
  ['rate_limited', 'The provider rate limited the request.'],
  ['forbidden', 'The provider denied permission for this request.'],
  ['network_error', 'Camlock could not reach the provider.'],
  ['timeout', 'The provider request or structured output validation timed out.'],
  ['provider_error', 'The provider could not complete the request.'],
  [
    'privacy_unavailable',
    'No provider endpoint for this model meets the required privacy settings.',
  ],
  ['invalid_response', 'The provider returned an invalid response.'],
  ['incomplete_response', 'The provider returned an incomplete completion.'],
  ['content_filtered', 'The provider filtered the response.'],
  ['invalid_structured_output', 'The completion did not match the JSON Schema.'],
  ['batch_not_found', 'The batch job was not found.'],
  ['batch_not_ready', 'The batch job has not finished yet.'],
  ['batch_expired', 'The batch results are no longer available.'],
];

describe('errors', () => {
  it.each(Object.values(ErrorCode))('%s', (code) => {
    const error = new CamlockError(code);
    expect(error).toBeInstanceOf(Error);
    expect(error).toBeInstanceOf(CamlockError);
    expect(error).toBeInstanceOf(ErrorsEntryError);
    expect(error.name).toBe('CamlockError');
    expect(error.message.length).toBeGreaterThan(0);
    expect(error.statusCode).toBeNull();
    expect(error.retryAfter).toBeNull();
    expect(error.cause).toBeUndefined();
  });

  it('has 25 codes and exact messages', () => {
    expect(Object.values(ErrorCode)).toHaveLength(25);
    expect(EXPECTED_MESSAGES.map(([code]) => code).sort()).toEqual(Object.values(ErrorCode).sort());
    for (const [code, message] of EXPECTED_MESSAGES) {
      expect(new CamlockError(code as ErrorCode).message).toBe(message);
    }
  });

  it('carries status and retry options', () => {
    const error = new CamlockError(ErrorCode.RATE_LIMITED, { statusCode: 429, retryAfter: 1.5 });
    expect(error.statusCode).toBe(429);
    expect(error.retryAfter).toBe(1.5);
  });
});

describe('text', () => {
  it('treats Python whitespace as blank', () => {
    const spaces = [0x09, 0x0a, 0x0b, 0x0c, 0x0d, 0x1c, 0x1d, 0x1e, 0x1f, 0x20, 0x85, 0xa0];
    for (const cp of [...spaces, 0x1680, 0x2000, 0x200a, 0x2028, 0x2029, 0x202f, 0x205f, 0x3000]) {
      expect(isBlank(String.fromCodePoint(cp))).toBe(true);
    }
    expect(isBlank('')).toBe(true);
  });

  it('does not treat U+FEFF, U+200B or U+180E as blank', () => {
    for (const cp of [0xfeff, 0x200b, 0x180e, 0x0e, 0x21]) {
      expect(isBlank(String.fromCodePoint(cp))).toBe(false);
    }
  });

  it('detects lone surrogates and printable ASCII', () => {
    expect(hasLoneSurrogate('\ud800')).toBe(true);
    expect(hasLoneSurrogate('a\udc00')).toBe(true);
    expect(hasLoneSurrogate('\u{1f600}')).toBe(false);
    expect(isAsciiPrintableNoSpace('sk-or-abc')).toBe(true);
    expect(isAsciiPrintableNoSpace('a b')).toBe(false);
    expect(isAsciiPrintableNoSpace('é')).toBe(false);
  });
});

describe('stripUnicodeWhitespace', () => {
  it('trims edges only and preserves non-space code points', () => {
    expect(stripUnicodeWhitespace('\u3000 a b\u2003')).toBe('a b');
    expect(stripUnicodeWhitespace('\ufeffa\ufeff')).toBe('\ufeffa\ufeff');
    expect(stripUnicodeWhitespace(' a \ud800 ')).toBe('a \ud800');
    expect(stripUnicodeWhitespace(' \u{1f600} ')).toBe('\u{1f600}');
    expect(stripUnicodeWhitespace('  ')).toBe('');
  });
});

describe('readProcessEnv', () => {
  afterEach(() => {
    vi.unstubAllGlobals();
  });

  it('reads a string value and ignores missing ones', () => {
    vi.stubGlobal('process', { env: { CAMLOCK_X: 'v' } });
    expect(readProcessEnv('CAMLOCK_X')).toBe('v');
    expect(readProcessEnv('CAMLOCK_MISSING')).toBeUndefined();
  });

  it('returns undefined without process or env', () => {
    vi.stubGlobal('process', undefined);
    expect(readProcessEnv('CAMLOCK_X')).toBeUndefined();
    vi.stubGlobal('process', {});
    expect(readProcessEnv('CAMLOCK_X')).toBeUndefined();
  });

  it('returns undefined when access throws', () => {
    vi.stubGlobal('process', {
      get env(): never {
        throw new Error('denied');
      },
    });
    expect(readProcessEnv('CAMLOCK_X')).toBeUndefined();
  });
});

describe('freezeMap', () => {
  it('preserves insertion order and has no mutators', () => {
    const map = freezeMap<string, number>([
      ['b', 1],
      ['10', 2],
      ['2', 3],
      ['__proto__', 4],
    ]);
    expect([...map.keys()]).toEqual(['b', '10', '2', '__proto__']);
    expect(map.get('__proto__')).toBe(4);
    expect(map.size).toBe(4);
    const loose = map as unknown as Record<string, unknown>;
    expect(loose['set']).toBeUndefined();
    expect(loose['delete']).toBeUndefined();
    expect(loose['clear']).toBeUndefined();
    expect(Object.isFrozen(map)).toBe(true);
  });

  it('forEach, entries and iterator follow insertion order', () => {
    const map = freezeMap<string, number>([
      ['b', 1],
      ['a', 2],
    ]);
    const thisArg = {};
    const calls: unknown[][] = [];
    map.forEach(function (this: unknown, value, key, m) {
      calls.push([this, value, key, m]);
    }, thisArg);
    expect(calls).toEqual([
      [thisArg, 1, 'b', map],
      [thisArg, 2, 'a', map],
    ]);
    expect(calls[0]?.[3]).toBe(map);
    const pairs = [
      ['b', 1],
      ['a', 2],
    ];
    expect([...map.entries()]).toEqual(pairs);
    expect([...map]).toEqual(pairs);
    expect([...map.values()]).toEqual([1, 2]);
  });
});

describe('Settings', () => {
  it('rejects non-plain inputs', () => {
    class Custom {
      provider = 'openrouter';
      credential_source = 'app_key';
    }
    for (const value of [null, undefined, [], 'x', 1, new Custom(), new Map()]) {
      expect(codeOf(() => Settings.fromMapping(value))).toBe('invalid_settings');
    }
  });

  it('rejects prototype-supplied and polluted keys', () => {
    const inherited = Object.create({ provider: 'openrouter', credential_source: 'app_key' });
    expect(codeOf(() => Settings.fromMapping(inherited))).toBe('invalid_settings');
    const polluted = JSON.parse(
      '{"provider":"openrouter","credential_source":"app_key","__proto__":"x"}',
    ) as unknown;
    expect(Object.keys(polluted as object)).toHaveLength(3);
    expect(codeOf(() => Settings.fromMapping(polluted))).toBe('invalid_settings');
    const bare = Object.assign(Object.create(null) as object, {
      provider: 'openrouter',
      credential_source: 'app_key',
    });
    expect(Settings.fromMapping(bare).provider).toBe('openrouter');
    expect(
      codeOf(() =>
        Settings.fromMapping({ provider: 'constructor', credential_source: 'toString' }),
      ),
    ).toBe('invalid_settings');
  });

  it('validates the constructor', () => {
    expect(codeOf(() => new Settings('x' as Provider, 'app_key'))).toBe('invalid_settings');
  });
});

describe('Task', () => {
  it('rejects blank names and bad models', () => {
    expect(codeOf(() => new Task('  \u3000', ModelLevel.SMALL))).toBe('invalid_task');
    expect(codeOf(() => new Task('\ufeff', ModelLevel.SMALL))).toBe('no error');
    expect(codeOf(() => new Task('t', {} as never))).toBe('invalid_task');
    expect(codeOf(() => new Task('t', { openrouter: 'small' }))).toBe('invalid_task');
    expect(codeOf(() => new Task('t', { openrouter: ' ' }))).toBe('invalid_task');
    expect(codeOf(() => new Task('t', { openrouter: undefined } as never))).toBe('invalid_task');
    expect(codeOf(() => new Task('t', { vercel: undefined } as never))).toBe('invalid_task');
    expect(codeOf(() => new Task('t', { requesty: undefined } as never))).toBe('invalid_task');
    expect(codeOf(() => new Task('t', { other: 'x/y' } as never))).toBe('invalid_task');
    expect(codeOf(() => new Task('t', 'huge' as never))).toBe('invalid_task');
    expect(codeOf(() => new Task('t', [] as never))).toBe('invalid_task');
  });

  it('copies and freezes pinned models', () => {
    const source = { openrouter: 'a/b' };
    const task = new Task('t', source);
    source.openrouter = 'c/d';
    expect(task.resolveModel(Provider.OPENROUTER)).toBe('a/b');
    expect(codeOf(() => task.resolveModel(Provider.VERCEL))).toBe('invalid_task');
    expect(codeOf(() => task.resolveModel(Provider.REQUESTY))).toBe('invalid_task');
    expect(Object.isFrozen(task.model)).toBe(true);
    expect(task.privacy).toBe(Privacy.STANDARD);
  });

  it('accepts a single-provider vercel pinned map', () => {
    const task = new Task('t', { vercel: 'example/vercel-model' });
    expect(task.resolveModel(Provider.VERCEL)).toBe('example/vercel-model');
    expect(codeOf(() => task.resolveModel(Provider.OPENROUTER))).toBe('invalid_task');
  });

  it('accepts a single-provider requesty pinned map', () => {
    const task = new Task('t', { requesty: 'example/requesty-model' });
    expect(task.resolveModel(Provider.REQUESTY)).toBe('example/requesty-model');
    expect(codeOf(() => task.resolveModel(Provider.OPENROUTER))).toBe('invalid_task');
    expect(codeOf(() => task.resolveModel(Provider.VERCEL))).toBe('invalid_task');
  });

  it('rejects unknown providers on resolve', () => {
    expect(codeOf(() => new Task('t', ModelLevel.SMALL).resolveModel('toString' as Provider))).toBe(
      'invalid_task',
    );
  });
});

describe('client task registry', () => {
  it('rejects duplicates including prototype names', () => {
    const a = new Task('__proto__', ModelLevel.SMALL);
    expect(new Client([a, new Task('constructor', ModelLevel.SMALL)])).toBeInstanceOf(Client);
    expect(codeOf(() => new Client([a, new Task('__proto__', ModelLevel.LARGE)]))).toBe(
      'invalid_task',
    );
    expect(codeOf(() => new Client([{ name: 'toString' } as Task]))).toBe('invalid_task');
    expect(codeOf(() => new Client(null as never))).toBe('invalid_task');
  });
});

describe('providers', () => {
  it('lists OpenRouter, Vercel AI Gateway and Requesty', () => {
    expect(providers()).toEqual([
      {
        provider: 'openrouter',
        label: 'OpenRouter',
        apiKeyUrl: 'https://openrouter.ai/settings/keys',
        envVar: 'OPENROUTER_API_KEY',
        instructions: 'Create a regular API key on your OpenRouter API Keys page.',
      },
      {
        provider: 'vercel',
        label: 'Vercel AI Gateway',
        apiKeyUrl: 'https://vercel.com/d?to=%2F%5Bteam%5D%2F%7E%2Fai%2Fapi-keys',
        envVar: 'AI_GATEWAY_API_KEY',
        instructions: 'Create an API key on your Vercel AI Gateway API Keys page.',
      },
      {
        provider: 'requesty',
        label: 'Requesty',
        apiKeyUrl: 'https://app.requesty.ai/api-keys',
        envVar: 'REQUESTY_API_KEY',
        instructions: 'Create an inference API key on your Requesty API Keys page.',
      },
    ]);
  });
});
