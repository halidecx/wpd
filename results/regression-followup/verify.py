import csv
import os
import pathlib
import subprocess as sp
import sys

root = pathlib.Path(sys.argv[3])
threads = sys.argv[5] if len(sys.argv) > 5 else "1"
binaries = sys.argv[1:3]
formats = [
    "auto",
    "yuv420p",
    "yuva420p",
    "argb",
    "rgba",
    "bgra",
    "rgb",
    "bgr",
    "Argb",
    "rgbA",
    "bgrA",
    "rgb565",
    "rgba4444",
    "rgbA4444",
    "bgr565",
    "bgra4444",
    "bgrA4444",
]
configs = [["-f", f] for f in formats]
configs.extend([["-f", "rgba", "--uvmode", str(k)] for k in (0, 2, 3)])
configs.extend(
    [
        ["-f", "rgba", "--scale", "73x37"],
        ["-f", "rgba", "--scale", "512x384"],
        ["-f", "argb", "--stream", "1021"],
    ]
)


def run(binary, media, args, mask, thread_count):
    return sp.run(
        [
            *emulator,
            binary,
            "--threads",
            thread_count,
            "--muxer",
            "md5",
            *(("--cpumask", mask) if mask else ()),
            *args,
            media,
            "-",
        ],
        check=False,
        capture_output=True,
    )


emulator = []
masks = ("none", "sse2", "avx2") if threads == "1" else ("avx2",)
if threads == "scale-formats":
    masks = ("avx2",)
    configs = [
        ["-f", fmt, "--scale", size]
        for size in ("19x13", "512x384")
        for fmt in formats
    ]
    threads = "1"

if threads == "masks":
    masks = tuple(str(i) for i in range(32))
    configs = [["-f", f] for f in ("auto", "rgba")]
    threads = "1"

if threads == "aarch64":
    emulator = [os.environ.get("QEMU_AARCH64", "qemu-aarch64")]
    masks = ("neon",)
    threads = "1"

with open(sys.argv[4], "w") as out:
    writer = csv.writer(out)
    writer.writerow(
        ["media", "config", "mask", "baseline_status", "candidate_status", "match"]
    )
    for media in sorted(root.rglob("*.webp")):
        for args in configs:
            for mask in masks:
                baseline = run(binaries[0], media, args, mask, "1")
                cand = run(binaries[1], media, args, mask, threads)
                ok = (
                    baseline.returncode == cand.returncode
                    and baseline.stdout == cand.stdout
                    and (
                        not cand.returncode
                        or baseline.stderr.splitlines()[1:]
                        == cand.stderr.splitlines()[1:]
                    )
                )
                writer.writerow(
                    [
                        media.relative_to(root),
                        " ".join(args),
                        mask,
                        baseline.returncode,
                        cand.returncode,
                        ok,
                    ]
                )
                if not ok:
                    print(media, args, mask, baseline, cand, flush=True)
        out.flush()

with open(sys.argv[4]) as results:
    assert all(row["match"] == "True" for row in csv.DictReader(results))
