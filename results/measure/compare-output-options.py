import csv
import os
import random
import subprocess as sp
import sys
import time
from pathlib import Path

baseline, candidate, corpus, output, cpu = sys.argv[1:]
bins = [Path(baseline).resolve(), Path(candidate).resolve()]
root = Path(corpus)
os.sched_setaffinity(0, {int(cpu)})
configs = {
    "point": ["--uvmode", "0"],
    "fancy": ["--uvmode", "1"],
    "three-tap": ["--uvmode", "2"],
    "Lanczos-5": ["--uvmode", "3"],
    "scale": ["--scale", "512x384"],
}
rng = random.Random(43)


def measure(exe, path, args, n):
    start = time.perf_counter()
    r = sp.run(
        [
            exe,
            "--threads",
            "1",
            "-f",
            "rgba",
            *args,
            "--repeat",
            str(n),
            path,
            "/dev/null",
        ],
        check=False,
        capture_output=True,
    )
    return r.returncode, (time.perf_counter() - start) * 1000


with open(output, "w") as f:
    w = csv.writer(f)
    w.writerow(["media", "configuration", "repeats", "pair", "assembly_ms", "pr_ms"])
    for path in sorted(root.rglob("*.webp")):
        for name, args in configs.items():
            rc, t = measure(bins[0], path, args, 1)
            if rc:
                continue
            n = max(2, min(2048, int(18 / max(0.02, t))))
            rc, t = measure(bins[0], path, args, n)
            n = max(1, min(2048, round(n * 18 / max(t, 0.02))))
            measure(bins[1], path, args, n)
            for j in range(7):
                order = [0, 1]
                rng.shuffle(order)
                out = {i: measure(bins[i], path, args, n) for i in order}
                assert all(not x[0] for x in out.values()), path
                w.writerow((path.relative_to(root), name, n, j, out[0][1], out[1][1]))
            f.flush()
