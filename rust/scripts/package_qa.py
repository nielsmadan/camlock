from __future__ import annotations

import hashlib
import json
import os
import re
import shutil
import subprocess
import tarfile
import time
import tomllib
from pathlib import Path

RUST = Path(__file__).resolve().parents[1]
REPO = RUST.parent
CARGO_HOME = REPO / ".cache" / "cargo-home"
STRIPPED_ENV_VARS = (
    "OPENROUTER_API_KEY",
    "AI_GATEWAY_API_KEY",
    "REQUESTY_API_KEY",
    "HTTP_PROXY",
    "HTTPS_PROXY",
    "ALL_PROXY",
    "CARGO_NET_OFFLINE",
    "http_proxy",
    "https_proxy",
    "all_proxy",
)
FORBIDDEN_ARCHIVE_PREFIXES = ("scripts/", "Justfile", ".cache/", "examples/", "tests/", "target/")


def subprocess_env(target_dir: Path | None) -> dict[str, str]:
    env = {key: value for key, value in os.environ.items() if key not in STRIPPED_ENV_VARS}
    env["CARGO_HOME"] = str(CARGO_HOME)
    if target_dir is not None:
        env["CARGO_TARGET_DIR"] = str(target_dir)
    return env


def run(
    arguments: list[str],
    *,
    cwd: Path = RUST,
    target_dir: Path | None = None,
) -> subprocess.CompletedProcess[bytes]:
    result = subprocess.run(
        arguments,
        cwd=cwd,
        env=subprocess_env(target_dir),
        capture_output=True,
        check=False,
        timeout=300,
    )
    if result.returncode:
        raise RuntimeError(
            f"{' '.join(arguments)} failed ({result.returncode})\n"
            f"{result.stdout.decode(errors='replace')}\n"
            f"{result.stderr.decode(errors='replace')}"
        )
    return result


def extract(archive: Path, destination: Path) -> Path:
    with tarfile.open(archive) as package:
        package.extractall(destination, filter="data")
    return next(destination.iterdir())


def checksum_directory(root: Path, package_checksum: str) -> None:
    files = {
        path.relative_to(root).as_posix(): hashlib.sha256(path.read_bytes()).hexdigest()
        for path in sorted(root.rglob("*"))
        if path.is_file() and path.name != ".cargo-checksum.json"
    }
    (root / ".cargo-checksum.json").write_text(
        json.dumps({"files": files, "package": package_checksum}, separators=(",", ":"))
    )


def cargo_config(root: Path, vendor: Path) -> Path:
    config = root / "cargo-config.toml"
    config.write_text(
        '[source.crates-io]\nreplace-with = "vendored-sources"\n\n'
        "[source.vendored-sources]\n"
        f"directory = {json.dumps(str(vendor))}\n"
    )
    return config


def crate_version() -> str:
    manifest = tomllib.loads((RUST / "Cargo.toml").read_text())
    return str(manifest["workspace"]["package"]["version"])


def verify_crate_archive(archive: Path, version: str) -> None:
    prefix = f"camlock-{version}/"
    root_license = (REPO / "LICENSE").read_bytes()
    rust_license = (RUST / "LICENSE").read_bytes()
    assert rust_license == root_license
    with tarfile.open(archive) as package:
        license_member = package.extractfile(f"{prefix}LICENSE")
        assert license_member is not None
        assert license_member.read() == root_license
        for member_name in package.getnames():
            assert member_name == prefix.rstrip("/") or member_name.startswith(prefix), (
                f"Unexpected member path in .crate archive: {member_name}"
            )
            rel = member_name.removeprefix(prefix)
            assert not any(
                rel == item.rstrip("/") or rel.startswith(item)
                for item in FORBIDDEN_ARCHIVE_PREFIXES
            ), f"Forbidden entry leaked into .crate archive: {member_name}"
            assert Path(rel).name != ".DS_Store", f".DS_Store leaked into .crate: {member_name}"


def prepare_probe_crate(probe_dir: Path, version: str) -> Path:
    (probe_dir / "src").mkdir(parents=True)
    (probe_dir / "Cargo.toml").write_text(
        "[package]\n"
        'name = "camlock-package-probe"\n'
        'version = "0.1.0"\n'
        'edition = "2024"\n'
        "publish = false\n\n"
        "[workspace]\n\n"
        "[features]\n"
        'keyring = ["camlock/keyring"]\n\n'
        "[dependencies]\n"
        f'camlock = {{ version = "{version}" }}\n'
        'serde = { version = "1", features = ["derive"] }\n'
        'serde_json = "1"\n'
    )
    shutil.copyfile(RUST / "scripts" / "package_probe.rs", probe_dir / "src" / "main.rs")
    return probe_dir / "Cargo.toml"


def prepare_standalone_example(example_dir: Path) -> Path:
    shutil.copytree(
        RUST / "examples" / "cli",
        example_dir,
        ignore=shutil.ignore_patterns("target", ".DS_Store"),
    )
    manifest_path = example_dir / "Cargo.toml"
    manifest = manifest_path.read_text()
    manifest, edition_count = re.subn(
        r"^edition\.workspace\s*=\s*true\s*$",
        'edition = "2024"',
        manifest,
        flags=re.MULTILINE,
    )
    assert edition_count == 1
    manifest, lints_count = re.subn(
        r"(?ms)^\[lints\]\nworkspace\s*=\s*true\n?",
        "",
        manifest,
    )
    assert lints_count == 1
    manifest, path_count = re.subn(
        r',\s*path\s*=\s*"\.\./\.\."',
        "",
        manifest,
    )
    assert path_count == 1
    manifest = manifest.rstrip() + "\n\n[workspace]\n"
    manifest_path.write_text(manifest)
    return manifest_path


def main() -> None:
    version = crate_version()
    qa = REPO / ".cache" / "tmp" / f"rust-package-qa-{time.time_ns()}"
    target = qa / "target"
    probe_target = qa / "probe-target"
    example_target = qa / "example-target"
    vendor = qa / "vendor"
    qa.mkdir(parents=True)
    try:
        # cargo vendor needs every locked package, including ones no build downloads.
        run(["cargo", "fetch", "--locked"], target_dir=target)
        run(
            [
                "cargo",
                "package",
                "--allow-dirty",
                "--no-verify",
                "--offline",
                "--target-dir",
                str(target),
                "-p",
                "camlock",
            ],
            target_dir=target,
        )
        root_archive = target / "package" / f"camlock-{version}.crate"
        verify_crate_archive(root_archive, version)
        package_checksum = hashlib.sha256(root_archive.read_bytes()).hexdigest()

        run(["cargo", "vendor", "--offline", str(vendor)], target_dir=target)
        root_vendor = extract(root_archive, qa / "root-package")
        root_destination = vendor / root_vendor.name
        shutil.move(root_vendor, root_destination)
        checksum_directory(root_destination, package_checksum)
        config = cargo_config(qa, vendor)

        probe_manifest = prepare_probe_crate(qa / "probe", version)
        for label, extra in (("default", []), ("keyring", ["--features", "keyring"])):
            probe_out = run(
                [
                    "cargo",
                    "run",
                    "--offline",
                    "--config",
                    str(config),
                    "--manifest-path",
                    str(probe_manifest),
                    "--target-dir",
                    str(probe_target),
                    *extra,
                    "--",
                    label,
                ],
                cwd=qa,
                target_dir=probe_target,
            )
            assert f"Rust package probe passed ({label})." in probe_out.stdout.decode()

        example_manifest = prepare_standalone_example(qa / "example-cli")
        run(
            [
                "cargo",
                "build",
                "--offline",
                "--config",
                str(config),
                "--manifest-path",
                str(example_manifest),
                "--target-dir",
                str(example_target),
            ],
            cwd=qa,
            target_dir=example_target,
        )
        example_bin = example_target / "debug" / "camlock-example-cli"
        help_result = run([str(example_bin), "--help"], cwd=qa, target_dir=example_target)
        assert "Try a Camlock connection" in help_result.stdout.decode()
        status_result = run(
            [str(example_bin), "--config", str(qa / "missing.json"), "status"],
            cwd=qa,
            target_dir=example_target,
        )
        assert "The AI connection is unconfigured." in status_result.stdout.decode()
        print("Extracted package QA passed for camlock, probe (default+keyring), and example CLI.")
    finally:
        shutil.rmtree(qa, ignore_errors=True)
        assert not qa.exists()


if __name__ == "__main__":
    main()
