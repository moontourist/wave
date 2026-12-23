"""Build and verify a portable x64 archive locally with Python 3.11 or newer."""

import hashlib
import os
from pathlib import Path
import struct
import subprocess
import tomllib
import zipfile

ROOT = Path(__file__).resolve().parents[1]
TARGET = ROOT / "target"


def check_binary(path: Path) -> None:
    data = path.read_bytes()
    pe = struct.unpack_from("<I", data, 0x3C)[0]
    if data[:2] != b"MZ" or data[pe:pe + 6] != b"PE\0\0\x64\x86":
        raise ValueError(f"{path.name} is not a Windows x64 executable")
    lower = data.lower()
    for prefix in (Path.home(), ROOT):
        for form in (str(prefix), prefix.as_posix()):
            for encoding in ("utf-8", "utf-16le"):
                if form.encode(encoding).lower() in lower:
                    raise ValueError(f"Local path found in {path.name}")


def main() -> None:
    manifest = tomllib.loads((ROOT / "Cargo.toml").read_text(encoding="utf-8"))
    version = manifest["workspace"]["package"]["version"]
    env = os.environ.copy()
    # Encoded flags also work when the checkout or home path contains spaces.
    paths = [
        (Path.home(), "/user"),
        (env.get("CARGO_HOME", Path.home() / ".cargo"), "/cargo"),
        (env.get("RUSTUP_HOME", Path.home() / ".rustup"), "/rustup"),
        (ROOT, "/wave/windows"),
    ]
    env["CARGO_ENCODED_RUSTFLAGS"] = "\x1f".join(
        f"--remap-path-prefix={src}={dest}" for src, dest in paths
    )
    subprocess.run(
        ["cargo", "+stable-x86_64-pc-windows-msvc", "build", "--locked", "--release",
         "--target-dir", str(TARGET), "-p", "ripple", "--bin", "wave",
         "-p", "ripple-cli", "--bin", "wave-cli"],
        cwd=ROOT, env=env, check=True,
    )
    manager = TARGET / "release/wave.exe"
    cli = TARGET / "release/wave-cli.exe"
    for binary in (manager, cli):
        check_binary(binary)
    if subprocess.check_output([cli, "--version"], text=True).strip() != f"wave-cli {version}":
        raise ValueError("CLI version differs from the workspace version")

    files = [manager, cli, ROOT / "crates/ripple-core/ripple.default.toml",
             ROOT / "README.md", ROOT / "LICENSE", ROOT / "NOTICE"]
    archive = ROOT / "dist" / f"wave-{version}-windows-x86_64.zip"
    archive.parent.mkdir(exist_ok=True)
    with zipfile.ZipFile(archive, "x", zipfile.ZIP_DEFLATED, compresslevel=9) as package:
        for path in files:
            package.write(path, path.name)
    with zipfile.ZipFile(archive) as package:
        for path in files:
            if package.read(path.name) != path.read_bytes():
                raise ValueError(f"Archive verification failed for {path.name}")
    digest = hashlib.sha256(archive.read_bytes()).hexdigest()
    archive.with_suffix(".zip.sha256").write_text(
        f"{digest}  {archive.name}\n", encoding="ascii", newline="\n"
    )
    print(f"Verified {archive}\nSHA-256 {digest}")


if __name__ == "__main__":
    main()
