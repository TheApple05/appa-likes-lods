"""Analyze repeated mixed route segments at like-for-like stops, including transfer gaps.
A flight is the active camera move, excluding waits and transfer time.
Tick fields sample the game's *smoothed* interval at the frame rate.
"""
from pathlib import Path
import collections, csv, json, math, statistics, sys
from soak_report import count_frames,source_ready,usable

def number(q):
    return round(q,3) if q is not None else None

def analyze(path,partial=False):
    states=collections.defaultdict(list)
    legs={}
    jumps={}
    arrivals={}
    flight={}
    errors=[]
    tail={}
    with (path/'events.jsonl').open('rb') as f:
        for ln in f:
            if partial and not ln.endswith(b'\n'): break
            e=json.loads(ln)
            k=e['kind']
            i=e.get('index')
            if k=='status':
                states[i].append(e)
            if k=='scene':
                legs[i]=e['scene']
            if k=='flight':
                stats=e['result']
                assert stats['frames']==len(stats['frame_ms']),[i,stats['frames'],len(stats['frame_ms'])]
                flight[i]={x:stats[x] for x in ('tick_ms','tick_ms_max','seconds','frames','frame_ms')}
                if 'lod_frames'in stats:flight[i]['lod_frames']=stats['lod_frames']
            if k=='dimension':
                jumps[i]=e['elapsed']
            if k=='arrival':
                arrivals[i]=e['scene_elapsed']
            if 'timeout' in k:
                errors.append(i)
            tail=e
    if not partial:
        assert tail['kind']=='shutdown' and not tail['forced'] and tail['ack']
    complete=[i for i in legs if i in arrivals and states[i] and states[i][-1]['seconds']>=legs[i]['timeout']
              and ('to'not in legs[i] or i in flight)]
    stop_count=12
    n=len(complete)//stop_count
    assert complete[:n*stop_count]==list(range(n*stop_count))
    if not partial:assert n*stop_count==len(legs)==len(complete)
    out=[]
    perstop=[]
    def resources(rows):
        amounts={}
        for name,scale in (('handles',1),('rss',1),('gpu_bytes',1048576)):
            samples=[e[name]/scale for e in rows if e.get(name)!=None]
            prefix={'handles':'handles','rss':'working_mib','gpu_bytes':'gpu_mib'}[name]
            amounts[prefix+'_median']=number(statistics.median(samples))if samples else None
            amounts[prefix+'_peak']=number(max(samples))if samples else None
        return amounts
    for j in range(n):
        ids=range(j*stop_count,(j+1)*stop_count)
        statuses=[]
        times=[]
        excluded=[]
        for index in ids:
            scene=legs[index]
            label=scene['name'].split('-',1)[1]
            baseline=legs[index%stop_count]
            sample=states[index]
            assert label==baseline['name'].split('-',1)[1]
            assert all(scene.get(p)==baseline.get(p)for p in ('dimension','from','to','far','pitch','seconds','timeout','yaw','fov'))
            assert all(r['dimension']==scene['dimension'] and r['lod']['effective_distance']==scene['far'] and
                       math.dist(r['pos'],scene['from'])<.01 for r in sample)
            statuses.extend(sample)
            stats=flight.get(index,{})
            frames=stats.get('frame_ms',[])
            last=sample[-1]
            if frames:
                assert abs(sum(frames)/1000-stats['seconds'])<.5,index
                (times if usable(last,stats) else excluded).extend(frames)
            lob=last['lod']
            perstop.append(dict(cycle=j,index=index,label=label,far=scene['far'],dimension=scene['dimension'],
                                transfer_s=number(jumps.get(index)),position_s=number(arrivals.get(index)),
                                timed_out=index in errors,source=lob['source'],served=source_ready(last),eligible=usable(last,stats),frames=len(frames),
                                flight_checked=stats.get('lod_frames',{}).get('observed'),
                                flight_sourced=stats.get('lod_frames',{}).get('source'),
                                flight_active=stats.get('lod_frames',{}).get('active'),
                                flight_listed=stats.get('lod_frames',{}).get('listed'),
                                flight_ms_max=number(max(frames,default=None)),
                                smoothed_tick_mean_ms=number(stats.get('tick_ms')),
                                smoothed_tick_max_ms=number(stats.get('tick_ms_max')),
                                near_wait=last['near_wait'],sampled=lob['sampled_target_tiles'],target=lob['target_tiles'],
                                refined=lob['refined_target_columns'],detail=lob['detail_target_columns'],
                                ready=lob['terrain_distance'],**resources(sample)))
        active=[flight[i] for i in ids if i in flight]
        assert len(active)==7
        delays=[jumps[i] for i in ids if i in jumps]
        summary=dict(cycle=j,samples=len(statuses),frame_count=len(times),excluded_frames=len(excluded),
                     position_s=number(sum(arrivals[i]for i in ids)),transfers=len(delays),
                     transfer_total_s=number(sum(delays)),transfer_max_s=number(max(delays,default=None)),
                     timing_out=sum(i in errors for i in ids),
                     smoothed_tick_max_ms=number(max(item['tick_ms_max']for item in active)),
                     smoothed_tick_median_of_means_ms=number(statistics.median(item['tick_ms']for item in active)),
                     **resources(statuses),**count_frames(times))
        out.append(summary)
        print(j,len(times),'excluded',len(excluded),'position',summary['position_s'],'transfers',summary['transfer_total_s'],
              'tick',summary['smoothed_tick_max_ms'],'handles/working/GPU median',
              summary['handles_median'],summary['working_mib_median'],summary['gpu_mib_median'],
              'frame',summary.get('p99'),summary.get('over100'))
    print('verified circuits',n,'of',len(legs)/12,'transfers',len(jumps),'timeouts',errors)
    if not partial:
        for fname,data in [('cycles',out),('cycles-stops',perstop)]:
            with (path/(fname+'.csv')).open('w',newline='')as f:
                writer=csv.DictWriter(f,fieldnames=list(data[0]))
                writer.writeheader()
                writer.writerows(data)
    return out
if __name__=='__main__':
    analyze(Path(sys.argv[1]),'--partial' in sys.argv)
