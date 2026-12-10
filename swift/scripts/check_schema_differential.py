"""Check the shared JSON Schema cases against Python's camlock._schema.

Without arguments, compares each Python outcome with the case's expected outcome.
With --emit, prints one ``name<TAB>outcome`` line per case for the Swift
SchemaDifferentialTests, which compare them with the Swift validator.
"""

import json
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
CASES = Path(__file__).resolve().with_name("schema_differential_cases.json")
sys.path.insert(0, str(ROOT / "python" / "src"))

from camlock._schema import prepare_schema, structured_result  # noqa: E402
from camlock.errors import CamlockError  # noqa: E402


def outcome(case: dict[str, object]) -> str:
    try:
        prepared = prepare_schema(case["schema"])  # type: ignore[arg-type]
        structured_result(str(case["text"]), prepared, 200)
    except CamlockError as error:
        return error.code.value
    return "valid"


def main() -> int:
    cases = json.loads(CASES.read_text(encoding="utf-8"))["cases"]
    results = [(case["name"], outcome(case), case["expected"]) for case in cases]
    if "--emit" in sys.argv[1:]:
        for name, actual, _ in results:
            print(f"{name}\t{actual}")
        return 0
    mismatches = [result for result in results if result[1] != result[2]]
    for name, actual, expected in mismatches:
        print(f"{name}: Python {actual}, expected {expected}", file=sys.stderr)
    print(f"{len(results) - len(mismatches)}/{len(results)} schema cases match in Python")
    return 1 if mismatches else 0


if __name__ == "__main__":
    raise SystemExit(main())
