import { describe, expect, it } from 'vitest';
import { isStrictJsonNumber } from '../src/internal/json.js';
import { groupCases, member, obj } from './helpers/fixtures.js';
import {
  requestyDrivers,
  REQUESTY_UNREPRESENTABLE_FIXTURE_CASES,
} from './helpers/requesty-drivers.js';

function isAllowlisted(group: string, id: string): boolean {
  return REQUESTY_UNREPRESENTABLE_FIXTURE_CASES[group]?.includes(id) ?? false;
}

for (const [group, driver] of Object.entries(requestyDrivers)) {
  describe(group, () => {
    for (const { id, item } of groupCases('requesty', group)) {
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
