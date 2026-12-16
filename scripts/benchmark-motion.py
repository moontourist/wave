#!/usr/bin/env python3
"""Test a running Wave on an empty, inactive workspace. Requires macOS and swiftc."""

import argparse
import ctypes as ct
import json
import math
import plistlib
import signal
import subprocess as sp
import tempfile
import time
from pathlib import Path
from statistics import median

CLI = Path(__file__).resolve().parents[1] / "target/release/wave-cli"
FIXTURE = r"""
import AppKit

let app = NSApplication.shared
app.setActivationPolicy(.regular)
app.finishLaunching()
var windows = [NSWindow]()
for i in 0...1 {
    let window = NSWindow(contentRect: NSRect(x: 100 + 400*i, y: 120, width: 360, height: 300),
                          styleMask: [.titled, .closable, .miniaturizable, .resizable],
                          backing: .buffered, defer: false)
    window.title = "Wave motion test \(i + 1)"
    window.backgroundColor = i == 0 ? .systemTeal : .systemIndigo
    window.isReleasedWhenClosed = false
    window.makeKeyAndOrderFront(nil)
    windows.append(window)
}
app.activate(ignoringOtherApps: true)
let parent = getppid()
Timer.scheduledTimer(withTimeInterval: 1, repeats: true) { _ in
    if getppid() != parent || parent == 1 { exit(0) }
}
app.run()
"""


def build_fixture(directory):
    contents = Path(directory) / "Motion.app/Contents"
    binary = contents / "MacOS/Motion"
    binary.parent.mkdir(parents=True)
    (contents / "Info.plist").write_bytes(plistlib.dumps({
        "CFBundleIdentifier": "local.wave.motionfixture",
        "CFBundleExecutable": "Motion",
        "CFBundlePackageType": "APPL",
    }))
    sp.run(["swiftc", "-O", "-o", binary, "-"], input=FIXTURE, text=True, check=True)
    return binary


def query(name):
    return json.loads(sp.check_output([CLI, "query", name], timeout=3))


def focused(spaces):
    current, = [s for s in spaces if s["is_focused"]]
    return current


def switch(index):
    sp.run([CLI, "execute", "workspace", "switch", str(index)], check=True, timeout=3)
    for _ in range(30):
        time.sleep(.05)
        current = focused(query("workspaces"))
        if current["index"] == index:
            return current
    raise RuntimeError("Workspace switch did not complete")


def owned_windows(index, fixture):
    current = focused(query("workspaces"))
    windows = current["windows"]
    if (current["index"] != index or fixture.poll() is not None
            or any(w["id"]["pid"] != fixture.pid or w["is_floating"] for w in windows)):
        raise RuntimeError("Lost test workspace or found unexpected windows")
    return windows


def sampler(windows):
    # Same private bounds API as Wave's border tracker. No screen capture.
    sl = ct.CDLL("/System/Library/PrivateFrameworks/SkyLight.framework/SkyLight")
    connection = sl.SLSMainConnectionID()
    bounds = sl.CGSGetWindowBounds
    bounds.argtypes = [ct.c_int32, ct.c_uint32, ct.POINTER(ct.c_double)]
    ids = [w["window_server_id"] for w in windows]
    rect = (ct.c_double * 4)()

    def read():
        result = []
        for wid in ids:
            if bounds(connection, wid, rect) != 0:
                raise RuntimeError("WindowServer bounds unavailable")
            result.append(tuple(rect))
        return result

    return read


def trial(read, command, reverse):
    initial = last = read()
    if initial[0] == initial[1]:
        raise RuntimeError("Choose a layout with two distinct tiles")
    changes = []
    sent = []
    processes = []
    try:
        while not sent or time.monotonic() - sent[-1] < .45:
            now = time.monotonic()
            if not sent or (reverse and len(sent) == 1 and now - sent[0] >= .050):
                sent.append(now)
                processes.append(sp.Popen(command, stdout=sp.DEVNULL))
            current = read()
            if last != current:
                changes.append(time.monotonic())
                last = current
            time.sleep(.001)
    finally:
        for proc in processes:
            if proc.wait(timeout=3):
                raise RuntimeError("Swap failed")
    if not changes or (reverse and not changes[0] < sent[1] < changes[-1]):
        raise RuntimeError("No measurable movement for a command")
    expected = initial if reverse else initial[::-1]
    error = max(abs(a - b) for r, s in zip(last, expected) for a, b in zip(r, s))
    if error:
        raise RuntimeError(f"Final geometry missed by {error:g} pt")
    return ((changes[0] - sent[0]) * 1000, (changes[-1] - sent[-1]) * 1000,
            len(changes), max(((b - a) * 1000 for a, b in zip(changes, changes[1:])), default=0))


def benchmark(index, fixture, count):
    for _ in range(60):
        time.sleep(.05)
        if len(owned_windows(index, fixture)) == 2:
            break
    else:
        raise RuntimeError("Wave did not tile both fixture windows")
    time.sleep(.6)
    windows = owned_windows(index, fixture)
    ids = [json.dumps(w["id"]) for w in windows]
    command = [CLI, "execute", "layout", "swap-windows", *ids]
    read = sampler(windows)
    print("Initial bounds (pt)", read(), flush=True)
    for reverse in (False, True):
        samples = []
        for _ in range(count):
            if sorted(json.dumps(w["id"]) for w in owned_windows(index, fixture)) != sorted(ids):
                raise RuntimeError("Fixture windows changed")
            samples.append(trial(read, command, reverse))
        print("Reversals" if reverse else "Swaps", len(samples), "exact landings")
        for label, values in zip(("start ms", "settle ms", "bounds changes", "max gap ms"),
                                 zip(*samples)):
            p95 = sorted(values)[math.ceil(.95 * len(values)) - 1]
            print(f"  {label:16} median {median(values):6.1f}   p95 {p95:6.1f}")
    for app in query("metrics").get("interactive_frames", []):
        if app["pid"] == fixture.pid:
            print("Fixture lifetime metrics", json.dumps(app["frames"]))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("index", type=int, help="Zero-based empty workspace index")
    parser.add_argument("--count", type=int, default=20, help="Trials per scenario")
    args = parser.parse_args()
    if args.count < 1:
        parser.error("count must be positive")
    with tempfile.TemporaryDirectory() as directory:
        binary = build_fixture(directory)
        spaces = query("workspaces")
        original = focused(spaces)["index"]
        target = next((s for s in spaces if s["index"] == args.index), None)
        if not target or target["is_active"] or target["window_count"] or target["windows"]:
            parser.error("Choose an empty, inactive workspace")
        try:
            if switch(args.index)["window_count"]:
                raise RuntimeError("Test workspace is occupied")
            with sp.Popen([binary]) as fixture:
                try:
                    benchmark(args.index, fixture, args.count)
                finally:
                    fixture.terminate()
                    try:
                        fixture.wait(timeout=2)
                    except sp.TimeoutExpired:
                        fixture.kill()
        finally:
            if focused(query("workspaces"))["index"] == args.index:
                switch(original)


if __name__ == "__main__":
    signal.signal(signal.SIGTERM, signal.default_int_handler)
    main()
