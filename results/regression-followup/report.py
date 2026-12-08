"""Summarize paired whole-decoder wall times and plot relative elapsed time."""
import csv
import math
import statistics
from collections import defaultdict
from pathlib import Path

import matplotlib
matplotlib.use("Agg")
import matplotlib.pyplot as plt
from matplotlib.ticker import FuncFormatter

root = Path(__file__).resolve().parent
prior = root.parent / "whole-decoder"
median = statistics.median
suites = ("default", "four", "options", "packed", "formats")


def rows(path):
    with path.open() as file:
        return list(csv.DictReader(file))


def read_pairs(path, default_suite=None):
    grouped = defaultdict(list)
    for r in rows(path):
        suite = r.get("suite") or default_suite
        if suite == "focused":
            suite = next(s for s, fmts in (
                ("default", ("auto","rgba")), ("options", ("point","scale","Lanczos-5")),
                ("packed", ("rgb","rgbA","rgbA4444"))) if r["format"] in fmts) if r["format"] in (
                    "auto","rgba","point","scale","Lanczos-5","rgb","rgbA","rgbA4444") else "formats"
        repeats = int(r["repeats"])
        grouped[suite, r["media"], r["format"]].append(
            (float(r["assembly_ms"])/repeats, float(r["current_ms"])/repeats))
    return dict(grouped)


def change(samples):
    changes = sorted(100*(b/a-1) for a,b in samples)
    n = len(changes)
    # Exact two-sided order-statistic interval for the population median.
    k = 0
    while 2*sum(math.comb(n, j) for j in range(k+1))/2**n <= .05:
        k += 1
    return (median(changes), changes[max(k-1,0)], changes[n-k] if k else changes[-1])


def summary(directory=root):
    data = {}
    for suite in suites:
        data.update(read_pairs(directory/"screen"/(suite+".csv")))
    stages = {k:"screen" for k in data}
    for stage, files in (
            ("confirmation", (directory/"confirm").glob("*.csv")),
            ("focused", [directory/"focused.csv", directory/"four-focused.csv"]),
            ("repeat", (directory/"repeat").glob("*.csv"))):
        for path in files:
            values = read_pairs(path, "four" if path.stem=="four-focused" else "focused")
            for key, samples in values.items():
                if stages[key] == "screen":
                    data[key] = list(samples)
                    stages[key] = stage
                else:
                    data[key].extend(samples)
                    stages[key] += "+" + stage
    with (directory/"summary.csv").open("w") as f:
        w=csv.writer(f)
        w.writerow(("suite","media","format","stage","pairs","baseline_ms","pr_ms","change_pct","lo95","hi95"))
        for k,v in sorted(data.items()):
            w.writerow((*k,stages[k],len(v),*(median(c) for c in zip(*v)),*change(v)))
    return data


def old_outliers():
    old = {}
    for file, suite in (("focused.csv","focused"),("four-focused.csv","four"),("outliers.csv",None)):
        old.update(read_pairs(prior/file, suite))
    return {k:change(v)[0] for k,v in old.items() if change(v)[0]>0}


def save(fig, stem):
    fig.savefig(root/(stem+".png"), dpi=160, bbox_inches="tight", facecolor="white")
    plt.close(fig)


def main():
    data = summary()
    plt.rcParams.update({"font.size":10, "axes.spines.top":False,"axes.spines.right":False,
        "axes.edgecolor":"#a5adb7","xtick.color":"#445363","ytick.color":"#25313b","figure.facecolor":"white"})
    pct=FuncFormatter(lambda x,pos:f"{x:g}%")
    old = old_outliers()
    intermediate = summary(root/"intermediate")
    additional = {k for k,v in intermediate.items() if change(v)[0]>0 and k not in old}
    keys = sorted(old, key=old.get, reverse=True) + sorted(additional)
    for suite,media,fmt in additional:
        old[suite,media,fmt] = next(float(r["change"]) for r in rows(prior/(suite+"-summary.csv")) if r["media"]==media and r["format"]==fmt)

    fig,ax=plt.subplots(figsize=(9,max(4.5,len(keys)*.39+1.4)))
    def label(k):
        s,name,fmt=k
        if name.startswith("damaged/vp8-"): name="VP8 "+name[12:17]
        else: name=name.removesuffix(".webp")
        fmt={"scale":"512×384 RGBA","point":"RGBA point"}.get(fmt,fmt)
        return f"{name} · {fmt}" + (" · 4 threads" if s=="four" else "")
    for i,k in enumerate(keys):
        val,lo,hi=change(data[k])
        ax.plot([old[k],val],[i,i],color="#cbd1d9",lw=2)
        ax.plot(old[k],i,"o",color="#b85831",label="Previous PR" if i==0 else "")
        ax.plot(change(intermediate[k])[0],i,"D",ms=4,color="#677382",label="First fix" if i==0 else "")
        ax.errorbar(val,i,xerr=[[val-lo],[hi-val]],fmt="o",color="#087d75",capsize=3,label="Revised PR (95% interval)" if i==0 else "")
    ax.axvline(0,color="#4a5665",lw=1)
    ax.set_yticks(range(len(keys)),[label(k) for k in keys]);ax.invert_yaxis()
    ax.xaxis.set_major_formatter(pct);ax.set_xlabel("Change in decode time vs. assembly baseline  ·  lower is faster")
    ax.set_title("Previously slower decodes",loc="left",fontsize=15,weight="bold",pad=13)
    ax.legend(loc="lower left",bbox_to_anchor=(0,1.09),ncol=3,frameon=False)
    ax.grid(axis="x",alpha=.16);fig.tight_layout();save(fig,"regressions")

    fig,ax=plt.subplots(figsize=(8.5,5))
    files=["lossy.webp","a_lossy.webp","simplelf-lossy.webp","anim_yuv.webp","a_lossy_cached.webp","a_lossy_gradient.webp","anim_yuva.webp"]
    explicit=read_pairs(root/"focused.csv","focused")
    for j,(fmt,s,color,title) in enumerate([("auto","default","#236786","Automatic"),("rgba","default","#07847b","RGBA"),("point","options","#aa592f","RGBA point")]):
        for i,f in enumerate(files):
            val,lo,hi=change(explicit[s,f,fmt])
            ax.errorbar(val,i+(j-1)*.21,xerr=[[val-lo],[hi-val]],fmt="o",ms=5,color=color,capsize=2,label=title if i==0 else "")
    ax.set_yticks(range(len(files)),[f.removesuffix(".webp") for f in files]);ax.invert_yaxis()
    ax.axvline(0,color="#4a5665",lw=1);ax.xaxis.set_major_formatter(pct)
    ax.set_xlabel("Change in single-thread decode time vs. assembly baseline");ax.grid(axis="x",alpha=.17)
    ax.set_title("Lossy decoding on the Core i7-13700K",loc="left",fontsize=15,weight="bold",pad=10)
    ax.legend(loc="lower left",bbox_to_anchor=(0,1.07),ncol=3,frameon=False);fig.tight_layout();save(fig,"lossy")

    fig,ax=plt.subplots(figsize=(8.5,4.7))
    for suite,color,name in zip(suites,["#0c756d","#b75934","#315394","#9263a1","#646e79"],
                           ["Default outputs · 1 thread","Default outputs · 4 threads","Chroma filters and resize","Packed colors","Other output formats"]):
        vals=sorted(change(v)[0] for k,v in data.items() if k[0]==suite)
        ax.plot([i*100/(len(vals)-1) for i in range(len(vals))], vals,color=color,label=name,lw=1.9)
    ax.axhline(0,color="#364050",lw=1)
    ax.set_xlabel("Percentile of measured configurations within each group")
    ax.set_ylabel("Elapsed time change vs. assembly");ax.yaxis.set_major_formatter(pct);ax.grid(alpha=.14)
    ax.set_title("All 1,495 whole-decoder comparisons",loc="left",fontsize=15,weight="bold",pad=10)
    ax.legend(loc="lower right",fontsize=8,frameon=False);fig.tight_layout();save(fig,"corpus")


if __name__=="__main__":
    main()
