import { execFileSync } from 'node:child_process';
import { existsSync, readFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import { describe, expect, it } from 'vitest';
import { CamlockError } from '../src/errors.js';
import { prepareSchema, validateStructuredJson } from '../src/internal/schema/validator.js';

interface SchemaCase {
  readonly name: string;
  readonly schema: unknown;
  readonly text: string;
  readonly expected: string;
}

const scripts = fileURLToPath(new URL('../../swift/scripts/', import.meta.url));
const python = fileURLToPath(new URL('../../python/.venv/bin/python', import.meta.url));
const requirePython = process.env.CAMLOCK_REQUIRE_PYTHON_REF === '1';
const pythonAvailable = existsSync(python);

const cases = (
  JSON.parse(readFileSync(`${scripts}schema_differential_cases.json`, 'utf8')) as {
    cases: SchemaCase[];
  }
).cases;

function outcome(schemaCase: SchemaCase): string {
  try {
    const prepared = prepareSchema(schemaCase.schema);
    validateStructuredJson(schemaCase.text, prepared, 200);
    return 'valid';
  } catch (error) {
    if (error instanceof CamlockError) return error.code;
    return 'unexpected';
  }
}

function pythonOutcomes(): Map<string, string> {
  const output = execFileSync(python, ['-B', `${scripts}check_schema_differential.py`, '--emit'], {
    encoding: 'utf8',
    maxBuffer: 1 << 24,
  });
  const outcomes = new Map<string, string>();
  for (const line of output.split('\n')) {
    if (line === '') continue;
    const columns = line.split('\t');
    expect(columns).toHaveLength(2);
    const [name = '', result = ''] = columns;
    expect(outcomes.has(name), name).toBe(false);
    outcomes.set(name, result);
  }
  return outcomes;
}

describe('schema differential cases', () => {
  it('has unique, nonempty shared case names', () => {
    const names = cases.map(({ name }) => name);
    expect(names.length).toBeGreaterThan(0);
    expect(names.every((name) => name.trim().length > 0)).toBe(true);
    expect(new Set(names).size).toBe(names.length);
  });

  it.each(cases.map((schemaCase) => [schemaCase.name, schemaCase] as const))(
    '%s matches the shared expectation',
    (_name, schemaCase) => {
      expect(outcome(schemaCase)).toBe(schemaCase.expected);
    },
  );

  it.skipIf(!pythonAvailable && !requirePython)(
    'matches the Python reference implementation',
    () => {
      const reference = pythonOutcomes();
      expect(reference.size).toBe(cases.length);
      const mismatches = cases
        .map((schemaCase) => [schemaCase.name, outcome(schemaCase), reference.get(schemaCase.name)])
        .filter(([, actual, expected]) => actual !== expected);
      expect(mismatches).toEqual([]);
    },
    60_000,
  );
});
