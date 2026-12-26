"""Measure two real CLI workflows, using only generated notes on macOS."""
import json
import math
from pathlib import Path
import platform
import re
import statistics
import subprocess
import sys
import tempfile
import time


def measure(exe, root, count):
    queries = [f"needle{(i * 47) % count:04}" for i in range(33)]
    args = [str(exe), "--vault", str(root), "--json"]
    payload = ("\n".join(queries) + "\n").encode()

    def verify(data, q):
        hit = json.loads(data)["results"][0]
        if (hit["path"], hit["line"]) != (q + ".md", 3):
            raise ValueError("Unexpected citation")

    def timed(fn):
        start = time.perf_counter_ns()
        value = fn()
        return value, (time.perf_counter_ns() - start) / 1e6

    def summary(values):
        return {"median_ms": round(statistics.median(values), 3),
                "p95_ms": round(sorted(values)[math.ceil(len(values)*0.95)-1], 3)}

    single, batch = [], []
    for q in queries:
        data, ms = timed(lambda: subprocess.check_output(args + ["find", q]))
        verify(data, q)
        single.append(ms)
    with subprocess.Popen(args + ["find-batch"], stdin=subprocess.PIPE,
                          stdout=subprocess.PIPE) as proc:
        def ask():
            proc.stdin.write((q + "\n").encode())
            proc.stdin.flush()
            return proc.stdout.readline()
        for q in queries:
            data, ms = timed(ask)
            verify(data, q)
            batch.append(ms)
        proc.stdin.close()
        if proc.wait(timeout=30):
            raise RuntimeError("batch failed")
    run = subprocess.run(["/usr/bin/time", "-l"] + args + ["find-batch"],
                         input=payload, capture_output=True, check=True)
    lines = run.stdout.splitlines()
    if len(lines) != len(queries):
        raise ValueError("unexpected batch length")
    for line, q in zip(lines, queries):
        verify(line, q)
    rss = re.search(rb"(\d+)\s+maximum resident set size", run.stderr)
    if not rss:
        raise RuntimeError("Missing macOS time -l RSS")
    return {"notes": count, "queries_per_mode": len(queries)-1,
            "fresh_process": summary(single[1:]), "warm_batch": summary(batch[1:]),
            "batch_peak_rss_bytes": int(rss[1])}


def main():
    if platform.system() != "Darwin":
        sys.exit("Requires macOS time -l")
    exe = Path(sys.argv[1] if len(sys.argv) > 1 else "target/release/brain").resolve(strict=True)
    print(json.dumps({"architecture": platform.machine(), "binary_bytes": exe.stat().st_size}))
    with tempfile.TemporaryDirectory() as directory:
        root = Path(directory).resolve()
        for i in range(1024):
            (root / f"needle{i:04}.md").write_text(
                f"# Entry {i}\n\nEvidence: needle{i:04}.\n" + "Local Markdown. "*12,
                encoding="utf-8")
            if i+1 in (256, 1024):
                print(json.dumps(measure(exe, root, i+1)))


if __name__ == "__main__":
    main()
