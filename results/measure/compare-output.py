import csv
import subprocess as sp
import sys
from pathlib import Path

baseline, candidate, corpus, output = sys.argv[1:]
root = Path(corpus)
binaries = [baseline, candidate]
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
configs.extend([["-f", "rgba", "--scale", "73x37"], ["-f", "argb", "--stream", "1021"]])


def run(binary, media, args, mask=None):
    return sp.run(
        [
            binary,
            "--threads",
            "1",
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


mismatches = 0
with open(output, "w") as out:
    writer = csv.writer(out)
    writer.writerow(
        ["media", "config", "mask", "baseline_status", "candidate_status", "match"]
    )
    for media in sorted(root.rglob("*.webp")):
        for args in configs:
            for mask in ("none", "sse2", "avx2"):
                baseline = run(binaries[0], media, args, mask)
                cand = run(binaries[1], media, args, mask)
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
                    mismatches += 1
                    print(media, args, mask, baseline, cand, flush=True)
        out.flush()

sys.exit(1 if mismatches else 0)
