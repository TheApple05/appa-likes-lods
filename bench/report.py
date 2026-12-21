"""Rebuild the offline comparison from measured, local captures and CSVs."""
from pathlib import Path
import argparse, csv, json, math, os

HERE = Path(__file__).resolve().parent
parser = argparse.ArgumentParser(description=__doc__)
parser.add_argument('--lab', type=Path, default=Path(os.environ.get('APPA_LAB',r'D:\AppaLOD')))
parser.add_argument('--out', type=Path, default=HERE.parent/'Horizon-LOD-Evidence.html')
a = parser.parse_args()
R = a.lab/'results'
P = a.lab/'peer-runs'
def read(p):
    return json.loads(p.read_text(encoding='utf-8'))

def fields(row, keys):
    return {k:row[k] for k in keys.split() if k in row}

def number(s):
    if not s: return None
    n = float(s)
    return round(n, 7) if math.isfinite(n) else None

metrics = {}
outer = {}
for filename in sorted(R.glob('*.csv')):
    if filename.name.endswith(('.partial.csv', '-faces.csv')): continue
    for x in csv.DictReader(filename.open(encoding='utf-8-sig')):
        if x.get('lo')=='32' and x.get('hi')=='160' and x.get('run') and x.get('kind')=='solid' and x.get('within_2'):
            outer[x['run'],x['scene']]={k:number(v) for k,v in fields(x,'within_025 within_2 within_8 missing n p95').items()}
        if x.get('region')!='far' or 'capture' not in x: continue
        key = x['run'],x['capture']
        row = {k:number(v) for k,v in fields(x,'mae ssim edge_recall edge_precision depth_missing within_one_block within_two_blocks pixels').items()}
        if key in metrics and not row.get('within_one_block') and metrics[key].get('within_one_block'):
            continue
        metrics[key] = row

views = []
for lane,scenes,ref,pairs in [
    ('Mountain','summit','ref32-multi',[
        ('Horizon · upstream','base32-multi'),
        ('Horizon · first pass','candidate32-multi'),
        ('Horizon · view priority','focus32'),
        ('Horizon · layered snow','snow32'),
        ('Horizon · corner shading','corner32'),
        ('Voxy · high','v32-depth-full'),
        ('DH · full data','dh32-blaze'),
    ]),
    ('Held out','holdout','hold-ref32',[
        ('Horizon · layered snow','hold-snow'),
        ('Horizon · corner shading','hold-corner'),
        ('Voxy · high','hold-v32-max'),
        ('DH · full data','hold-dh-blaze'),
    ]),
    ('Long range','distant',None,[
        ('Horizon · corner shading','outer-corner'),
        ('Voxy · high','outer-vox-native'),
        ('DH · full data','outer-dh-high'),
    ])
]:
    for i,scene in enumerate(read(HERE/(scenes+'.json'))):
        rows=[]
        allpairs=pairs.copy()
        if (HERE/'evidence.json').exists():
            for item in read(HERE/'evidence.json').get('visual',[]):
                if item.get(scenes):allpairs.insert(0,(item['name'],item[scenes]))
        if ref:
            allpairs.append(('Full terrain · reference',ref))
        for name,run in allpairs:
            local = R/run
            peer = P/run
            folder = local if local.is_dir() else peer/'screenshots'
            shot=next((folder/f'{state}-{i}.png' for state in ('settled','timeout') if (folder/f'{state}-{i}.png').exists()),None)
            if shot is None: continue
            meta={}
            if (local/'summary.json').is_file():
                s=read(local/'summary.json')
                meta={'hash':s['binary_sha256'][:12],'note':s['scenes'][i].get('stop_reason','')}
            scores=outer.get((run,scene['name']),{}) if not ref else metrics.get((run,shot.name),{})
            rows.append(dict(name=name,run=run,image=shot.resolve().as_uri(),timeout='timeout' in shot.name,
                             index=i,metrics=scores,**meta))
        assert (rows[-1]['run']==ref if ref else all(r['metrics'] for r in rows))
        views.append(dict(lane=lane,scene=scene['name'].replace('-',' ').capitalize(),pose=scene['from'],
                          far=(32 if ref else 256),rows=rows))
def frame_summary(frames):
    if not frames:return {}
    s=sorted(frames)
    return {'n':len(s),'p50':s[math.ceil(.5*len(s))-1],'p99':s[math.ceil(.99*len(s))-1],'worst':max(s),
            'over33':sum(x>33 for x in s)}

def series(name,run,notes):
    peer=(P/run).is_dir()
    root=P/run if peer else R/run
    folder=root/'screenshots' if peer else root
    if not folder.exists():return None
    f=next(root.glob('*.events.jsonl')) if peer else root/'events.jsonl'
    events=[]
    with f.open(encoding='utf8') as src:
        for line in src:
            if peer or '"kind": "capture"' in line or '"kind": "flight"' in line:events.append(json.loads(line))
    if peer:
        data={e['event']:e for e in events}
        join=(data['playable']['epoch_ms']-data['title']['epoch_ms'])/1000.
        ft=data.get('flown',{}).get('frame_ms',[])
        args=read(next(root.glob('*.run.json')))['args']
        caps=[float(x) for x in args['captures'].split(',')]
        assert args.get('at_join')
    else:
        summary=read(root/'summary.json')
        join=summary['join_seconds']
        ft=next((r['result']['frame_ms'] for r in events if r['kind']=='flight'),[])
        args=summary['args']
        assert args.get('at_join')
        caps=[float(x) for x in args['captures'].split(',')]
    assert args['near']==12 and args['width']==2560 and args['height']==1440
    points=[]
    for r in events:
        if r.get('kind',r.get('event'))!='capture' or not r['file'].startswith('scene-0-'):continue
        pos=int(r['file'][8:-4])
        shot=folder/r['file']
        assert shot.is_file()
        points.append(dict(target=caps[pos],sec=r['seconds'],end=r.get('end_seconds'),image=shot.resolve().as_uri(),
                           metrics=metrics.get((run,r['file']),{})))
    return dict(name=name,run=run,notes=notes,open=join,points=points,frames=frame_summary(ft))

names=[
    ('Horizon · cold','snow-at-256-a','15 reported workers'),
    ('Horizon · restart','snow-at-256-warm-a','15 workers, retained cache'),
    ('Voxy + Voxygen','vox-at-256-trees','8 JVM processors, decoration on'),
    ('Voxy + Voxygen','vox-at-256-rings','8 JVM processors, decoration off'),
    ('Distant Horizons','dh-at-256-open6','8 JVM processors, 6 DH threads')
]
more = read(HERE/'evidence.json') if (HERE/'evidence.json').exists() else {}
trials=[s for x in more.get('timelines',[])+names if (s:=series(*x))]
routes=[]
for folder in sorted(R.glob('*/route-stats.json')):
    if 'smoke' in str(folder):continue
    route=read(folder)
    if route.get('shutdown',{}).get('forced'):continue
    kept=fields(route,'name binary route_seconds frames flights p50 p95 p99 maximum over33 over50 over100')
    kept['stages']=[fields(st,'name index far p50 p99 maximum frames over33 over100 detail wanted samples plan dimension')|
                    {'mb':st['rss'].get('maximum')} for st in route['stages']]
    routes.append(kept)
report=dict(views=views,trials=trials,routes=routes)
blob=json.dumps(report,ensure_ascii=False,allow_nan=False,separators=(',',':')).replace('<',r'\u003c')
page=(HERE/'results.html').read_text(encoding='utf8')
assert page.count('/*BENCH_DATA*/')==1
a.out.write_text(page.replace('/*BENCH_DATA*/',blob),encoding='utf8')
print('cameras',len(views),'native frames',sum(len(x['rows']) for x in views),
    'timeline points',sum(len(x['points']) for x in trials),'routes',len(routes),'bytes',a.out.stat().st_size)
