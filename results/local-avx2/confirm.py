import csv
import os
import random
import subprocess
import sys
import time
from pathlib import Path

base, current, media, output, cpu = sys.argv[1:6]
threads = sys.argv[6] if len(sys.argv) > 6 else "1"
os.sched_setaffinity(0, {int(c) for c in cpu.split(",")})
rng = random.Random(43003)
options = {
    "auto": ["-f", "auto"],
    "rgba": ["-f", "rgba"],
    **{f: ["-f", f] for f in ("rgb", "rgbA", "rgbA4444", "yuv420p", "yuva420p")},
    "point": ["-f", "rgba", "--uvmode", "0"],
    "Lanczos-5": ["-f", "rgba", "--uvmode", "3"],
    "scale": ["-f", "rgba", "--scale", "512x384"],
}
cases = [
    ("lossy.webp", "auto"),
    ("lossy.webp", "rgba"),
    ("a_lossy.webp", "point"),
    ("huffman_simple_single.webp", "auto"),
    ("damaged/missing-alpha-flag.webp", "scale"),
    ("damaged/vp8-1106e5ea9977c4e83826977b05a664ba311fd396.webp", "Lanczos-5"),
    ("anim_rgb.webp", "auto"),
    ("scalar-partial-anim.webp", "auto"),
    ("edge_frames.webp", "scale"),
    ("sweep/gradient.webp", "scale"),
    ("sweep/gradient.webp", "rgbA"),
    ("sweep/gradient.webp", "rgbA4444"),
    ("lossy.webp", "rgb"),
    ("anim_rgb.webp", "rgbA4444"),
    ("lossless.webp", "yuv420p"),
    ("sweep/gradient.webp", "yuva420p"),
    ("anim_rgb.webp", "yuv420p"),
]
if threads == "4":
    cases = [
        ("a_lossy.webp", "auto"),
        ("damaged/vp8-45c6d1e69830bad6ca4e19014559805c7309a07a.webp", "auto"),
        ("lossy.webp", "rgba"),
        ("a_lossy.webp", "rgba"),
        ("anim_rgb.webp", "auto"),
        ("scalar-partial-anim.webp", "auto"),
    ]


def measure(exe, path, fmt, repeats):
    start = time.perf_counter_ns()
    subprocess.run(
        [
            exe,
            "--cpumask",
            "avx2",
            "--threads",
            threads,
            *options[fmt],
            "--repeat",
            str(repeats),
            path,
            "/dev/null",
        ],
        check=True,
        stdout=subprocess.DEVNULL,
        stderr=subprocess.DEVNULL,
    )
    return (time.perf_counter_ns() - start) / 1e6


with open(output, "w") as f:
    w = csv.writer(f)
    w.writerow(
        ["media", "format", "repeats", "trial", "order", "assembly_ms", "current_ms"]
    )
    for name, fmt in cases:
        path = Path(media) / name
        repeats = 1
        while (ms := measure(base, path, fmt, repeats)) < 80 and repeats < 131072:
            repeats = min(131072, max(repeats + 1, int(repeats * min(25, 100 / ms))))
        measure(current, path, fmt, repeats)
        orders = [(0, 1), (1, 0)] * 10
        rng.shuffle(orders)
        for trial, order in enumerate(orders):
            times = [0.0, 0.0]
            for idx in order:
                times[idx] = measure((base, current)[idx], path, fmt, repeats)
            w.writerow([name, fmt, repeats, trial, "".join(map(str, order)), *times])
        f.flush()
