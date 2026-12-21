"""Independent, non-renderable occupancy volume from already generated Java chunks.
Retains solid extents, fluid and leaf markers, snow thickness and ambiguity. No texture data.
"""
import argparse, json, struct, os, time
from pathlib import Path
import numpy as np
import map_cases as mc

ap=argparse.ArgumentParser()
ap.add_argument("scratch",type=Path)
ap.add_argument("--source",default="reference1")
ap.add_argument("--name",default="java-volume")
ap.add_argument("--limit",type=int)
args=ap.parse_args()
world=args.scratch/'peer-runs'/args.source/'saves/PerfBench'
resources=args.scratch/'resources/26.3'
registry=json.loads((resources/'facts.json').read_bytes())
entries=registry['states']
stateinfo=json.loads((resources/'gameplay-facts.json').read_bytes())['states']
assert len(stateinfo)==len(entries)
def classify(s):
    name,air,liquid,_,props=entries[s['id']]
    if air:return 0
    if name=='minecraft:snow':return 7+int(props['properties']['layers'])
    if name.endswith('_leaves'):return 2
    if name in ('minecraft:water','minecraft:bubble_column','minecraft:seagrass','minecraft:kelp','minecraft:kelp_plant','minecraft:tall_seagrass'):return 3
    if name=='minecraft:lava':return 4
    if s['solid_render'] and s['full_collision']:return 1
    if s['full_collision']:return 6
    if s['render_shape']=='INVISIBLE':return 0
    return 5
codes={mc.wc.entry(entries[s['id']][4]):classify(s) for s in stateinfo}
defaults={key:dict(mc.wc.entry(entries[ident][4])[1]) for key,ident in registry['defaults'].items()}
del stateinfo,entries,registry
def resolve(p):
    name,attrs=mc.wc.entry(p)
    key=(name,tuple(sorted((defaults[name]|dict(attrs)).items())))
    return codes[key]
start=time.monotonic()
out=mc.lab/'fixtures'/(args.name+'.hvr')
assert not out.exists()
temp=out.with_suffix('.partial')
shift_cache={}
def unpack(a,n):
    bits=max(4,(n-1).bit_length())
    if bits not in shift_cache:
        shift_cache[bits]=np.arange(64//bits,dtype=np.uint64)*np.uint64(bits)
    return ((np.asarray(a,dtype=np.int64).view(np.uint64)[:,None]>>shift_cache[bits])&np.uint64((1<<bits)-1)).ravel()[:4096]
chunks=0
seen=set()
disagree=0
with temp.open("xb") as dst:
    dst.write(b'HVR1')
    for cx,cz,c in mc.chunks(Path(mc.wc.region_folder(world,'overworld'))):
        if c.get('Status',c.get('status','')).split(':')[-1]!='full':continue
        assert c['DataVersion']==5023 and (cx,cz)==(c['xPos'],c['zPos']) and (cx,cz) not in seen
        seen.add((cx,cz))
        v=np.zeros((384,256),dtype=np.uint8)
        for section in c['sections']:
            blocks=section.get('block_states')
            base=(section['Y']+4)*16
            if not blocks or base<0 or base>=384:continue
            label=np.array([resolve(p) for p in blocks['palette']],dtype=np.uint8)
            if len(label)==1:
                v[base:base+16]=label[0]
            else:
                v[base:base+16]=label[unpack(blocks['data'],len(label))].reshape(16,256)
        # Compare the independently unpacked palette heights to Java's heightmap.
        top=np.where(v.any(axis=0),384-np.argmax(v[::-1]!=0,axis=0),0)
        expected=np.array(mc.wc.unpack_bits(c['Heightmaps']['WORLD_SURFACE'],9,256))
        disagree+=int((top!=expected).sum())
        flat=v.T.ravel()
        ends=np.append(np.flatnonzero(flat[1:]!=flat[:-1])+1,len(flat)).astype('<u4')
        words=(ends|(flat[ends-1].astype('<u4')<<24))
        dst.write(struct.pack('<iiI',cx,cz,len(words)))
        dst.write(words.tobytes())
        chunks+=1
        if chunks%1500==0:print(chunks,round(time.monotonic()-start,1),'seconds',disagree,'different heights',flush=True)
        if args.limit and chunks>=args.limit:break
assert chunks
temp.rename(out)
print(out.name,chunks,'chunks',chunks*256,'columns',disagree,'different heights',out.stat().st_size,'bytes')
