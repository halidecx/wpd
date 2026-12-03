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
foot = "Core i7-13700K   ·   AVX2   ·   Rust 1.100.1   ·   Assembly 6fa9de2   ·   PR 402f465"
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

suites={name:summarize(name) for name in ("default","four","focused","four-focused","options","packed","formats")}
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
ax.invert_yaxis();ax.set_xlim(min(-39,min(r["q1"] for r in rows)-6),max(8,max(r["q3"] for r in rows)+6));ax.set_xlabel("Paired change in elapsed time")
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

fig, ax = plt.subplots(figsize=(10.5,4.5))
fig.subplots_adjust(left=.31, right=.94, top=.74, bottom=.21)
fig.text(.04,.91,"Four-thread confirmation",weight="bold",fontsize=18,color=ink)
fig.text(.04,.82,"Medians and middle 50% of 20 paired trials on four pinned cores. Left of zero is faster.",color=ink)
rows = suites["four-focused"]
labels = [("damaged VP8 (45c6d1e6)" if r["media"].startswith("damaged/") else r["media"])
          + " · " + ("automatic" if r["format"]=="auto" else "RGBA") for r in rows]
setup(ax)
for i,r in enumerate(rows):
    x = r["change"]
    ax.errorbar(x,i,xerr=[[x-r["q1"]],[r["q3"]-x]],fmt="o",ms=5,
                color=gold if x>0 else teal,elinewidth=1.6,capsize=3)
ax.set_yticks(range(len(rows)),labels);ax.invert_yaxis()
ax.set_xlabel("Paired change in elapsed time")
fig.text(.04,.045,foot+"   ·   4 threads",fontsize=8,color="#4b6071")
save(fig,"four-threads")

with (root/"earlier-confirmations.csv").open() as fp:
    sequence = {(r["commit"],r["media"],r["format"]):float(r["change"]) for r in csv.DictReader(fp)}
for r in focus:
    sequence["402f465",r["media"],r["format"]] = r["change"]
commits = ["e9ced5b","7b759f5","402f465"]
fig, axes = plt.subplots(1,2,figsize=(10.7,4.6))
fig.subplots_adjust(left=.08, right=.98, top=.71, bottom=.19, wspace=.24)
fig.text(.035,.92,"End-to-end performance through tuning",weight="bold",fontsize=19,color=ink)
fig.text(.035,.84,"Each point compares that commit with assembly in 20 paired trials. Below zero is faster.",color=ink)
panels = [[("lossy.webp","rgba","Lossy still · RGBA"),("a_lossy.webp","point","Lossy alpha still · point")],
          [("sweep/gradient.webp","yuva420p","Gradient · YUVA420"),("sweep/gradient.webp","scale","Gradient · resized RGBA")]]
for ax, cases in zip(axes, panels):
    ax.axhline(0,ls="--",color="#526579",lw=1)
    for (media,fmt,label),c in zip(cases,[ink,teal]):
        ax.plot(range(3),[sequence[sha,media,fmt] for sha in commits],"o-",label=label,color=c,ms=5)
    ax.set_xlim(-.14,2.14);ax.set_xticks(range(3),commits)
    ax.yaxis.set_major_formatter(percent);ax.grid(axis="y",alpha=.17)
    ax.tick_params(length=0);ax.legend(frameon=False,loc="upper center",bbox_to_anchor=(.5,1.20),ncols=1,fontsize=8)
    ax.set_xlabel("PR commit")
axes[0].set_ylabel("Change in decode time")
fig.text(.035,.04,"Core i7-13700K   ·   AVX2   ·   Rust 1.100.1   ·   Assembly 6fa9de2   ·   1 thread",fontsize=8,color="#4b6071")
save(fig,"tuning")

observations=defaultdict(list)
with (root/"outliers.csv").open() as source:
    for r in csv.DictReader(source):
        observations[r["suite"],r["media"],r["format"],r["threads"]].append(
            100*(float(r["current_ms"])/float(r["assembly_ms"])-1))
rows=[]
for (suite,media,fmt,threads),samples in observations.items():
    broad=next(r["change"] for r in suites[suite] if (r["media"],r["format"])==(media,fmt))
    name=media.replace("damaged/vp8-","damaged VP8 ").replace(".webp","")
    if name.startswith("damaged VP8 "):
        name=name[:20]
    rows.append((median(samples),broad,f"{name} · {fmt} · {threads}T"))
rows.sort(reverse=True)
fig,ax=plt.subplots(figsize=(10,5.3));fig.subplots_adjust(left=.42,right=.95,top=.72,bottom=.16)
fig.text(.04,.92,"Retesting the slowest configurations",weight="bold",fontsize=18,color=ink)
fig.text(.04,.84,"The two largest increases in each broad suite were repeated in 20 paired trials. Left of zero is faster.",color=ink)
setup(ax)
for i,(confirmed,broad,label) in enumerate(rows):
    ax.plot([broad,confirmed],[i,i],color="#b7c5cd",lw=1.4,zorder=1)
    ax.scatter(broad,i,marker="o",s=30,facecolor="white",edgecolor=ink,zorder=2,label="Broad sweep" if i==0 else None)
    ax.scatter(confirmed,i,marker="D",s=28,color=gold,zorder=3,label="Confirmation" if i==0 else None)
ax.set_yticks(range(len(rows)),[r[2] for r in rows]);ax.invert_yaxis()
ax.set_xlabel("Paired change in elapsed time")
ax.legend(loc="upper left",bbox_to_anchor=(0,1.20),ncols=2,frameon=False,fontsize=9)
fig.text(.04,.045,foot,fontsize=8,color="#4b6071")
save(fig,"outliers")
