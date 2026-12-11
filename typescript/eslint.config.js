import { builtinModules } from 'node:module';
import js from '@eslint/js';
import tseslint from 'typescript-eslint';
import prettierConfig from 'eslint-config-prettier';

const nodeBuiltins = [...new Set(builtinModules)].filter(
  (name) => !name.startsWith('_') && !name.startsWith('node:'),
);

export default [
  js.configs.recommended,
  ...tseslint.configs.strict,
  prettierConfig,
  {
    rules: {
      '@typescript-eslint/no-unused-vars': [
        'error',
        { argsIgnorePattern: '^_', ignoreRestSiblings: true },
      ],
    },
  },
  {
    files: ['src/**/*.ts'],
    rules: {
      'no-restricted-imports': [
        'error',
        {
          patterns: [{ group: ['node:*'], message: 'src/ must not import Node built-ins.' }],
          paths: nodeBuiltins.map((name) => ({
            name,
            message: 'src/ must not import Node built-ins.',
          })),
        },
      ],
    },
  },
  {
    ignores: ['**/dist/**', '**/node_modules/**'],
  },
];
