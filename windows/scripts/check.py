"""Every check a batch must pass before it's committed.

    python scripts/check.py             format, lints, tests, then the repo's own rules
    python scripts/check.py --quick     skip the tests
    python scripts/check.py --headless  skip tests that use real input, the tray or the registry
    python scripts/check.py --progress  only print how much of wave/ is left to port

Prints each step and stops at the first that fails. Builds run at below-normal priority.
Python 3.11, standard library only.
"""

import argparse
import os
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
# Crates that may hold `unsafe`: only the Windows layer talks to the OS.
UNSAFE_ALLOWED = {"ripple-win32"}
# Text the repo writes itself. wave/ is inherited and leaves as it's ported.
OWN_TEXT = (".rs", ".md", ".toml", ".py", ".yml", ".mjs")
SKIP_DIRS = {"wave", "target", "dist", ".git"}
EM_DASH = chr(0x2014)
DESKTOP_TESTS = (
    "pointer::tests::crossing_into_a_window_reports_it",
    "events::tests::registers_a_free_hotkey_and_reports_keys_windows_cant_name",
    "hyper::tests::the_hook_turns_caps_lock_and_a_key_into_a_binding",
    "startup::tests::an_entry_turns_on_and_off",
    "tray::tests::signals_sent_while_the_menu_is_open_arrive_after_it",
)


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
    parser = argparse.ArgumentParser(description=__doc__)
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument("--quick", action="store_true")
    mode.add_argument("--headless", action="store_true")
    mode.add_argument("--progress", action="store_true")
    args = parser.parse_args()
    if args.progress:
        progress()
        return
    cargo = ["cargo", "+stable-x86_64-pc-windows-msvc"]
    run("format", "cargo", "+nightly", "fmt", "--all", "--check")
    run("lints", *cargo, "clippy", "--locked", "--workspace", "--all-targets", "--", "-D", "warnings")
    if not args.quick:
        filters = []
        if args.headless:
            print(f"Skipping {len(DESKTOP_TESTS)} desktop tests", flush=True)
            for test in DESKTOP_TESTS:
                filters.extend(["--skip", test])
        run("tests", *cargo, "test", "--locked", "--workspace", "--", *filters)
    check_rules()
    print("ok")


if __name__ == "__main__":
    main()
