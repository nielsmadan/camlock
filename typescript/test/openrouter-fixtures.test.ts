import { describe, expect, it } from 'vitest';
import { isStrictJsonNumber } from '../src/internal/json.js';
import { groupCases, member, obj } from './helpers/fixtures.js';
import { openRouterDrivers, UNREPRESENTABLE_FIXTURE_CASES } from './helpers/openrouter-drivers.js';

function isAllowlisted(group: string, id: string): boolean {
  return UNREPRESENTABLE_FIXTURE_CASES[group]?.includes(id) ?? false;
}

for (const [group, driver] of Object.entries(openRouterDrivers)) {
  describe(group, () => {
    for (const { id, item } of groupCases('openrouter', group)) {
      if (isAllowlisted(group, id)) {
        it(`${id} is unrepresentable in JavaScript`, () => {
          const tokens = member(obj(member(item, 'options')), 'max_output_tokens');
          expect(tokens !== undefined && tokens !== null && isStrictJsonNumber(tokens)).toBe(true);
          if (tokens === undefined || tokens === null || !isStrictJsonNumber(tokens)) return;
          expect(tokens.isInteger).toBe(false);
          expect(Number.isSafeInteger(tokens.value)).toBe(true);
          expect(member(item, 'error')).toBe('invalid_request');
        });
        continue;
      }
      it(id, async () => {
        await driver(item);
      });
    }
  });
}
