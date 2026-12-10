# Camlock

Camlock gives applications named model tasks and explicit OpenRouter connections. The shared
contract and synthetic fixtures live in `spec/`; the Python package lives in `python/` and the
Swift package in `swift/` (read `swift/AGENTS.md` first). Read `spec/README.md` before changing
behavior a fixture covers, and update the fixtures with it. Both packages run every fixture: a
new fixture section needs a Swift driver too, or Swift's `FixtureCoverageTests` fails in CI.

## Commands

- `just setup`: sync the Python environment and install the Git hooks.
- `just check`: Ruff, mypy and pytest. `just check-static` is the part without tests and runs
  before every commit; `just check` runs before every push.
  The pre-push hook runs `just check` and `just check-package` through `curtains run`, and on
  macOS also the Swift `check` and `check-package` when `swift/`, `Package.swift` or `spec/`
  changed. Pushing needs `curtains` on `PATH` and lets `just release python|swift` skip checks
  the push already passed.
- `just check-package`: build the wheel and sdist, install each in a fresh environment and run
  the typed probe and CLI example against them. `--dist DIR` checks prebuilt distributions
  instead; the release workflow uses it on the files it uploads.
- `just check-dist`: build the sdist, then the wheel from it, and run `check-package --dist` on
  them. The release workflow and CI both run it.
- `just check-swift` / `just check-package-swift` (macOS only): Swift format, lint, build, tests
  and package QA. The Python recipes above stay Python-only.
- `just release python|swift [patch|minor|major|VERSION] [--dry-run]`: release one package with
  Curtaincall's `curtains` from `<language>/scripts/release.json`. Tags are `python-vX.Y.Z` and
  `vX.Y.Z` (Swift). `just release-all --dry-run` previews both; without `--dry-run` it
  confirms once, then releases every ready component with `--yes`.

## Releases

Swift releases use `just release swift` with `vX.Y.Z` tags, start `release-swift.yml` and
follow the same flow with `swift/CHANGELOG.md`; see `swift/README.md`. After adding or changing
a workflow, run `gh actions-lock` before pushing.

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
  Never call OpenRouter or a real credential store from tests.
- Error messages never include keys, prompts or raw provider responses.
- Commits: `feat:`, `fix:` or `chore:`, no scope, one short clause, no body.
- Comments: none by default; one terse line for a non-obvious invariant or workaround.
- Workflow actions use exact release tags, locked by `.github/workflows/actions.lock`; run
  `gh actions-lock` after adding or changing an action.
