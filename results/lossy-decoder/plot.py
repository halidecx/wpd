"""Regenerate the figures and per-file timing summaries next to this script."""
import csv
from collections import defaultdict
from pathlib import Path
from statistics import median, quantiles

import matplotlib
matplotlib.use("Agg")
import matplotlib.pyplot as plt
from matplotlib.ticker import FuncFormatter

root = Path(__file__).resolve().parent
plt.rcParams.update({"font.family": "DejaVu Sans", "font.size": 10,
                     "axes.spines.right": False, "axes.spines.top": False,
                     "axes.spines.left": False, "axes.spines.bottom": False,
                     "svg.fonttype": "none"})
ink, teal, gold = "#15314a", "#117568", "#ba6a22"
foot = "Core i7-13700K   ·   AVX2   ·   Rust 1.100.1   ·   Assembly 6fa9de2   ·   PR 7b759f5"
percent = FuncFormatter(lambda x, _: f"{x:+.0f}%" if x else "0%")

def save(fig, name):
    for ext in ("png", "svg"):
        fig.savefig(root / f"{name}.{ext}", dpi=165, facecolor="white")
    plt.close(fig)

def summarize(name):
    groups = defaultdict(list)
    with (root/f"{name}.csv").open() as source:
        for row in csv.DictReader(source):
            groups[row["media"],row["format"]].append(row)
    result = []
    for (media, fmt), rows in groups.items():
        raw = [100*(float(r["current_ms"])/float(r["assembly_ms"])-1) for r in rows]
        q1, _, q3 = quantiles(raw, n=4, method="inclusive")
        result.append(dict(media=media, format=fmt, trials=len(rows),
                           assembly_ms=median(float(r["assembly_ms"])/int(r["repeats"]) for r in rows),
                           head_ms=median(float(r["current_ms"])/int(r["repeats"]) for r in rows),
                           change=median(raw), q1=q1, q3=q3))
    with (root/f"{name}-summary.csv").open("w") as out:
        w=csv.DictWriter(out,fieldnames=result[0]); w.writeheader(); w.writerows(result)
    return result

suites={name:summarize(name) for name in ("default","four","focused","options","packed","formats")}
def setup(ax):
    ax.set_axisbelow(True)
    ax.grid(axis="x",alpha=.15)
    ax.axvline(0, color="#526579", linestyle="--", lw=1)
    ax.xaxis.set_major_formatter(percent)
    ax.tick_params(length=0, pad=5, colors=ink)

focus=suites["focused"]
names=["lossy.webp","a_lossy.webp","simplelf-lossy.webp","anim_yuv.webp","anim_yuva.webp","a_lossy_cached.webp","a_lossy_gradient.webp"]
fig,ax=plt.subplots(figsize=(10,5.9))
fig.subplots_adjust(left=.24,right=.97,top=.78,bottom=.18)
fig.text(.04,.93,"Lossy WebP decode time",weight="bold",fontsize=19,color=ink)
fig.text(.04,.866,"Change from handwritten assembly. Left of zero is faster. Whiskers span the middle 50% of 20 paired trials.",color=ink)
setup(ax)
for fmt,label,dy,color in [("auto","Automatic",-.20,teal),("rgba","RGBA bilinear",0,ink),("point","RGBA point",.20,gold)]:
    rows=[next(r for r in focus if r["media"]==n and r["format"]==fmt) for n in names]
    xs=[r["change"] for r in rows]
    ax.errorbar(xs,[i+dy for i in range(len(xs))],xerr=[[x-r["q1"] for x,r in zip(xs,rows)],[r["q3"]-x for x,r in zip(xs,rows)]],
                label=label,fmt="o",ms=5,color=color,elinewidth=1.6,capsize=3)
ax.set_yticks(range(len(names)),names);ax.invert_yaxis()
ax.legend(ncols=3,loc="upper left",bbox_to_anchor=(0,1.16),frameon=False,fontsize=9)
ax.set_xlabel("Paired change in elapsed time")
fig.text(.04,.045,foot+"   ·   1 thread",fontsize=8,color="#4b6071")
save(fig,"lossy")

fig,axes=plt.subplots(1,2,figsize=(11,5),sharey=True)
fig.subplots_adjust(left=.08,right=.97,top=.74,bottom=.19,wspace=.15)
fig.text(.04,.92,"Decode time across the full corpus",weight="bold",fontsize=19,color=ink)
fig.text(.04,.847,"Each dot is one file’s median of 12 paired trials. The 65 decodable files are ranked independently for each output.",color=ink)
for ax,suite,label in zip(axes,("default","four"),("1 decoder thread","4 decoder threads")):
    ax.axhline(0,ls="--",color="#596b7c",lw=1)
    for fmt,c,title in [("auto",teal,"Automatic"),("rgba",ink,"RGBA bilinear")]:
        v=sorted(r["change"] for r in suites[suite] if r["format"]==fmt)
        ax.plot(range(1,len(v)+1),v,marker=".",ms=4,color=c,alpha=.9,label=title,lw=1.3)
    ax.set_title(label,loc="left",color=ink);ax.set_xlabel("File rank");ax.grid(axis="y",alpha=.17);ax.yaxis.set_major_formatter(percent);ax.tick_params(length=0)
axes[0].set_ylabel("Change from assembly");axes[0].legend(frameon=False,loc="lower right",fontsize=9)
fig.text(.04,.045,foot,fontsize=8,color="#4b6071")
save(fig,"corpus")

fig,ax=plt.subplots(figsize=(10.5,3.65));fig.subplots_adjust(left=.30,right=.94,top=.66,bottom=.25)
fig.text(.04,.90,"Planar output and resizing",weight="bold",fontsize=18,color=ink)
fig.text(.04,.78,"Single-thread confirmation runs on two lossless images. Left of zero is faster.",color=ink)
rows=focus[-3:]; setup(ax)
for i,r in enumerate(rows):
    x=r["change"];ax.barh(i,x,color=gold if x>0 else teal,height=.44)
    ax.text(x+(.7 if x>=0 else -.7),i,f"{x:+.1f}%",ha="left" if x>=0 else "right",va="center",fontsize=10,color=ink)
ax.set_yticks(range(3),["gradient.webp · YUVA420","gradient.webp · 512 × 384 RGBA","lossless.webp · YUV420"])
ax.invert_yaxis();ax.set_xlim(-39,39);ax.set_xlabel("Paired change in elapsed time")
fig.text(.04,.055,foot,fontsize=8,color="#4b6071")
save(fig,"planar")

fig, ax = plt.subplots(figsize=(10, 6.4))
fig.subplots_adjust(left=.20, right=.96, top=.78, bottom=.14)
fig.text(.045, .93, "Decode time by output format", weight="bold", fontsize=19, color=ink)
fig.text(.045, .87, "Single thread, 65 files. Each dot is the median of the per-file changes. Lines span the middle 50% of files.", color=ink)
setup(ax)
formats = ["auto", "rgba", "argb", "bgra", "rgb", "bgr", "rgbA", "Argb", "bgrA", "rgb565",
           "bgr565", "rgba4444", "bgra4444", "rgbA4444", "bgrA4444", "yuv420p", "yuva420p"]
rows = suites["default"] + suites["packed"] + suites["formats"]
for i, label in enumerate(formats):
    values = [r["change"] for r in rows if r["format"] == label]
    assert len(values) == 65, (label, len(values))
    lo, mid, hi = quantiles(values, n=4, method="inclusive")
    ax.plot([lo, hi], [i, i], color=teal, lw=2)
    ax.plot(mid, i, "o", color=ink, ms=4)
ax.set_yticks(range(len(formats)), formats); ax.invert_yaxis()
ax.set_xlabel("Change from handwritten assembly")
fig.text(.045, .045, foot, fontsize=8, color="#4b6071")
save(fig, "formats")
