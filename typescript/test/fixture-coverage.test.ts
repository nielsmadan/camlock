import { describe, expect, it } from 'vitest';
import { contractDrivers, type FixtureDriver } from './helpers/contract-drivers.js';
import {
  arr,
  caseIdentifier,
  fixtureCases,
  fixtureGroups,
  loadFixture,
  member,
  obj,
  type FixtureName,
} from './helpers/fixtures.js';
import {
  isUnrepresentableRequestOption,
  openRouterDrivers,
  UNREPRESENTABLE_FIXTURE_CASES,
} from './helpers/openrouter-drivers.js';
import {
  requestyDrivers,
  REQUESTY_UNREPRESENTABLE_FIXTURE_CASES,
} from './helpers/requesty-drivers.js';
import { vercelDrivers, VERCEL_UNREPRESENTABLE_FIXTURE_CASES } from './helpers/vercel-drivers.js';

const DRIVERS: Readonly<Record<FixtureName, Readonly<Record<string, FixtureDriver>>>> = {
  contracts: contractDrivers,
  openrouter: openRouterDrivers,
  vercel: vercelDrivers,
  requesty: requestyDrivers,
};

const EXPECTED_GROUPS: Readonly<Record<FixtureName, readonly string[]>> = {
  contracts: [
    'settings.valid',
    'settings.invalid',
    'task_privacy.valid',
    'task_privacy.invalid',
    'level_models',
    'pinned_models',
  ],
  openrouter: [
    'key_checks',
    'key_status_responses',
    'model_info_responses',
    'model_list_responses',
    'http_errors',
    'embedded_errors',
    'completion_choices',
    'completion_responses',
    'request_options',
    'usage',
    'decision_responses',
    'choice_responses',
    'embedding_responses',
    'rerank_responses',
    'structured',
    'structured.invalid_text',
    'batch_submit_responses',
    'batch_status_responses',
    'batch_results_responses',
    'batch_cancel_responses',
    'batch_delete_responses',
  ],
  vercel: [
    'key_checks',
    'key_status_responses',
    'model_info_responses',
    'model_list_responses',
    'http_errors',
    'completion_choices',
    'completion_responses',
    'request_options',
    'usage',
    'structured',
    'structured.invalid_text',
    'embedding_responses',
    'rerank_responses',
    'unsupported_operations',
  ],
  requesty: [
    'key_checks',
    'model_info_responses',
    'model_list_responses',
    'http_errors',
    'completion_choices',
    'completion_responses',
    'request_options',
    'usage',
    'structured',
    'structured.invalid_text',
    'embedding_responses',
    'unsupported_operations',
  ],
};

const UNREPRESENTABLE: Readonly<Record<FixtureName, Readonly<Record<string, readonly string[]>>>> =
  {
    contracts: {},
    openrouter: UNREPRESENTABLE_FIXTURE_CASES,
    vercel: VERCEL_UNREPRESENTABLE_FIXTURE_CASES,
    requesty: REQUESTY_UNREPRESENTABLE_FIXTURE_CASES,
  };

const FILES: readonly FixtureName[] = ['contracts', 'openrouter', 'vercel', 'requesty'];

describe.each(FILES)('%s fixtures', (file) => {
  it('every group has a driver and every driver a group', () => {
    const groups = [...fixtureGroups(loadFixture(file)).keys()].sort();
    expect(groups).toEqual([...EXPECTED_GROUPS[file]].sort());
    expect(Object.keys(DRIVERS[file]).sort()).toEqual(groups);
  });

  it('every case has a unique identifier', () => {
    for (const [group, value] of fixtureGroups(loadFixture(file))) {
      const items = arr(value);
      if (items === null) {
        expect(obj(value)?.entries.size ?? 0, `${file} ${group}`).toBeGreaterThan(0);
        continue;
      }
      expect(items.length, `${file} ${group} is empty`).toBeGreaterThan(0);
      const ids = items.map((item) => {
        const object = obj(item);
        const id = object === null ? null : caseIdentifier(object);
        expect(id, `${file} ${group}: unidentified case`).not.toBeNull();
        return id;
      });
      expect(new Set(ids).size, `${file} ${group} has duplicate case identifiers`).toBe(ids.length);
    }
  });
});

describe.each(['openrouter', 'vercel', 'requesty'] as const)(
  '%s unrepresentable allowlist',
  (file) => {
    it('is exact and current', () => {
      const allowlist = UNREPRESENTABLE[file];
      expect(allowlist).toEqual({
        request_options: ['integral_float_max_output_tokens'],
      });
      const options = fixtureCases(file).filter(({ group }) => group === 'request_options');
      const present = new Set(options.map(({ id }) => id));
      for (const name of allowlist['request_options'] ?? []) {
        expect(present.has(name), `stale allowlist entry ${file}:${name}`).toBe(true);
      }
      for (const { id, item } of options) {
        if (allowlist['request_options']?.includes(id)) {
          expect(member(item, 'error'), `${file}:${id}`).toBe('invalid_request');
        }
      }
      const unrepresentable = options
        .filter(({ item }) => isUnrepresentableRequestOption(item))
        .map(({ id }) => id);
      expect(unrepresentable).toEqual(allowlist['request_options']);
    });
  },
);
