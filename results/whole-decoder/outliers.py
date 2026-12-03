"""Independently confirm the two slowest file/output results in each broad suite."""
import csv
import os
import random
import subprocess
import sys
import time
from collections import defaultdict
from pathlib import Path
from statistics import median

root = Path(__file__).resolve().parent
base, current, media = sys.argv[1:4]
binaries = [Path(b).resolve() for b in [base, current]]
selected = []
for suite in ["default", "four", "options", "packed", "formats"]:
    changes = defaultdict(list)
    with (root / f"{suite}.csv").open() as inp:
        for row in csv.DictReader(inp):
            ratio = float(row["current_ms"]) / float(row["assembly_ms"])
            changes[row["media"], row["format"]].append(ratio)
    largest = sorted(changes, key=lambda k: median(changes[k]), reverse=True)[:2]
    for name, fmt in largest:
        selected.append((suite, name, fmt))
options = {"point": ["--uvmode", "0"], "three-tap": ["--uvmode", "2"],
           "Lanczos-5": ["--uvmode", "3"], "scale": ["--scale", "512x384"]}
rng = random.Random(43009)
with (root / "outliers.csv").open("w") as out:
    writer = csv.writer(out)
    writer.writerow(["suite","threads","media","format","repeats","trial","order","assembly_ms","current_ms"])
    for suite, name, fmt in selected:
        four = suite == "four"
        os.sched_setaffinity(0, {0,8,10,14} if four else {6})
        flags = ["-f","rgba",*options[fmt]] if fmt in options else ["-f",fmt]
        def measure(idx, repeats):
            start = time.perf_counter_ns()
            subprocess.run([binaries[idx],"--cpumask","avx2","--threads","4" if four else "1",
                            *flags,"--repeat",str(repeats),Path(media)/name,"/dev/null"],
                           check=True,stdout=subprocess.DEVNULL,stderr=subprocess.DEVNULL)
            return (time.perf_counter_ns()-start)/1e6
        repeats=1
        while (duration:=measure(0,repeats))<80 and repeats<131072:
            repeats=min(131072,max(repeats+1,int(repeats*min(25,100/duration))))
        measure(1,repeats)
        orders=[(0,1),(1,0)]*10
        rng.shuffle(orders)
        for i, order in enumerate(orders):
            times=[0.,0.]
            for j in order:times[j]=measure(j,repeats)
            writer.writerow([suite,4 if four else 1,name,fmt,repeats,i,"".join(map(str,order)),*times])
        out.flush()
