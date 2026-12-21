"""A full turn, small rotations and a round trip across a chunk boundary."""
from pathlib import Path
import json

def route():
    summit=(560.,280.,860.)
    views=[]
    for i in range(17):
        yaw=-90.+i*22.5
        views.append((f"turn-{i:02}",summit,yaw))
    for i,yaw in enumerate([-89.92,-89.68,-89.16,-90.]):
        views.append((f"nudge-{i:02}",summit,yaw))
    for i,x in enumerate([558.,559.875,560.125,562.,560.]):
        views.append((f"cross-{i:02}",(x,280.,860.),-90.))
    for i,(name,pos,yaw) in enumerate(views):
        yield dict(name=name,yaw=yaw,pitch=12,**{'from':pos,'to':pos},
                   timeout=32 if i==0 else 3.0,settle=30 if i==0 else 2.5)

if __name__=='__main__':
    a=list(route())
    assert a[-1]['from']==a[0]['from'] and (a[16]['yaw']-a[0]['yaw'])==360
    target=Path(__file__).with_name('turn-test.json')
    target.write_text(json.dumps(a,indent=2)+'\n')
    print(len(a),sum(v['timeout']for v in a))
