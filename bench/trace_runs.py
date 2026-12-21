"""Summarise a Horizon client run. Match tile requests to deliveries, mesh versions to jobs.
List and publish counters describe pipeline events and do not estimate pixel coverage.
"""
import argparse
from collections import Counter, defaultdict
import json
from math import ceil
import os
from pathlib import Path
from statistics import median

lab=Path(os.environ.get('APPA_LAB',r'D:\AppaLOD'))

def stats(sequence, places=3):
    times=sorted(sequence)
    if not times:
        return {'n':0}
    def q(p): return round(times[ceil(len(times)*p)-1],places)
    return {'n':len(times),'median':round(median(times),places),'p95':q(.95),'p99':q(.99),
            'max':round(times[-1],places),'sum':round(sum(times),places)}

def indexes(rows):
    return [x['index'] for x in rows if x['kind']=='arrival']

def analyze(rows, index):
    frames=[r for r in rows if r['kind']=='status' and r['index']==index]
    if not frames:
        raise ValueError('No status frames')
    arrival=next(r.get('clock_start',r['t']) for r in rows if r['kind']=='arrival' and r['index']==index)
    lod=[r['lod'] for r in frames]
    last=lod[-1]
    result=dict(index=index,duration=round(frames[-1]['seconds'],3),
                peaks={k:max(v[k] for v in lod) for k in
                       ('resident_quads','active_tiles','unpublished','upload_queue','target_tiles','cached_tiles')},
                rss_mb=max((v['rss'] or 0.) for v in frames),
                gpu_mb=max((v.get('gpu_bytes') or 0) for v in frames)/1048576,
                samples=[last['sampled_target_tiles'],last['target_tiles']],
                detail=[last['refined_target_columns'],last['detail_target_columns']])
    # Anchor to the last desired set to avoid counting a transient smaller set as settled.
    stable={}
    for label, count, target in [('samples','sampled_target_tiles','target_tiles'),
                                 ('detail','refined_target_columns','detail_target_columns')]:
        for fraction in (.5,.95,1):
            t=None
            for r in reversed(frames):
                status=r['lod']
                if status[target]!=last[target] or not last[target] or status[count]<last[target]*fraction:
                    break
                t=r['seconds']
            stable[f'{label}_{int(100*fraction)}']=round(t,3) if t is not None else None
    result['sustained_s']=stable
    if not last.get('trace'):
        return result
    # Both clocks are monotonic. The minimum response lag is the best observed offset.
    offset=min(r['t']-r['lod']['trace'][0]/1e6 for r in frames if r['lod'].get('trace'))
    dropped=sum(v['trace'][1] for v in lod)
    events=[]
    for f in lod:
        events.extend(e for e in f['trace'][2] if e[0]/1e6+offset>=arrival)
    counts=Counter()
    bins=defaultdict(Counter)
    timers=defaultdict(list)
    levels=defaultdict(Counter)
    begins={}
    uploads=Counter()
    dispatches=Counter()
    def start(stage,k):
        begins[(stage,k)]=t
    def stop(stage,k,measure):
        stamp=begins.pop((stage,k),None)
        if stamp is not None:
            timers[measure].append((t-stamp)/1e3)
    for t,tag,x,z,level,value in events:
        key=x,z,level
        seconds=t/1e6+offset-arrival
        bucket=next((b for b in (1,2,5,10,20,30,45,60,90,120,180,300,600) if seconds<b),'later')
        counts[tag]+=1
        bins[bucket][tag]+=1
        levels[level][tag]+=1
        if tag=='request':
            start('queue',key) # Last request. Replanning can cancel an earlier one.
        elif tag=='sample':
            stop('queue',key,'request_to_sample')
            start('sample',key)
            start('read',key)
        elif tag=='read_saved':
            start('saved_lookup',key)
        elif tag=='read_detail':
            stop('saved_lookup',key,'saved_lookup')
            start('detail_lookup',key)
        elif tag=='read_bake':
            stop('detail_lookup',key,'detail_lookup')
            start('bake_lookup',key)
        elif tag in ('saved','baked','generate','decorated'):
            if tag=='decorated':
                stop('detail_lookup',key,'detail_lookup')
            if tag in ('baked','generate'):
                stop('bake_lookup',key,'bake_lookup')
            stop('read',key,'lookup_'+tag)
            if tag=='generate':
                start('generation',key)
                start('only_generate',key)
        elif tag=='write_bake':
            stop('only_generate',key,'generation_only')
            start('writing',key)
        elif tag=='wrote_bake':
            stop('writing',key,'bake_write')
        elif tag=='sampled':
            stop('sample',key,'sampling')
            stop('generation',key,'direct_and_write')
            start('response',key)
        elif tag=='received':
            stop('response',key,'result_wait')
        elif tag=='dispatch':
            dispatches[key]+=1
            start('dispatch',(key,value))
        elif tag=='mesh':
            stop('dispatch',(key,value),'mesh_queue')
            start('meshing',(key,value))
        elif tag=='meshed':
            stop('meshing',(key,value),'meshing')
            start('meshed',(key,value))
        elif tag=='accepted':
            stop('meshed',(key,value),'mesh_return')
            start('accepted',key)
        elif tag=='upload':
            stop('accepted',key,'accepted_to_upload_latest')
            if value==0:
                begins.setdefault(('fresh',key),t)
            uploads[key]+=1
            start('upload',key)
        elif tag=='publish':
            stop('fresh',key,'first_upload_to_publish')
        elif tag=='listed':
            stop('upload',key,'latest_upload_to_frustum')
        elif tag=='remove':
            for stage in ('fresh','accepted','upload'):
                begins.pop((stage,key),None)
    result.update(dropped=dropped,events=dict(counts),elapsed_bins=dict(bins),level_counts=dict(levels),
                  stages_ms={k:stats(v) for k,v in timers.items()},
                  dispatches_per_key=stats(dispatches.values()),uploads_per_key=stats(uploads.values()))
    return result

def run(name):
    path=lab/'results'/name
    with (path/'events.jsonl').open() as src:
        events=[json.loads(line) for line in src]
    out=[analyze(events,i) for i in indexes(events)]
    (path/'stage-stats.json').write_text(json.dumps(out,indent=2))
    for data in out:
        print(name,data['index'],data['sustained_s'],'peak',round(data['rss_mb']),round(data['gpu_mb']),
              'dropped',data.get('dropped'),data.get('events',{}).get('dispatch'),'dispatches')
        if data['index']==0:
            for stage,d in data.get('stages_ms',{}).items():
                print(f" {stage:28} {d['n']:7} p50 {d['median']:9} p99 {d['p99']:9} max {d['max']:9}")

if __name__=='__main__':
    parser=argparse.ArgumentParser(description=__doc__)
    parser.add_argument('names',nargs='+')
    for n in parser.parse_args().names: run(n)
