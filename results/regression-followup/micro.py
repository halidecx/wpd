"""Measure four isolated VP8L predictors with the baseline and PR checkasm programs."""
import argparse
import csv
import subprocess
from pathlib import Path

parser = argparse.ArgumentParser(description=__doc__)
parser.add_argument("baseline", type=Path)
parser.add_argument("candidate", type=Path)
parser.add_argument("output", type=Path)
parser.add_argument("--cpu", type=int, default=4)
args = parser.parse_args()
binaries = {"baseline": args.baseline.resolve(), "pr": args.candidate.resolve()}
kernels = ("pred_add_11", "pred_add_13", "pred_add_pair_11", "pred_add_pair_13")
with args.output.open("w") as f:
    writer = csv.writer(f)
    writer.writerow(("trial", "binary", "kernel", "backend", "cycles", "deviation", "ns"))
    for trial in range(8):
        for name in (("baseline", "pr") if trial % 2 == 0 else ("pr", "baseline")):
            for kernel in kernels:
                result = subprocess.run(
                    [binaries[name], f"--affinity={args.cpu}", f"--function={kernel}",
                     "--bench", "--csv", "--duration=5000", "43"],
                    capture_output=True, text=True, check=True)
                for row in csv.reader(result.stdout.splitlines()):
                    if len(row) == 5:
                        writer.writerow((trial, name, *row))
        f.flush()
