"""Join clocks and real GPU agreement across engines. Retain losses and missing intervals."""
from pathlib import Path
import argparse,json,csv,os

lab=Path(os.getenv("APPA_LAB",r"D:\AppaLOD"))
criteria=("near_2", "far_present", "far_32", "far_16", "far_8", "far_2")
durations=(2,5,10,20,60,120)

def integrate(rows,key,t):
    """Integrated missing fraction over seconds, using trapezoids on contiguous pairs.
    Unobserved gaps widen the interval, even when the endpoints happen to agree.
    """
    loss=covered=0.
    for r1,r2 in zip(rows,rows[1:]):
        if r1['sec']>=t:break
        dt=r2['sec']-r1['sec']
        if dt<=0:raise ValueError("recording time")
        if dt>.1 or r2['seq']!=r1['seq']+1:continue
        span=min(t-r1['sec'],dt)
        agree=r1[key]+.5*(r2[key]-r1[key])*span/dt
        loss+=span*(1-agree)
        covered+=span
    if rows[-1]['sec']<t:return ('','','')
    unknown=max(0.,t-covered)
    return tuple(round(x,6)for x in (loss,loss+unknown,unknown))

def data(name):
    root=next(d for d in (lab/'results'/name,lab/'peer-runs'/name)if (d/'probe-score.json').is_file())
    record=json.loads((root/'probe-score.json').read_text())
    rows=record['rows']
    s=record['stats']
    if s['name']!=name or len(rows)!=s['frames']:raise ValueError('identity/count')
    join=s.get('delay_join')
    if join is None:raise ValueError(f'{name} missing join clock')
    if any(c['differ']for c in s['checks']):raise ValueError(f'{name} bad capture')
    out=dict(run=name,engine=s['engine'],join=join,first=rows[0]['sec'],end=rows[-1]['sec'],
             dropped=s['dropped'],pose_errors=s['wrong_pose'],gaps=s['gaps_gt_100ms'],
             longest_gap=s['max_gap'],screenshots=len(s['checks']),frames=s['frames'])
    for k in criteria:
        out[k+'_hold_control']=s['sustained'][k]
        out[k+'_hold_join']=s['from_join'][k]
        for t in durations:
            lo,hi,unknown=integrate(rows,k,t)
            out[k+f'_{t}s_loss_lo']=lo
            out[k+f'_{t}s_loss_hi']=hi
            out[f'unknown_{t}s']=unknown
            samples=[r[k] for r in rows if t-.5<=r['sec']<=t]
            out[k+f'_{t}s_agreement']=round(sum(samples)/len(samples),6) if samples and rows[-1]['sec']>=t else ''
    return s['masks'],out

def main():
    p=argparse.ArgumentParser()
    p.add_argument('output',type=Path)
    p.add_argument('names',nargs='+')
    args=p.parse_args()
    clocks=[data(n)for n in args.names]
    if any(m!=clocks[0][0] for m,_ in clocks):raise ValueError('reference masks changed')
    with args.output.open('w',newline='') as f:
        w=csv.DictWriter(f,fieldnames=clocks[0][1].keys())
        w.writeheader()
        for _,r in clocks:
            w.writerow(r)
            print(r['run'],'join',round(r['join'],3),'lost',r['dropped'],'from join',
                  *[r[k+'_hold_join']for k in criteria[:4]],'16-block loss at 20s',r['far_16_20s_loss_lo'],r['far_16_20s_loss_hi'])

if __name__=='__main__':main()
