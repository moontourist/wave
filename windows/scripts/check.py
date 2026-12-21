"""Every check a batch must pass before it's committed.

    python scripts/check.py             format, lints, tests, then the repo's own rules
    python scripts/check.py --quick     skip the tests
    python scripts/check.py --progress  only print how much of wave/ is left to port

Prints each step and stops at the first that fails. Builds run at below-normal priority, with
the job cap in .cargo/config.toml, so the PC stays usable. Python 3.11, standard library only.
"""

import os
import re
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
# Crates that may hold `unsafe`: only the Windows layer talks to the OS.
UNSAFE_ALLOWED = {"ripple-win32"}
# Text the repo writes itself. wave/ is inherited and leaves as it's ported.
OWN_TEXT = (".rs", ".md", ".toml", ".py", ".yml", ".mjs")
SKIP_DIRS = {"wave", "target", ".git"}
EM_DASH = chr(0x2014)


def run(step: str, *cmd: str) -> None:
    print(f"-  {step}", flush=True)
    flags = subprocess.BELOW_NORMAL_PRIORITY_CLASS if os.name == "nt" else 0
    if subprocess.run(cmd, cwd=ROOT, creationflags=flags).returncode != 0:
        print(f"failed: {step}")
        sys.exit(1)


def own_files():
    for path in ROOT.rglob("*"):
        rel = path.relative_to(ROOT)
        if rel.parts and rel.parts[0] in SKIP_DIRS:
            continue
        if path.is_file() and path.suffix in OWN_TEXT:
            yield rel, path


def check_rules() -> None:
    print("-  repo rules", flush=True)
    problems = []
    for rel, path in own_files():
        text = path.read_text(encoding="utf-8")
        for n, line in enumerate(text.splitlines(), 1):
            if EM_DASH in line:
                problems.append(f"{rel}:{n}: em dash (use a sentence, a colon or a comma)")
    crates = ROOT / "crates"
    for crate in sorted(crates.iterdir()) if crates.is_dir() else ():
        root = next((crate / "src" / f for f in ("lib.rs", "main.rs") if (crate / "src" / f).is_file()), None)
        if crate.name in UNSAFE_ALLOWED or root is None:
            continue
        if "#![forbid(unsafe_code)]" not in root.read_text(encoding="utf-8"):
            problems.append(f"{root.relative_to(ROOT)}: needs #![forbid(unsafe_code)]")
    for p in problems:
        print(p)
    if problems:
        print("failed: repo rules")
        sys.exit(1)


def progress() -> None:
    wave = ROOT / "wave"
    counts = {}
    for path in wave.rglob("*.rs"):
        parts = path.relative_to(wave).parts
        key = "/".join(parts[:2]) if len(parts) > 2 else parts[0]
        counts[key] = counts.get(key, 0) + len(path.read_text(encoding="utf-8").splitlines())
    total = sum(counts.values())
    print(f"wave/ left to port: {total} lines of Rust")
    for key, n in sorted(counts.items(), key=lambda kv: -kv[1]):
        print(f"{n:8}  {key}")


def main() -> None:
    args = set(sys.argv[1:])
    if "--progress" in args:
        progress()
        return
    run("format", "cargo", "+nightly", "fmt", "--all", "--check")
    run("lints", "cargo", "clippy", "--workspace", "--all-targets", "--", "-D", "warnings")
    if "--quick" not in args:
        run("tests", "cargo", "test", "--workspace")
    check_rules()
    print("ok")


if __name__ == "__main__":
    main()
