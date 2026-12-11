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

const DRIVERS: Readonly<Record<FixtureName, Readonly<Record<string, FixtureDriver>>>> = {
  contracts: contractDrivers,
  openrouter: openRouterDrivers,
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
};

const FILES: readonly FixtureName[] = ['contracts', 'openrouter'];

function allowlisted(file: FixtureName, group: string, id: string): boolean {
  return file === 'openrouter' && (UNREPRESENTABLE_FIXTURE_CASES[group]?.includes(id) ?? false);
}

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

  it('every case runs through its driver', async () => {
    const expected: string[] = [];
    const executed: string[] = [];
    for (const { group, id, item } of fixtureCases(file)) {
      if (allowlisted(file, group, id)) continue;
      expected.push(`${group}/${id}`);
      const driver = DRIVERS[file][group];
      expect(driver, `${file} ${group}: no driver`).toBeDefined();
      await driver?.(item);
      executed.push(`${group}/${id}`);
    }
    expect(executed).toEqual(expected);
    expect(executed.length).toBe(fixtureCases(file).length - (file === 'openrouter' ? 1 : 0));
  });
});

describe('unrepresentable allowlist', () => {
  it('is exact and current', () => {
    expect(UNREPRESENTABLE_FIXTURE_CASES).toEqual({
      request_options: ['integral_float_max_output_tokens'],
    });
    const options = fixtureCases('openrouter').filter(({ group }) => group === 'request_options');
    const present = new Set(options.map(({ id }) => id));
    for (const name of UNREPRESENTABLE_FIXTURE_CASES['request_options'] ?? []) {
      expect(present.has(name), `stale allowlist entry ${name}`).toBe(true);
    }
    for (const { id, item } of options) {
      if (UNREPRESENTABLE_FIXTURE_CASES['request_options']?.includes(id)) {
        expect(member(item, 'error'), id).toBe('invalid_request');
      }
    }
    const unrepresentable = options
      .filter(({ item }) => isUnrepresentableRequestOption(item))
      .map(({ id }) => id);
    expect(unrepresentable).toEqual(UNREPRESENTABLE_FIXTURE_CASES['request_options']);
  });
});
