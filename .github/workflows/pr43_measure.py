from pathlib import Path
import os, random, statistics, subprocess, time
os.sched_setaffinity(0,{min(os.sched_getaffinity(0))})
rng=random.Random(43)
binary=[Path('../assembly/target/release/wpd'),Path('target/release/wpd').resolve()]
def run(i,path,fmt,n=1,check=False):
    args=[binary[i],'--threads','1','-f',fmt,'--repeat',str(n)]
    args += ['--muxer','md5',path,'-'] if check else [path,'/dev/null']
    start=time.perf_counter()
    p=subprocess.run(args,capture_output=True)
    return p.returncode,p.stdout,p.stderr.splitlines()[1:],(time.perf_counter()-start)*1000
errors=0
for path in sorted(Path('wpd-test-data').rglob('*.webp')):
    for fmt in ('auto','rgba'):
        old,new=[run(i,path,fmt,check=True) for i in range(2)]
        equal=old[:2]==new[:2] and (not old[0] or old[2]==new[2])
        errors += int(not equal)
        print('PARITY',path,fmt,old[0],new[0],equal,flush=True)
        if old[0] or new[0]: continue
        n=1
        while n<2048:
            dt=run(0,path,fmt,n)[-1]
            if dt>=30: break
            n=min(2048,max(n+1,int(n*max(1.5,min(20,40/dt)))))
        for trial in range(9):
            indices=[0,1]
            rng.shuffle(indices)
            times={}
            for i in indices:
                code,_,_,times[i]=run(i,path,fmt,n)
                assert code==0
            print('TIMING',path,fmt,n,trial,times[0],times[1],flush=True)
raise SystemExit(bool(errors))
