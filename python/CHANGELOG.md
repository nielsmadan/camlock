# Changelog

All notable user-facing changes to Camlock for Python.

`curtains` writes each release's section from its commit messages when the release is cut.
Don't edit this file by hand or add an `Unreleased` section; `curtains` refuses to release while
one is present.

## 0.5.0 - 2026-12-27

### Features

- Add Rust library
- Add Vercel AI Gateway provider
- Add Requesty provider

## 0.4.0 - 2026-12-12

### Features

- Add task privacy, key status and model catalog
- Add batch completions API
- Add Swift library for macOS
- Add TypeScript strict JSON codec and ExactDecimal

### Fixes

- Expect invalid_schema for deeply nested batch output (#2)
- Stabilize the TypeScript port

## [0.3.0] - 2026-12-02


### Features

- Add OpenRouter binary decisions
- Add OpenRouter choice, embeddings and reranking


### Bug Fixes

- Nest the deep-JSON config case past Python 3.15's stack limit (#1)

## [0.2.0] - 2026-11-28


### Features

- Embed connection settings in app configs
- Add reasoning effort option to completions
- Add output token cap option to completions
- Report token usage and cost on completions
- Expose retry delay on provider errors


### Bug Fixes

- Clear macOS ACLs left by config ACL test

## [0.1.0] - 2026-11-26


### Features

- Add python openrouter library

[0.3.0]: https://github.com/nielsmadan/camlock/compare/python-v0.2.0..python-v0.3.0
[0.2.0]: https://github.com/nielsmadan/camlock/compare/python-v0.1.0..python-v0.2.0
[0.1.0]: https://github.com/nielsmadan/camlock/tree/python-v0.1.0

