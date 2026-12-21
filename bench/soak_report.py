"""Validate saved route, summarize time, resources and missed frames separately for each stop."""
import argparse,json,math,statistics
from pathlib import Path
from collections import defaultdict

def percentile(seq,p):
    return sorted(seq)[max(0,math.ceil(len(seq)*p)-1)] if seq else None
def count_frames(times):
    return dict(frames=len(times),p50=percentile(times,.50),p95=percentile(times,.95),
                p99=percentile(times,.99),maximum=max(times,default=None),
                over33=sum(t>33 for t in times),over50=sum(t>50 for t in times),
                over100=sum(t>100 for t in times),slow_ms=sum(t for t in times if t>50))
def describe(values):
    v=[x for x in values if x is not None]
    return dict(low=min(v),median=statistics.median(v),maximum=max(v),last=v[-1]) if v else None
def source_ready(row):
    lod=row['lod']
    distance=lod['effective_distance']
    if lod.get('source_pending'):return False
    if not distance:return lod['source']=='none' and not lod['target_tiles']
    return (lod['source']!='none' and lod['terrain_distance']>=distance and lod['target_tiles']>0)
def usable(row,flight=None):
    # Keep stutters. A slow near wait is not a reason to discard a valid
    # flight. On earlier builds availability during motion is unknown.
    lod=row['lod']
    check=(flight or {}).get('lod_frames')
    if not source_ready(row):return False
    if check is not None and check.get('source') is None:return False
    if not check:return not lod['effective_distance'] or lod['resident_quads']>0
    n=check['observed']
    if lod['effective_distance']:
        return n>0 and check['source']==n and 0<check['active']<=n
    return n>0 and check['source']==check['active']==0
def clock_check(flight,requested):
    """A move can end during a multi-second hitch before the last frame is presented."""
    frame_s=flight.get('seconds',0.)
    complete=frame_s>=requested-.1
    steps=flight.get('camera_clock')
    if steps is not None:
        assert steps['seconds']>=requested and steps['last_ms']<=steps['worst_ms']
        assert steps['seconds']-steps['last_ms']*.001<requested+1e-6
    return dict(requested_seconds=requested,frame_seconds=frame_s,clock=steps,
                unaccounted=max(0.,requested-frame_s),complete=complete)
def analyze(d):
    summary=json.loads((d/'summary.json').read_text())
    status=defaultdict(list)
    scenes={}
    flights={}
    jumps={}
    transitions=0
    last={}
    with (d/'events.jsonl').open() as f:
        for line in f:
            r=json.loads(line)
            i=r.get('index')
            kind=r['kind']
            if kind=='status':status[i].append(r)
            elif kind=='scene':scenes[i]=r['scene']
            elif kind=='dimension':jumps[i]=r['elapsed']
            elif kind=='transition':transitions+=1
            elif kind=='flight':flights[i]=r['result']
            last=r
    expected=json.loads((Path(__file__).parent/Path(summary['args']['scenes']).name).read_text())
    assert list(scenes.values())==expected,'runner used a different route'
    assert len(status)==len(scenes)==len(summary['scenes'])
    assert last['kind']=='shutdown' and not last['forced'] and last['ack'] and summary['exit_code']==0
    stats=[]
    all_times=[]
    excluded=[]
    for i,scene in scenes.items():
        rows=status[i]
        final=rows[-1]
        assert rows and all(row['dimension']==scene['dimension'] and
                           row['lod']['effective_distance']==scene['far'] and
                           math.dist(row['pos'],scene['from'])<.01 for row in rows),scene['name']
        assert summary['scenes'][i]['name']==scene['name']
        assert rows[-1]['seconds']>=scene['timeout']
        times=flights.get(i,{}).get('frame_ms',[])
        coverage=None
        if 'to' in scene:
            assert times and all(0<t<1e6 for t in times),scene['name']
            coverage=clock_check(flights[i],scene['seconds'])
        if times:
            assert abs(sum(times)/1000-flights[i]['seconds'])<.5,scene['name']
            (all_times if usable(final,flights[i]) else excluded).extend(times)
        lod=final['lod']
        resources={key:describe([r[key] for r in rows]) for key in ('handles','rss','gpu_bytes')}
        peak={key:max(r['lod'][key] for r in rows)
              for key in ['pending_observations','kept_mb','upload_queue','target_tiles','cached_tiles','resident_quads','unpublished']}
        source=lod['source']
        stats.append(dict(index=i,name=scene['name'],far=scene['far'],dimension=scene['dimension'],
                          source=source,serving=source_ready(final),eligible=usable(final,flights.get(i)),
                          clock_coverage=coverage,
                          flight_check=flights.get(i,{}).get('lod_frames'),
                          transition=jumps.get(i),wait=final['seconds'],flight=flights.get(i,{}).get('seconds'),
                          samples=lod['sampled_target_tiles'],plan=lod['target_tiles'],
                          detail=lod['refined_target_columns'],wanted=lod['detail_target_columns'],
                          near_wait=final['near_wait'],terrain=lod['terrain_distance'],
                          **count_frames(times),**resources,peaks=peak))
    info=dict(name=d.name,binary=summary['binary_sha256'],join=summary['join_seconds'],
              route_seconds=sum(s['wait']+(s['flight'] or 0) for s in stats),
              actual_seconds=last['t'],shutdown=summary['shutdown'],transition_frames=transitions,
              stops=len(stats),flights=len(flights),**count_frames(all_times),jumps=jumps,
              dimensions=sorted({s['dimension'] for s in stats}),requested=max(s['far'] for s in stats),
              cache=summary['stores'])
    for key in ['handles','rss','gpu_bytes']:
        info[key]=describe([r[key] for v in status.values() for r in v])
    info['control_timeouts']=summary.get("control_timeouts",[])
    info['source_failures']=[row['name'] for row in stats if not row['serving']]
    info['excluded_flights']=[row['name'] for row in stats if row['frames'] and not row['eligible']]
    info['excluded_frames']=count_frames(excluded)
    info['all_including_unserved']=count_frames(all_times+excluded)
    info['flights_observed_in_motion']=sum('lod_frames'in f for f in flights.values())
    info['short_frame_series']={s['name']:s['clock_coverage'] for s in stats
                                if s['clock_coverage'] and not s['clock_coverage']['complete']}
    info['healthy_transfers']=not info['control_timeouts'] and not info['source_failures'] and not excluded
    info['complete']=info['healthy_transfers'] and not info['short_frame_series']
    if info['short_frame_series']:print('FAILED frame timing',list(info['short_frame_series']))
    if excluded:print('EXCLUDED flights',info['excluded_flights'],'frames',len(excluded))
    if info['source_failures']:
        print('FAILED source availability',info['source_failures'])
    if info['control_timeouts']:
        print('DEGRADED transfer timeouts',info['control_timeouts'])
    info['peaks']={key:max(s['peaks'][key] for s in stats) for key in stats[0]['peaks']}
    info['stages']=stats
    (d/'route-stats.json').write_text(json.dumps(info,indent=2))
    print(d.name,len(stats),'stops',len(flights),'flights',round(info['route_seconds'],2),'s',info['dimensions'])
    print('ms',count_frames(all_times))
    print('peaks',info['peaks'])
    for key in ['handles','rss','gpu_bytes']:print(key,info[key])
    print('transition',jumps,'exit',summary['shutdown'])
    print('stored',sum(v['bytes'] for v in summary['stores'].values()),
          'allocated',sum(v['allocated_bytes'] for v in summary['stores'].values()))
    if not info['complete']:
        raise SystemExit('route checks failed, see route-stats.json')
if __name__=='__main__':
    for name in __import__('sys').argv[1:]:analyze(Path(name))
