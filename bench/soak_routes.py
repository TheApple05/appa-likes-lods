"""Materialize repeatable offscreen routes. Time budgets exclude entry, teleports and transitions."""
import json
from pathlib import Path

ROOT=Path(__file__).parent
MAX=1<<22
def view(name,a,b,pitch,far,wait,sec=0,dim='overworld',**options):
    result={'name':name,'from':list(a),'pitch':pitch,'far':far,'timeout':wait,
            'dimension':'minecraft:'+dim,**options}
    if b: result.update(to=list(b),seconds=sec)
    else: assert 'yaw' in options
    return result

def routes():
    ladder=[]
    for i,d in enumerate([64,128,256,512,1023,1024,1025,4096,65536,MAX,MAX,256]):
        a=[560,280,860] if i%2==0 else [1328,280,860]
        b=[1328,280,860] if i%2==0 else [560,280,860]
        if i in [4,5,6]:
            a=[-4096,320,-2048];b=[-3328,360,-2048]
            if i==5: a,b=b,a
        if i==10:
            a=[29997000,366,-29997000];b=[29997768,370,-29997768]
        ladder.append(view(f'range-{i:02}-{d}',a,b,13,d,30,20))
    yield 'range10',ladder,600

    flight=[]
    # Traverse 10,800 blocks out and back, at 48 blocks per second.
    for trip in range(3):
        points=[[560+2160*n,300+36*(n%3),860] for n in range(6)]
        points=points+points[-2::-1]
        for n,(a,b) in enumerate(zip(points,points[1:])):
            flight.append(view(f'{trip:02}-flight-{n:02}',a,b,15,MAX,15,45))
    yield 'flight30',flight,1800

    start=(560,280,860)
    north=(560,280,-1060)
    circuit=[
        view('summit',start,north,14,256,20,40),
        view('return',north,start,15,1023,20,40),
        view('zoom',start,None,12,1024,60,yaw=-90,fov=25),
        view('reverse',start,None,14,1025,60,yaw=90,fov=95),
        view('negative',(-8600,310,-5400),(-7000,325,-5700),17,4096,20,40),
        view('border',(29997000,550,-29997000),(29998700,655,-29998700),18,MAX,20,40),
        view('nether',(0,72,0),(0,74,1184),5,256,20,40,'the_nether'),
        view('end-under',(-328,32,0),None,-8,512,60,dim='the_end',yaw=-90),
        view('islands',(832,126,1296),(2850,146,1296),16,65536,20,40,'the_end'),
        view('west',(-536,192,56),(-2350,230,56),10,MAX,20,40),
        view('far-off',start,None,12,0,60,yaw=-90),
        view('revisit',start,None,12,256,60,yaw=-90)]
    mixed=[dict(stop,name=f"{trip:02}-{stop['name']}") for trip in range(10) for stop in circuit]
    yield 'mixed120',mixed,7200
    quick=[dict(scene,timeout=(3 if scene['far'] else 2),**({'seconds':1} if 'to' in scene else {})) for scene in circuit]
    # Keep the smoke path short. Use the same camera orientations and ranges.
    for scene in quick:
        if 'to' in scene:
            scene['to']=[p + (q-p)/48 for p,q in zip(scene['from'],scene['to'])]
    yield 'smoke-mixed',quick,None
    # The world keeps simulating while a destination is loading. Explicit
    # spectator flight prevents the actor falling into the End void before
    # the controller receives permission to place its first pose.
    for name,route,duration in [('smoke-mixed-spectator',quick,None),('mixed120-spectator',mixed,7200)]:
        path=[dict(stop) for stop in route]
        path[0]['setup']=['gamemode spectator @s']
        yield name,path,duration
    for kind,data,seconds in [('mixed12',mixed[:12],720),('quick-xfer',quick,None)]:
        for policy in ('dynamic','disabled'):
            path=[dict(stop) for stop in data]
            if policy=='disabled':
                for stop in path:stop['far']=0
            path[0]['setup']=['gamemode spectator @s']
            yield kind+'-'+policy,path,seconds

if __name__=='__main__':
    for name,scenes,duration in routes():
        assert len({s['name'] for s in scenes})==len(scenes)
        assert all(s['dimension']=='minecraft:the_end' for s in scenes if s['name'].endswith(('end-under','islands')))
        assert all(s['dimension']=='minecraft:the_nether' for s in scenes if s['name'].endswith('nether'))
        seconds=sum(s['timeout']+s.get('seconds',0) for s in scenes)
        assert duration is None or duration==seconds,(name,duration,seconds)
        print(name,len(scenes),'stops',seconds,'seconds')
        path=ROOT/(name+'.json')
        data=json.dumps(scenes,indent=2)+'\n'
        if not path.exists() or path.read_text()!=data:path.write_text(data)
