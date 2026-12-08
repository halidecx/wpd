"""Paired whole-decode screen and independent confirmation of slower results."""
import argparse
import csv
import os
import random
import statistics
import subprocess
import time
from collections import defaultdict
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

suites = {
    'default': ('auto', 'rgba'),
    'four': ('auto', 'rgba'),
    'options': ('point', 'three-tap', 'Lanczos-5', 'scale'),
    'packed': ('rgb', 'bgr', 'rgbA', 'Argb', 'rgbA4444', 'bgrA4444'),
    'formats': ('argb', 'bgra', 'bgrA', 'rgb565', 'rgba4444', 'bgr565', 'bgra4444', 'yuv420p', 'yuva420p'),
}
extra = {'point': ['--uvmode','0'], 'three-tap': ['--uvmode','2'],
         'Lanczos-5': ['--uvmode','3'], 'scale': ['--scale','512x384']}
cores = {'default': {2}, 'four': {0,8,10,14}, 'options': {4}, 'packed': {6}, 'formats': {12}}

def cases(directory):
    out = defaultdict(list)
    for path in directory.glob('*.csv'):
        with path.open() as f:
            for row in csv.DictReader(f):
                if 'assembly_ms' in row and 'current_ms' in row and 'suite' in row:
                    key = row['suite'], row['media'], row['format']
                    out[key].append(float(row['current_ms']) / float(row['assembly_ms']))
    return out

def lane(suite, jobs, args):
    os.sched_setaffinity(0, cores[suite])
    rng = random.Random(args.seed + list(suites).index(suite))
    with (args.out / (suite + '.csv')).open('w') as f:
        w = csv.writer(f)
        w.writerow(['suite','threads','media','format','repeats','trial','order','assembly_ms','current_ms'])
        for _, name, fmt in jobs:
            flags = ['-f','rgba',*extra[fmt]] if fmt in extra else ['-f',fmt]
            def measure(index, count):
                start = time.perf_counter_ns()
                result = subprocess.run([args.bins[index],'--threads','4' if suite == 'four' else '1',
                                         '--cpumask','avx2',*flags,'--repeat',str(count),
                                         args.media/name,'/dev/null'],stdout=subprocess.DEVNULL,stderr=subprocess.DEVNULL)
                return result.returncode, (time.perf_counter_ns()-start)/1e6
            count = 1
            rc, ms = measure(0,count)
            if rc:
                assert measure(1,count)[0] == rc
                continue
            while ms < args.batch * .85 and count < 131072:
                count = min(131072,max(count+1,int(count*min(30,args.batch/ms))))
                rc, ms = measure(0,count)
                assert not rc
            assert measure(1,count)[0] == 0
            order = [(0,1),(1,0)] * (args.trials//2)
            rng.shuffle(order)
            for i,pair in enumerate(order):
                times = [0.,0.]
                for index in pair:
                    rc,times[index] = measure(index,count)
                    assert not rc
                w.writerow([suite,4 if suite=='four' else 1,name,fmt,count,i,''.join(map(str,pair)),*times])
            f.flush()

if __name__ == '__main__':
    p=argparse.ArgumentParser(description=__doc__)
    p.add_argument('bins',type=Path,nargs=2)
    p.add_argument('media',type=Path)
    p.add_argument('out',type=Path)
    p.add_argument('--slower',type=Path,nargs='+')
    p.add_argument('--previous',type=Path)
    p.add_argument('--trials',type=int,default=8)
    p.add_argument('--batch',type=float,default=32)
    p.add_argument('--case', nargs=3, action='append', metavar=('SUITE','MEDIA','FORMAT'))
    p.add_argument('--seed',type=int,default=43043)
    args=p.parse_args()
    args.bins=[b.resolve() for b in args.bins]
    args.out.mkdir(exist_ok=True,parents=True)
    assert args.trials % 2 == 0
    jobs=set()
    if args.case:
        jobs.update(tuple(case) for case in args.case)
    elif args.slower or args.previous:
        for directory in args.slower or []:
            jobs.update(k for k,v in cases(directory).items() if statistics.median(v)>1)
        if args.previous:
            for suite in suites:
                for r in csv.DictReader((args.previous/(suite+'-summary.csv')).open()):
                    if float(r['change'])>0: jobs.add((suite,r['media'],r['format']))
            for s in ['focused','four-focused']:
                for r in csv.DictReader((args.previous/(s+'-summary.csv')).open()):
                    if float(r['change'])>0:
                        suite='four' if s=='four-focused' else next(k for k,formats in suites.items() if r['format'] in formats)
                        jobs.add((suite,r['media'],r['format']))
    else:
        jobs={(s,str(f.relative_to(args.media)),fmt) for s,formats in suites.items() for f in args.media.rglob('*.webp') for fmt in formats}
    with ThreadPoolExecutor(len(suites)) as pool:
        list(pool.map(lambda s:lane(s,sorted(j for j in jobs if j[0]==s),args),suites))
