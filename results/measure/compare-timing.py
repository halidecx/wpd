import csv
import os
import pathlib
import random
import subprocess
import sys
import time

baseline, candidate, corpus, output, cpu = sys.argv[1:]
baseline = pathlib.Path(baseline).resolve()
candidate = pathlib.Path(candidate).resolve()
root = pathlib.Path(corpus)
os.sched_setaffinity(0, {int(cpu)})
rng = random.Random(714)


def bench(exe, f, n, fmt):
    start = time.perf_counter_ns()
    cp = subprocess.run(
        [exe, "--threads", "1", "-f", fmt, "--repeat", str(n), f, "/dev/null"],
        check=False,
        stdout=subprocess.DEVNULL,
        stderr=subprocess.DEVNULL,
    )
    return cp.returncode, (time.perf_counter_ns() - start) / 1e6


with open(output, "w") as fp:
    out = csv.writer(fp)
    out.writerow(["media", "format", "repeat", "round", "baseline_ms", "candidate_ms"])
    for f in sorted(root.rglob("*.webp")):
        for fmt in ["auto", "rgba"]:
            rc, t = bench(baseline, f, 1, fmt)
            if rc:
                continue
            n = 1
            while t < 16 and n < 2048:
                n = min(2048, max(n + 1, int(n * max(1.5, min(16, 20 / t)))))
                rc, t = bench(baseline, f, n, fmt)
            bench(candidate, f, n, fmt)
            for i in range(11):
                order = [baseline, candidate]
                if rng.randrange(2):
                    order.reverse()
                results = {exe: bench(exe, f, n, fmt) for exe in order}
                if any(rc != 0 for rc, _ in results.values()):
                    raise RuntimeError(f)
                out.writerow(
                    [
                        f.relative_to(root),
                        fmt,
                        n,
                        i,
                        results[baseline][1],
                        results[candidate][1],
                    ]
                )
            fp.flush()
