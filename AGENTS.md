# Camlock

Camlock gives applications named model tasks and explicit model-provider connections (OpenRouter,
Vercel AI Gateway, and Requesty). The shared
contract and synthetic fixtures live in `spec/`; the Python package lives in `python/`, the
Swift package in `swift/` (read `swift/AGENTS.md` first), the TypeScript package in
`typescript/` (read `typescript/AGENTS.md` first), and the Rust crate in `rust/` (read
`rust/AGENTS.md` first). Read `spec/README.md` before changing behavior a fixture covers,
and update the fixtures with it. All four packages run every fixture: a new fixture section
needs a Swift, TypeScript, and Rust driver too, or `FixtureCoverageTests`,
`fixture-coverage.test.ts`, and `fixture_coverage.rs` fail in CI.

## Commands

- `just setup`: sync the Python environment and install the Git hooks.
- `just check`: Ruff, mypy and pytest. `just check-static` is the part without tests and runs
  before every commit; `just check` runs before every push.
  The pre-push hook runs `just check` and `just check-package` through `curtains run`, plus the
  Swift (on macOS), TypeScript, and Rust `check` / `check-package` hooks when their files or
  shared specs change. Pushing needs `curtains` on `PATH` and lets
  `just release python|swift|typescript|rust` skip checks the push already passed.
- `just check-package`: build the wheel and sdist, install each in a fresh environment and run
  the typed probe and CLI example against them. `--dist DIR` checks prebuilt distributions
  instead; the release workflow uses it on the files it uploads.
- `just check-dist`: build the sdist, then the wheel from it, and run `check-package --dist` on
  them. The release workflow and CI both run it.
- `just check-swift` / `just check-package-swift` (macOS only): Swift format, lint, build, tests
  and package QA. The Python recipes above stay Python-only.
- `just check-typescript` / `just check-package-typescript`: format, lint, type-check, build and
  tests, and package QA of the packed npm tarball. They are not part of `just check`; the
  pre-push hook runs them when `typescript/`, `spec/`, the Python schema or the shared schema
  cases changed. `just setup` also runs `npm ci` in `typescript/`.
- `just check-rust` / `just check-package-rust`: format check, Clippy (`-D warnings`), feature
  checks and workspace tests, and package QA that runs `cargo fetch --locked` before testing a
  vendored `.crate` with `--offline`. They are not
  part of `just check`; the pre-push hook runs them (with `CAMLOCK_REQUIRE_PYTHON_REF=1` on
  `check-rust`) when `rust/`, `spec/`, the Python schema or the shared schema cases changed.
- `just release python|swift|typescript|rust [patch|minor|major|VERSION] [--dry-run]`: release one
  package with Curtaincall's `curtains` from `<language>/scripts/release.json`. Tags are
  `python-vX.Y.Z`, `vX.Y.Z` (Swift), `typescript-vX.Y.Z` and `rust-vX.Y.Z`. `just release all --dry-run`
  previews all; without `--dry-run` it confirms once, then releases every ready component with
  `--yes`.

## Releases

Swift releases use `just release swift` with `vX.Y.Z` tags, start `release-swift.yml` and
follow the same flow with `swift/CHANGELOG.md`; see `swift/README.md`. TypeScript releases use
`just release typescript` and `release-typescript.yml`, which publishes the exact checked tarball
to npm with a trusted publisher; see `typescript/README.md`. Rust releases use
`just release rust` with `rust-vX.Y.Z` tags and `release-rust.yml`, which checks Ubuntu and
macOS before publishing to crates.io (OIDC trusted publishing) and GitHub; see
`rust/README.md`. After adding or changing a workflow, run `gh actions-lock` before pushing.

`just release python` runs `just check` and `just check-package`, sets the version with
`uv version`, adds the release's entry to the top of `python/CHANGELOG.md` (`just release
python --dry-run` prints it; earlier entries are never rewritten), commits
`chore: release Python X.Y.Z` and pushes the branch and signed tag together. The tag starts
`release-python.yml`, which runs the same `just` recipes on the exact tagged commit, publishes
to PyPI with trusted publishing and then creates the GitHub release, whose notes are the
version's changelog entry (`curtains ci notes`) plus a compare link. CI runs those recipes on
every push to main, so a release tag is never the first run of a check.

## Conventions

- Tests and the package check use synthetic HTTP responses and an in-memory credential backend.
  Never call live providers or a real credential store from tests.
- Error messages never include keys, prompts or raw provider responses.
- Commits: `feat:`, `fix:` or `chore:`, no scope, one short clause, no body.
- Comments: none by default; one terse line for a non-obvious invariant or workaround.
- Workflow actions use exact release tags, locked by `.github/workflows/actions.lock`; run
  `gh actions-lock` after adding or changing an action.
