# Camlock

Camlock gives applications named model tasks and explicit OpenRouter connections. The shared
contract and synthetic fixtures live in `spec/`; the Python package lives in `python/`. Read
`spec/README.md` before changing behavior a fixture covers, and update the fixtures with it.

## Commands

- `just setup`: sync the Python environment and install the Git hooks.
- `just check`: Ruff, mypy and pytest. `just check-static` is the part without tests and runs
  before every commit; `just check` runs before every push.
  The pre-push hook runs `just check` and `just check-package` through `curtains run`, so pushing
  needs `curtains` on `PATH` and lets `just release` skip checks the push already passed.
- `just check-package`: build the wheel and sdist, install each in a fresh environment and run
  the typed probe and CLI example against them. `--dist DIR` checks prebuilt distributions
  instead; the release workflow uses it on the files it uploads.
- `just check-dist`: build the sdist, then the wheel from it, and run `check-package --dist` on
  them. The release workflow and CI both run it.
- `just release [patch|minor|major|VERSION] [--dry-run]`: release the Python package with
  Curtaincall's `curtains` from `python/scripts/release.json`. Tags are `python-vX.Y.Z`.

## Releases

`just release` runs `just check` and `just check-package`, sets the version with
`uv version`, adds the release's entry to the top of `python/CHANGELOG.md` (`just release
--dry-run` prints it; earlier entries are never rewritten), commits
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
