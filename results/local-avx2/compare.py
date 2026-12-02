import csv
import itertools
import os
import random
import subprocess
import sys
import time
from pathlib import Path

base, prior, current, media, output, cpu, suite = sys.argv[1:]
bins = [Path(exe).resolve() for exe in (base, prior, current)]
root = Path(media)
os.sched_setaffinity(0, {int(c) for c in cpu.split(",")})
threads = "4" if suite == "four-threads" else "1"
rng = random.Random(43002)
formats = {"auto": ["-f", "auto"], "rgba": ["-f", "rgba"]}
if suite == "options":
    formats = {
        "point": ["-f", "rgba", "--uvmode", "0"],
        "three-tap": ["-f", "rgba", "--uvmode", "2"],
        "Lanczos-5": ["-f", "rgba", "--uvmode", "3"],
        "scale": ["-f", "rgba", "--scale", "512x384"],
    }


if suite == "packed":
    formats = {
        f: ["-f", f] for f in ("rgb", "bgr", "rgbA", "Argb", "rgbA4444", "bgrA4444")
    }


if suite == "formats":
    formats = {
        f: ["-f", f]
        for f in (
            "argb",
            "bgra",
            "bgrA",
            "rgb565",
            "rgba4444",
            "bgr565",
            "bgra4444",
            "yuv420p",
            "yuva420p",
        )
    }


def measure(exe, path, args, count):
    start = time.perf_counter_ns()
    result = subprocess.run(
        [
            exe,
            "--cpumask",
            "avx2",
            "--threads",
            threads,
            *args,
            "--repeat",
            str(count),
            path,
            "/dev/null",
        ],
        check=False,
        stdout=subprocess.DEVNULL,
        stderr=subprocess.DEVNULL,
    )
    return result.returncode, (time.perf_counter_ns() - start) / 1e6


with open(output, "w") as f:
    writer = csv.writer(f)
    writer.writerow(
        [
            "media",
            "format",
            "repeats",
            "trial",
            "order",
            "assembly_ms",
            "previous_ms",
            "current_ms",
        ]
    )
    for path in sorted(root.rglob("*.webp")):
        for name, args in formats.items():
            rc, ms = measure(bins[0], path, args, 1)
            if rc:
                continue
            count = 1
            while ms < 25 and count < 65536:
                count = min(65536, max(count + 1, int(count * min(24, 35 / ms))))
                rc, ms = measure(bins[0], path, args, count)
                assert rc == 0
            for exe in bins[1:]:
                assert measure(exe, path, args, count)[0] == 0
            orders = list(itertools.permutations(range(3))) * (
                1 if suite in ("options", "packed", "formats") else 2
            )
            rng.shuffle(orders)
            for trial, order in enumerate(orders):
                sample = [0.0] * 3
                for i in order:
                    rc, sample[i] = measure(bins[i], path, args, count)
                    if rc:
                        raise RuntimeError(f"{path} {name} {bins[i]} exited {rc}")
                writer.writerow(
                    [
                        path.relative_to(root),
                        name,
                        count,
                        trial,
                        "".join(map(str, order)),
                        *sample,
                    ]
                )
            f.flush()
