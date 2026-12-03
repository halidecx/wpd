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
cases = [(name,fmt) for name in ("lossy.webp","a_lossy.webp","simplelf-lossy.webp","anim_yuv.webp","a_lossy_cached.webp","a_lossy_gradient.webp","anim_yuva.webp") for fmt in ("auto","rgba","point")]
options["rgb565"] = ["-f", "rgb565"]
options["bgr565"] = ["-f", "bgr565"]
cases += [("palette4bpp_rgb.webp","rgb565"),("palette4bpp_rgb.webp","bgr565"),("anim_rgb.webp","rgb565")]
cases += [(f"huffman_simple_{kind}.webp","auto") for kind in ("single","duplicate","forms")]
cases += [("sweep/gradient.webp","yuva420p"),("sweep/gradient.webp","scale"),("lossless.webp","yuv420p")]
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
