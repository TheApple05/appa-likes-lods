"""Paired elapsed time and thread cycles at the same seed, position and detail."""
import csv,json,statistics as st,sys,os
from pathlib import Path
lab=Path(os.environ.get("APPA_LAB",r"D:\AppaLOD"))
def summary(name):
    dest=lab/'results'/name
    args=json.loads((dest/'params.json').read_text())
    report=[]
    for dim in args['dimensions'].split(','):
        for mode in args['modes'].split(','):
            raw=[]
            for seed in args['seeds'].split(','):
                rows=list(csv.DictReader((dest/f'{dim}-{mode}-{seed}.csv').open()))
                assert len(rows)==args['tiles']*len(args['levels'].split(','))
                for row in rows:
                    row['seed']=seed
                raw.extend(rows)
            for low,high in [(0,6),(7,22)]+[(int(x),int(x)) for x in args['levels'].split(',')]:
                sel=[r for r in raw if low<=int(r['level'])<=high]
                if not sel: continue
                item=dict(world=dim,mode=mode,lo=low,hi=high,n=len(sel))
                for clock in ['ns','cycles']:
                    a=[int(r['a_'+clock]) for r in sel]
                    b=[int(r['b_'+clock]) for r in sel]
                    item[clock+'_before']=round(st.median(a))
                    item[clock+'_after']=round(st.median(b))
                    item[clock+'_median']=round(st.median(y/x for x,y in zip(a,b)),4)
                    item[clock+'_sum_ratio']=round(sum(b)/sum(a),4)
                    item[clock+'_wins']=sum(y<x for x,y in zip(a,b))
                    for order in ('ab','ba'):
                        subset=[y/x for x,y,row in zip(a,b,sel) if row['order']==order]
                        item[clock+'_'+order]=round(st.median(subset),4) if subset else None
                report.append(item)
                if low!=high:
                    print(dim,mode,low,high,len(sel),'cycles',item['cycles_median'],item['cycles_ab'],item['cycles_ba'],'elapsed',item['ns_median'],'faster',item['ns_wins'])
    (dest/'measures.json').write_text(json.dumps(report,indent=2))
if __name__=="__main__":
    for a in sys.argv[1:]: summary(a)
