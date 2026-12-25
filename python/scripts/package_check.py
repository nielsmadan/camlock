import argparse
import os
import shutil
import subprocess
import sys
import tarfile
from pathlib import Path
from tempfile import TemporaryDirectory

PACKAGE = Path(__file__).resolve().parents[1]


def run(command: list[str], cwd: Path, env: dict[str, str]) -> None:
    print(f"+ {' '.join(command)}", flush=True)
    subprocess.run(command, cwd=cwd, env=env, check=True, timeout=180)  # noqa: S603


def check_package(work: Path, uv: str, env: dict[str, str], dist: Path | None) -> None:
    consumer = work / "consumer"
    consumer.mkdir()
    shutil.copyfile(PACKAGE / "scripts/package_probe.py", consumer / "package_probe.py")
    shutil.copyfile(PACKAGE / "examples/cli.py", consumer / "example_cli.py")

    uv_command = [uv, "--no-config", "--no-python-downloads"]
    build = [*uv_command, "build", "--keyring-provider", "disabled", "--python", sys.executable]
    artifacts = dist or work / "artifacts"
    if dist is None:
        run([*build, "--wheel", "--out-dir", str(artifacts), str(PACKAGE)], consumer, env)
        run([*build, "--sdist", "--out-dir", str(artifacts), str(PACKAGE)], consumer, env)
    (wheel,) = artifacts.glob("*.whl")
    (sdist,) = artifacts.glob("*.tar.gz")

    extracted = work / "extracted"
    with tarfile.open(sdist, "r:gz") as archive:
        archive.extractall(extracted, filter="data")
    (source,) = extracted.iterdir()
    rebuilt = work / "rebuilt"
    run([*build, "--wheel", "--out-dir", str(rebuilt), str(source)], consumer, env)
    (rebuilt_wheel,) = rebuilt.glob("*.whl")

    for name, artifact, extra in (("base", wheel, ""), ("from-sdist", rebuilt_wheel, "[keyring]")):
        venv = work / name
        run([*uv_command, "venv", "--python", sys.executable, str(venv)], consumer, env)
        python = venv / ("Scripts/python.exe" if os.name == "nt" else "bin/python")
        run(
            [
                *uv_command,
                "pip",
                "install",
                "--keyring-provider",
                "disabled",
                "--python",
                str(python),
                f"camlock{extra} @ {artifact.as_uri()}",
            ],
            consumer,
            env,
        )
        run(
            [
                sys.executable,
                "-I",
                "-m",
                "mypy",
                "--strict",
                "--no-incremental",
                "--python-executable",
                str(python),
                "package_probe.py",
            ],
            consumer,
            env,
        )
        run([str(python), "-I", "package_probe.py", name], consumer, env)


def main() -> None:
    parser = argparse.ArgumentParser(description="Verify Camlock's wheel and sdist installs.")
    parser.add_argument(
        "--dist",
        type=Path,
        help="check this directory's wheel and sdist instead of building them",
    )
    dist = parser.parse_args().dist
    uv = shutil.which("uv")
    if uv is None:
        raise SystemExit("uv is required to verify Camlock packages.")
    excluded = {
        "OPENROUTER_API_KEY",
        "AI_GATEWAY_API_KEY",
        "REQUESTY_API_KEY",
        "PYTHONHOME",
        "PYTHONPATH",
        "MYPYPATH",
    }
    env = {key: value for key, value in os.environ.items() if key not in excluded}
    cache = PACKAGE.parent / ".cache"
    cache.mkdir(exist_ok=True)
    with TemporaryDirectory(prefix="check-package-", dir=cache) as work:
        check_package(Path(work), uv, env, dist.resolve() if dist else None)


if __name__ == "__main__":
    main()
