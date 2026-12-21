"""Account for concurrent resource pressure on the same monotonic clock as the route.

Intervals cover full controller operations. PDH reports deltas between reads, and the
device counters include other processes. A page fault need not imply storage I/O.
"""
from pathlib import Path
import argparse,bisect,csv,json,math,statistics,sys
def pct(values,q):
    return sorted(values)[max(0,math.ceil(q*len(values))-1)] if values else None
def intervals(source):
    scenes,starts,arrivals,end,flights={},{},{},{},{}
    with source.open('rb')as log:
        for l in log:
            r=json.loads(l)
            k,i,t=r['kind'],r.get('index'),r['t']
            if k=='scene':
                scenes[i]=r['scene']
                starts[i]=t
            elif k=='arrival':
                arrivals[i]=r['clock_start']
            elif k=='status':end[i]=t
            elif k=='flight':
                f=r['result']
                ms=f['frame_ms']
                flights[i]=(t-r['elapsed'],t,dict(recorded_s=f.get('seconds',0),
                                requested_s=r['requested'],maximum_ms=max(ms,default=None),
                                cpu_peak=f.get('cpu',{}).get('max_ms'),gpu_peak=f.get('gpu',{}).get('max_ms'),
                                over100=sum(v>100 for v in ms),over100_time=sum(v for v in ms if v>100)/1000,
                                camera_step=f.get('camera_clock',{}).get('worst_ms')))
    yield -1,'world','entry',0,arrivals[0],{}
    for i,s in scenes.items():
        assert i in arrivals and i in end
        if i and arrivals[i]>starts[i]:
            yield i,s['name'],'position',starts[i],arrivals[i],{}
        yield i,s['name'],'hold',arrivals[i],end[i],{}
        if i in flights:yield i,s['name'],'fly',*flights[i]
def timeline(directory):
    info=json.loads((directory/'summary.json').read_text())
    assert not info['host']['errors'],info['host']
    with (directory/'host.csv').open()as f:
        obs=[{k:float(v) if v else None for k,v in row.items()} for row in csv.DictReader(f)]
    assert len(obs)>1 and len(obs)==info['host']['samples']
    times=[r['t'] for r in obs]
    gaps=[b-a for a,b in zip(times,times[1:])]
    assert min(gaps)>0
    costs=[r['cost_ms'] for r in obs]
    print('counter samples',len(obs),'cost_us',round(1000*statistics.median(costs)),'p99_us',round(1000*pct(costs,.99)),
          'max gap',round(max(gaps),3),'sampling time',round(sum(costs)/1000,3),'s')
    rows=[]
    for i,name,kind,a,b,extra in intervals(directory/'events.jsonl'):
        if b<=a:continue
        data=obs[bisect.bisect_left(times,a):bisect.bisect_right(times,b)]
        r=dict(index=i,scene=name,action=kind,start_s=a,end_s=b,length_s=b-a,count=len(data),**extra)
        if len(data)>=2:
            start,last=data[0],data[-1]
            elapsed=last['t']-start['t']
            def values(key):return [t[key]for t in data[1:] if t[key]is not None]
            def delta(key):return last[key]-start[key]
            r.update(max_gap=max(v['t']-u['t']for u,v in zip(data,data[1:])),sampled_s=elapsed,
                     process_cores=(delta('user_cpu')+delta('system_cpu'))/elapsed,
                     rss_peak_mib=max(values('rss'))/2**20,available_min_gib=min(values('available'))/2**30,
                     process_faults=delta('soft_and_hard_faults')%(2**32),
                     read_mib=delta('process_in')/2**20,write_mib=delta('process_out')/2**20,
                     handle_max=max(values('handles')))
            for key in ('cpu_total','pages_in','pages_out','page_reads','D_q','D_r_s','D_w_s','C_q','C_r_s','C_w_s'):
                v=values(key)
                if not v:continue
                r[key+'_peak']=max(v)
                r[key+'_median']=statistics.median(v)
        rows.append({k:round(v,6)if type(v)==float else v for k,v in r.items()})
    with (directory/'host-intervals.csv').open('w',newline='')as f:
        w=csv.DictWriter(f,fieldnames=list(dict.fromkeys(key for r in rows for key in r)))
        w.writeheader()
        w.writerows(rows)
    for r in rows:
        if r['action']=='fly' or (r['length_s']>=4 and r['action']!='hold') or len(rows)<5:
            print(' '.join(str(r.get(k,'-'))for k in ('scene','action','length_s','available_min_gib','process_cores','D_q_peak','D_r_s_peak','D_w_s_peak','pages_in_peak','maximum_ms','gpu_peak')))
    return rows
if __name__=='__main__':
    for d in sys.argv[1:]:timeline(Path(d))
