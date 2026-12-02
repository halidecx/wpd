import csv
import statistics as st
import sys
from collections import defaultdict
from pathlib import Path

import matplotlib

matplotlib.use("Agg")
import matplotlib.pyplot as plt
from matplotlib.ticker import FuncFormatter

root = Path(sys.argv[1])
for name in ("four-thread", "confirmation-four", "confirmation"):
    groups = defaultdict(list)
    with (root / f"{name}-samples.csv").open() as f:
        for r in csv.DictReader(f):
            groups[(r["media"], r["format"])].append(r)
    result = []
    for (media, fmt), group in groups.items():
        assert len(group) == (12 if name == "four-thread" else 20)
        row = {"media": media, "format": fmt, "trials": len(group)}
        for variant in ("assembly", "current"):
            row[variant + "_ms"] = st.median(
                float(x[variant + "_ms"]) / int(x["repeats"]) for x in group
            )
        ratios = [float(x["current_ms"]) / float(x["assembly_ms"]) for x in group]
        row["q1"], row["median_ratio"], row["q3"] = st.quantiles(
            ratios, n=4, method="inclusive"
        )
        result.append(row)
    assert (
        len(result)
        == {"four-thread": 130, "confirmation": 17, "confirmation-four": 6}[name]
    )
    with (root / f"{name}-summary.csv").open("w") as f:
        w = csv.DictWriter(f, fieldnames=list(result[0]))
        w.writeheader()
        w.writerows(result)
    if name == "four-thread":
        for fmt in ("auto", "rgba"):
            rr = [r["median_ratio"] for r in result if r["format"] == fmt]
            print("four threads", fmt, st.median(rr), max(rr))
    elif name == "confirmation":
        names = {
            "lossless.webp": "Lossless still",
            "anim_rgb.webp": "Lossless animation",
            "scalar-partial-anim.webp": "Partial-alpha animation",
            "damaged/missing-alpha-flag.webp": "Missing alpha flag",
            "damaged/vp8-1106e5ea9977c4e83826977b05a664ba311fd396.webp": "Damaged VP8 (1106e5e)",
            "sweep/gradient.webp": "Gradient",
            "edge_frames.webp": "Edge frames",
            "huffman_simple_single.webp": "Single Huffman symbol",
            "lossy.webp": "Lossy still",
            "a_lossy.webp": "Lossy still with alpha",
        }
        modes = {
            "scale": "512 × 384",
            "auto": "automatic",
            "point": "point",
            "rgba": "RGBA",
            **{f: f for f in ("rgb", "rgbA", "rgbA4444", "yuv420p", "yuva420p")},
            "Lanczos-5": "Lanczos-5",
        }
        fig, ax = plt.subplots(figsize=(9.3, 7.6))
        fig.subplots_adjust(left=0.34, right=0.96, top=0.77, bottom=0.17)
        fig.text(
            0.045,
            0.926,
            "Selected files in a longer paired run",
            fontsize=17,
            weight="bold",
            color="#172f36",
        )
        fig.text(
            0.045,
            0.864,
            "20 pairs per case. Points mark medians. Lines span the middle half of the paired measurements.",
            fontsize=9,
            color="#40565b",
        )
        labels = []
        for i, r in enumerate(result):
            y = len(result) - 1 - i
            labels.append(names[r["media"]] + " · " + modes[r["format"]])
            q, m, u = [100 * (r[k] - 1) for k in ("q1", "median_ratio", "q3")]
            ax.plot([q, u], [y, y], lw=3, color="#6e9296")
            ax.scatter(
                [m], [y], s=27, color=("#11696c" if m < 0 else "#a04f37"), zorder=3
            )
            print(
                "confirmation",
                r["media"],
                r["format"],
                f"{m:+.2f}%",
                r["assembly_ms"],
                r["current_ms"],
            )
        ax.set_yticks(range(len(result) - 1, -1, -1), labels, fontsize=9)
        ax.set_xlabel(
            "Change in elapsed time relative to handwritten assembly", fontsize=9
        )
        ax.xaxis.set_major_formatter(
            FuncFormatter(lambda x, p: f"{x:+.0f}%" if x else "0%")
        )
        ax.axvline(0, color="#4f6569", ls="--", lw=0.9)
        ax.grid(axis="x", alpha=0.14)
        for spine in ax.spines.values():
            spine.set_visible(False)
        fig.text(
            0.045,
            0.04,
            "Intel Core i7-13700K · AVX2 · 1 thread · lower is faster",
            fontsize=8,
            color="#40565b",
        )
        for ext in ("png", "svg"):
            fig.savefig(root / f"confirmation.{ext}", dpi=155, facecolor="white")
        plt.close(fig)
