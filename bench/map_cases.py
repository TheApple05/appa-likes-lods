"""Locate actual landmarks in a scratch reference save. Stream rather than retaining all NBT."""
from pathlib import Path
import json, os, sys, gzip, zlib, statistics, collections, csv
project = Path(os.environ.get('APPA_HORIZON', r'C:\Users\Main\.codex\worktrees\appa-lods-263\horizon'))
lab = Path(os.environ.get('APPA_LAB', r'D:\AppaLOD'))
sys.path.insert(0,str(project/'tools'))
import world_compare as wc

def chunks(dir, wanted=None):
    for f in sorted(dir.glob("r.*.*.mca")):
        _,rx,rz,_ = f.name.split('.')
        if wanted is not None and not any(cx>>5==int(rx) and cz>>5==int(rz) for cx,cz in wanted):
            continue
        data = f.read_bytes()
        for i in range(1024):
            sector = int.from_bytes(data[4*i:4*i+3], "big")
            if not sector: continue
            cx,cz=int(rx)*32+i%32,int(rz)*32+i//32
            if wanted is not None and (cx,cz) not in wanted:continue
            p=sector<<12
            size=int.from_bytes(data[p:p+4],"big")
            encoding=data[p+4]
            body=data[p+5:p+4+size]
            if encoding & 128:
                body=(dir/f'c.{cx}.{cz}.mcc').read_bytes()
                encoding &= 127
            if encoding==1: body=gzip.decompress(body)
            elif encoding==2: body=zlib.decompress(body)
            elif encoding!=3: raise ValueError((f,encoding))
            yield cx,cz,wc.parse_nbt(body)

def map_save(path):
    for cx,cz,c in chunks(Path(wc.region_folder(path,'overworld'))):
        if c.get('Status',c.get('status','')).split(':')[-1]!='full': continue
        heights=c.get('Heightmaps',c.get('heightmaps',{}))
        h=heights.get('WORLD_SURFACE',heights.get("world_surface"))
        if h is None:raise ValueError(list(c))
        y=[k-64 for k in wc.unpack_bits(h,9,256)]
        seen=collections.Counter()
        bio=collections.Counter()
        for sec in c['sections']:
            if (sec['Y']+1)*16 < min(y)-1: continue
            blocks=sec.get('block_states')
            if blocks:
                for b in blocks['palette']:
                    name,_=wc.entry(b)
                    if name in ['minecraft:water','minecraft:snow','minecraft:ice','minecraft:glass','minecraft:lava','minecraft:powder_snow','minecraft:sand']:seen[name.split(':')[-1]]+=1
                    if name.endswith('_leaves'):seen['leaves']+=1
            cells=sec.get('noise_biomes',sec.get('biomes'))
            if cells:bio.update(str(v).split(':')[-1] for v in cells['palette'])
        structures=','.join(k for k,v in c.get('structures',{}).get('starts',{}).items() if v.get('id')!='INVALID')
        yield dict(cx=cx,cz=cz,x=cx*16+8,z=cz*16+8,low=min(y),mid=int(statistics.median(y)),high=max(y),biomes=','.join(b for b,_ in bio.most_common(3)),starts=structures,**{n:seen[n] for n in ('water','snow','ice','leaves','glass','lava','powder_snow','sand')})

if __name__=='__main__':
    name=sys.argv[1]
    out=lab/'results'/f'{name}-map.csv'
    rows=list(map_save(lab/'peer-runs'/name/'saves/PerfBench'))
    with out.open('w',newline='') as f:
        w=csv.DictWriter(f,fieldnames=list(rows[0]))
        w.writeheader()
        w.writerows(rows)
    print(len(rows),out)
    for field in ['water','snow','leaves','sand','starts']:
        print(field, sum(1 for r in rows if r[field]))
    for r in rows:
        if 'village' in r['starts']: print('village',r['x'],r['z'],r['high'],r['starts'])
