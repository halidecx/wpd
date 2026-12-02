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
head = sys.argv[2]
colors = {"previous": "#a64f35", "current": "#126e70"}
groups = defaultdict(list)
for suite in ("default", "options", "packed", "formats"):
    with (root / f"{suite}-samples.csv").open() as f:
        for row in csv.DictReader(f):
            groups[row["media"], row["format"]].append(row)
summary = []
for (media, fmt), rows in groups.items():
    assert len(rows) == (12 if fmt in ("auto", "rgba") else 6)
    result = {"media": media, "format": fmt, "paired_trials": len(rows)}
    for build in ("assembly", "previous", "current"):
        result[f"{build}_ms"] = st.median(
            float(r[f"{build}_ms"]) / int(r["repeats"]) for r in rows
        )
    for build in colors:
        ratios = [float(r[f"{build}_ms"]) / float(r["assembly_ms"]) for r in rows]
        q1, med, q3 = st.quantiles(ratios, n=4, method="inclusive")
        result.update({f"{build}_ratio": med, f"{build}_q1": q1, f"{build}_q3": q3})
    result["current_over_previous"] = st.median(
        float(r["current_ms"]) / float(r["previous_ms"]) for r in rows
    )
    summary.append(result)
assert len(summary) == 65 * 21
with (root / "summary.csv").open("w") as f:
    w = csv.DictWriter(f, fieldnames=list(summary[0]))
    w.writeheader()
    w.writerows(summary)
plt.rcParams.update(
    {
        "font.family": "DejaVu Sans",
        "font.size": 9,
        "axes.spines.top": False,
        "axes.spines.right": False,
        "axes.spines.left": False,
        "axes.spines.bottom": False,
        "svg.fonttype": "none",
    }
)
foot = f"Intel Core i7-13700K · AVX2 · 1 thread · Rust 1.100.1 · assembly 6fa9de2 · previous e82259d · tuned {head}"


def save(fig, name):
    for ext in ("png", "svg"):
        fig.savefig(root / f"{name}.{ext}", dpi=155, facecolor="white")
    plt.close(fig)


def time_percent(v, _):
    return f"{v:+.0f}%" if v else "0%"


fig, axs = plt.subplots(1, 2, sharey=True, figsize=(10, 4.9))
fig.subplots_adjust(left=0.085, right=0.97, top=0.74, bottom=0.19, wspace=0.12)
fig.text(
    0.045,
    0.918,
    "AVX2 decode time against handwritten assembly",
    fontsize=16,
    weight="bold",
    color="#172f36",
)
fig.text(
    0.045,
    0.855,
    "Each curve ranks the 65 decodable files. Lower is faster. The dashed line marks assembly parity.",
    color="#40565b",
)
for ax, fmt, title in zip(axs, ("auto", "rgba"), ("Automatic output", "RGBA output")):
    rows = [r for r in summary if r["format"] == fmt]
    for build, label in (("previous", "Previous PR"), ("current", "Tuned PR")):
        values = sorted((r[f"{build}_ratio"] - 1) * 100 for r in rows)
        ax.plot(
            [100 * i / (len(values) - 1) for i in range(len(values))],
            values,
            marker=".",
            ms=3,
            lw=1.7,
            color=colors[build],
            label=label,
        )
    ax.axhline(0, ls="--", color="#526468", lw=0.9)
    ax.set_title(title, loc="left", fontsize=11, weight="bold")
    ax.set_xlabel("File percentile")
    ax.grid(axis="y", alpha=0.14)
    ax.yaxis.set_major_formatter(FuncFormatter(time_percent))
axs[0].set_ylabel("Change in elapsed time")
axs[-1].legend(loc="lower right", frameon=False)
fig.text(0.045, 0.045, foot, fontsize=8, color="#40565b")
save(fig, "decode-time")


def draw_modes(formats, title, name):
    fig, ax = plt.subplots(
        figsize=(9.5, 4.7 if len(formats) <= 6 else (5.8 if len(formats) <= 9 else 8.4))
    )
    fig.subplots_adjust(left=0.18, right=0.955, top=0.78, bottom=0.18)
    fig.text(
        0.045,
        0.92,
        title,
        fontsize=16,
        weight="bold",
        color="#172f36",
    )
    fig.text(
        0.045,
        0.855,
        "Each dot is one file on the tuned PR. The bar spans the middle half of files. The tick marks the median.",
        color="#40565b",
    )
    for i, (fmt, _) in enumerate(formats):
        values = [100 * (r["current_ratio"] - 1) for r in summary if r["format"] == fmt]
        q1, m, q3 = st.quantiles(values, n=4, method="inclusive")
        y = len(formats) - 1 - i
        ax.scatter(values, [y] * len(values), s=12, alpha=0.32, color="#47747b")
        ax.plot([q1, q3], [y, y], linewidth=4, color=colors["current"])
        ax.scatter([m], [y], marker="|", s=125, lw=2, color="#162d31", zorder=3)
    ax.set_yticks(range(len(formats) - 1, -1, -1), [label for _, label in formats])
    ax.axvline(0, ls="--", color="#526468", lw=0.9)
    ax.xaxis.set_major_formatter(FuncFormatter(time_percent))
    ax.grid(axis="x", alpha=0.14)
    ax.set_xlabel("Change in elapsed time relative to assembly")
    fig.text(0.045, 0.045, foot, fontsize=8, color="#40565b")
    save(fig, name)


standard = [
    ("auto", "Automatic"),
    ("rgba", "RGBA / bilinear"),
    ("point", "Point sample"),
    ("three-tap", "Three-tap"),
    ("Lanczos-5", "Lanczos-5"),
    ("scale", "Scale to 512 × 384"),
]
packed = [
    ("rgb", "RGB"),
    ("bgr", "BGR"),
    ("rgbA", "Premultiplied RGBA"),
    ("Argb", "Premultiplied ARGB"),
    ("rgbA4444", "Premultiplied RGBA4444"),
    ("bgrA4444", "Premultiplied BGRA4444"),
]
draw_modes(standard, "Local timings by output configuration", "output-options")
draw_modes(packed, "Packed and premultiplied output", "packed-outputs")
extra = [
    (f, f)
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
]
draw_modes(extra, "Planar and remaining packed formats", "additional-outputs")
labels = [
    ("auto", "Automatic"),
    ("argb", "ARGB"),
    ("rgba", "RGBA"),
    ("bgra", "BGRA"),
    ("rgb", "RGB"),
    ("bgr", "BGR"),
    ("Argb", "Premul. ARGB"),
    ("rgbA", "Premul. RGBA"),
    ("bgrA", "Premul. BGRA"),
    ("rgb565", "RGB565"),
    ("bgr565", "BGR565"),
    ("rgba4444", "RGBA4444"),
    ("bgra4444", "BGRA4444"),
    ("rgbA4444", "Premul. RGBA4444"),
    ("bgrA4444", "Premul. BGRA4444"),
    ("yuv420p", "YUV420"),
    ("yuva420p", "YUVA420"),
]
draw_modes(labels, "Decode time across all 17 output formats", "all-formats")
for fmt, _ in standard + packed + extra:
    rr = [r for r in summary if r["format"] == fmt]
    worst = max(rr, key=lambda r: r["current_ratio"])
    print(
        fmt,
        *(
            round(st.median(r[k] for r in rr), 5)
            for k in ("previous_ratio", "current_ratio", "current_over_previous")
        ),
        worst["media"],
        round(worst["current_ratio"], 4),
    )
