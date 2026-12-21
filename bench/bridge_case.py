"""A deterministic Java-built landmark with real gaps, thin structures and different material classes."""
import argparse, collections, json,math
from pathlib import Path

root=Path(__file__).resolve().parent
cen=860
edits=[]
def fill(x,y,z,u,v,w,material):
    assert x<=u and y<=v and z<=w
    assert 0<(u-x+1)*(v-y+1)*(w-z+1)<=32768 and v<320
    edits.append((x,y,cen+z,u,v,cen+w,material))
def landmark():
    # 225 blocks of deck with a stair overhang.
    fill(894,265,-112,905,268,112,'deepslate_bricks')
    fill(893,269,-112,906,269,112,'smooth_quartz')
    fill(894,270,-112,905,270,112,'polished_andesite')
    fill(893,270,-112,893,270,112,'quartz_stairs[facing=east]')
    fill(894,271,-112,894,272,112,'iron_bars')
    fill(905,271,-112,905,272,112,'iron_bars')
    for p in [-96,-32,32,96]:
        fill(896,104,p-3,903,264,p+3,'stone_bricks')
        fill(895,246,p-4,904,251,p+4,'cut_copper')
        fill(894,252,p-5,905,264,p+5,'quartz_bricks')
        for off in [-1,1]:
            for j,h in enumerate([244,249,254,258,261,263]):
                z=sorted([p+off*(4+4*j),p+off*(7+4*j)])
                if max(map(abs,z))<=112:
                    fill(897,h,z[0],902,264,z[1],'bricks')
        fill(893,271,p-2,895,311,p+2,'white_concrete')
        fill(893,312,p-2,895,313,p+2,'sea_lantern')
        fill(894,275,p-1,895,308,p+1,'air')
    for m in [-64,0,64]:
        # Separated single-block drops expose completions across tile boundaries.
        for d,h in [(0,284),(8,286),(16,291),(24,299)]:
            for sign in ((1,-1) if d else (1,)):
                z=m+sign*d
                fill(893,273,z,893,h,z,'oxidized_copper')
                lo,hi=sorted([z,z+sign*7])
                fill(893,h,lo,893,h+1,hi,'red_concrete')
        fill(893,284,m-7,893,285,m,'red_concrete')
    # Adjacent panels of full glass, colored glass, and an open window.
    for z,mat in [(-84,'glass'),(-60,'cyan_stained_glass'),(-36,'air')]:
        fill(896,225,z,902,244,z+17,'blackstone')
        fill(896,227,z+2,902,242,z+15,'air')
        if mat!='air':
            fill(896,227,z+2,896,242,z+15,mat)
        fill(903,224,z-1,903,245,z+18,'orange_concrete')
    # A second span held entirely above the ground, open both above and below.
    fill(890,223,42,893,224,86,'yellow_concrete')
    fill(890,225,42,893,225,86,'smooth_stone_slab')
    fill(890,229,42,890,229,86,'sea_lantern')
    fill(890,226,42,890,228,42,'cobblestone_wall')
    fill(890,226,86,890,228,86,'cobblestone_wall')

def setup():
    # Keep each group on its own scene so commands and lighting can settle.
    commands=['fill '+' '.join(map(str,e[:-1]))+' minecraft:'+e[-1]for e in edits]
    out=[]
    for i in range(0,len(commands),28):
        out.append(dict(name='build-'+str(i//28),**{'from':[854,292,860]},to=[855,292,860],pitch=23,
                        setup=commands[i:i+28],settle=4 if i+28<len(commands)else 13))
    out.append(dict(name='return-to-summit',**{'from':[560,280,860]},to=[561,280,860],pitch=4,settle=6))
    return out
def scenes():
    return [dict(name=name,**{'from':[x,y,z]},to=[x+1,y,z],pitch=pitch,settle=22 if i==0 else 4,timeout=25 if i==0 else 5)
            for i,(name,x,y,z,pitch) in enumerate([('viaduct',560,280,860,4),('underside',560,205,860,-10),
                ('bridge-window',560,242,832,0),('low-rail',623,249,864,-4),('high-rail',625,301,864,9),
                ('boundary-return',623,249,864,-4)])]
def write():
    for name,v in [('bridge-build',setup()),('bridge',scenes()),
                   ('bridge-observe',[{**s,'settle':36} for s in scenes()[::3]])]:
        (root/(name+'.json')).write_text(json.dumps(v,indent=2)+'\n')
    print(len(edits),'commands',len(setup()),'stops')
def check(world):
    import map_cases
    expect={}
    for x,y,z,u,v,w,block in edits:
        for i in range(x,u+1):
            for j in range(y,v+1):
                for k in range(z,w+1):
                    expect[i,j,k]='minecraft:'+block.split('[')[0]
    chunks=collections.defaultdict(list)
    for x,y,z in expect:chunks[x>>4,z>>4].append((x,y,z))
    mismatches=collections.Counter()
    seen=set()
    for cx,cz,d in map_cases.chunks(world/'dimensions/minecraft/overworld/region',chunks):
        sections={r['Y']:r.get('block_states')for r in d['sections']}
        for x,y,z in chunks[cx,cz]:
            seen.add((cx,cz))
            table=sections.get(y>>4)
            name='minecraft:air'
            if table:
                pal=table['palette']
                b=max(4,(len(pal)-1).bit_length())
                i,j=divmod(((y&15)*16+(z&15))*16+(x&15),64//b)
                index=(table['data'][i]>>(b*j))&((1<<b)-1)if len(pal)>1 else 0
                name=pal[index]['Name']
            target=expect[x,y,z]
            # Copper ages on its own and has the same opaque geometry.
            if target=='minecraft:cut_copper'and name.endswith('cut_copper'):continue
            if name!=target:mismatches[target,name]+=1
    print('blocks',len(expect),'chunks',len(seen),'missing',sorted(set(chunks)-seen),'errors',mismatches.most_common(8))
    if seen!=set(chunks) or mismatches:raise ValueError('incomplete fixture')
if __name__=='__main__':
    p=argparse.ArgumentParser()
    p.add_argument('--world',type=Path)
    a=p.parse_args()
    landmark()
    if a.world:check(a.world)
    else:write()
