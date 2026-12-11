import { expect } from 'vitest';
import { CamlockError, ModelLevel, Settings, Task, type Provider } from '../../src/index.js';
import type { StrictJsonObject } from '../../src/internal/json.js';
import { has, member, plain, required, str } from './fixtures.js';

export type FixtureDriver = (item: StrictJsonObject) => void | Promise<void>;

function errorCode(call: () => unknown): string {
  try {
    call();
  } catch (error) {
    expect(error).toBeInstanceOf(CamlockError);
    return (error as CamlockError).code;
  }
  return 'no error';
}

function expectedText(item: StrictJsonObject, key: string): string {
  return required(str(member(item, key)), key);
}

export const contractDrivers: Readonly<Record<string, FixtureDriver>> = {
  'settings.valid': (item) => {
    const mapping = plain(member(item, 'mapping'));
    const settings = Settings.fromMapping(mapping);
    expect(settings.toMapping()).toEqual(mapping);
    expect(Settings.fromMapping(settings.toMapping())).toEqual(settings);
  },
  'settings.invalid': (item) => {
    const mapping = plain(member(item, 'mapping'));
    expect(errorCode(() => Settings.fromMapping(mapping))).toBe(expectedText(item, 'error'));
  },
  'task_privacy.valid': (item) => {
    const task = has(item, 'privacy')
      ? new Task('t', ModelLevel.SMALL, plain(member(item, 'privacy')) as Task['privacy'])
      : new Task('t', ModelLevel.SMALL);
    expect(task.privacy).toBe(expectedText(item, 'expected'));
  },
  'task_privacy.invalid': (item) => {
    const privacy = plain(member(item, 'privacy')) as Task['privacy'];
    expect(errorCode(() => new Task('t', ModelLevel.SMALL, privacy))).toBe(
      expectedText(item, 'error'),
    );
  },
  level_models: (item) => {
    const task = new Task('t', expectedText(item, 'level') as ModelLevel);
    expect(task.resolveModel(expectedText(item, 'provider') as Provider)).toBe(
      expectedText(item, 'expected'),
    );
  },
  pinned_models: (item) => {
    const models = plain(member(item, 'models')) as Task['model'];
    const task = new Task('t', models);
    expect(task.resolveModel(expectedText(item, 'provider') as Provider)).toBe(
      expectedText(item, 'expected'),
    );
  },
};
