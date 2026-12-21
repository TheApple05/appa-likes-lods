"""Build candidate reductions in memory for paired, exact output and thread cycle tests."""
from pathlib import Path
import sys,os
def trial(s,selection):
    def once(a,b):
        nonlocal s
        if s.count(a)!=1:raise ValueError((a,s.count(a)))
        s=s.replace(a,b)
    if 'ring' in selection:
        begin=s.index('    let mut floor = i16::MAX;',s.index("fn ordered_events<"))
        end=s.index('    events.resize(',begin)
        first='''    let mut floor = i16::MAX;
    let mut ceiling = i16::MIN;
    let mut counts = [(0u32,0i32);512];
    let at=|y:i16| (i32::from(y)-MIN_Y)as usize & 511;
    for dz in z..z+width {
        for dx in x..x+width {
            let spans=get(dx,dz);
            for span in spans {
                if hanging.contains(span.state){return false;}
                floor=floor.min(span.min);
                ceiling=ceiling.max(span.max);
                let (l,h)=(at(span.min),at(span.max));
                counts[l].0+=1;
                counts[l].1+=1;
                counts[h].0+=1;
                counts[h].1-=1;
            }
        }
    }
    if floor>ceiling {events.clear();return true}
    let limit=(i32::from(ceiling)-i32::from(floor))as usize;
    if limit>=512{return false}
    let majority=(width*width/2)as i32;
    let mut next=0;
    let mut occupied=0;
    let mut prepare=|slots:&mut [(u32,i32)]|{
        for (slot,density) in slots {
            let size=*slot;
            *slot=next;
            next+=size;
            let above=occupied+*density;
            *density=i32::from(occupied>majority || above>majority);
            occupied=above;
        }
    };
    let start=at(floor);
    let end=start+limit+1;
    prepare(&mut counts[start..end.min(512)]);
    if end>512 {prepare(&mut counts[..end-512])}
    counts[start].1=1;
'''
        if 'last' in selection:
            first=first.replace('            for span in spans {','''            if let (Some(first),Some(last))=(spans.first(),spans.last()){
                floor=floor.min(first.min);
                ceiling=ceiling.max(last.max);
            }
            for span in spans {''').replace('                floor=floor.min(span.min);\n                ceiling=ceiling.max(span.max);','')
        s=s[:begin]+first+s[end:]
    if 'fold' in selection:
        once('''    for event in events.iter() {
        let (y, material, change) = (event.y, event.material, i32::from(event.change));''','''    let mut all = events.iter().peekable();
    while let Some(event) = all.next() {
        let (y, material, mut change) = (event.y, event.material, i32::from(event.change));
        while let Some(next) = all.next_if(|n| n.y == y && n.material == material && n.rooted == event.rooted) {
            change += i32::from(next.change);
        }
        if change == 0 { continue; }''')
    if 'flat' in selection:
        begin=s.index('    let mut floor = i16::MAX;',s.index("fn ordered_events<"))
        end=s.index('    true\n}',begin)
        t=s[begin:end]
        sections=t.split('    for dz in z..z + width {\n        for dx in x..x + width {')
        assert len(sections)==4
        second=sections[2].replace('get(dx, dz)','spans').replace('        }\n    }','    }',1)
        third=sections[3].replace('get(dx, dz)','spans').replace('        }\n    }','    }',1)
        first=sections[1].replace('let spans = get(dx, dz);','let spans = get(dx, dz);\n            grid.push(spans);')
        init='let mut grid=Vec::with_capacity(width*width);' if 'heap' in selection else 'let mut grid=smallvec::SmallVec::<[&[Span];256]>::new();'
        t=sections[0]+'    '+init+'\n    for dz in z..z + width {\n        for dx in x..x + width {'+first+'    for &spans in grid.iter() {'+second+'    for &spans in grid.iter() {'+third
        s=s[:begin]+t+s[end:]
    if 'peek' in selection:
        once('    if let Some(index) = votes.iter().position(|v| v.material == material) {','''    if !votes.is_empty() && votes[0].material==material {
        let v=&mut votes[0];
        v.total+=change;v.rooted+=rooted;
        if v.total==0 && v.rooted==0 {votes.swap_remove(0);}
        return;
    }
    if let Some(index) = votes.iter().position(|v| v.material == material) {''')
    if 'fast' in selection:
        once('''            } else {
                votes
                    .iter()
                    .filter(|vote| dense''','''            } else if let [v]=votes.as_slice(){
                (dense || (v.rooted>0 && v.total==v.rooted)).then_some((BlockStateId((v.material>>16)as u32),v.material as u16))
            } else {
                votes
                    .iter()
                    .filter(|vote| dense''')
    if 'rows' in selection:
        once('    let mut counts = [(0u32, 0i32); 512];','''    let mut counts = [(0u32, 0i32); 512];
    let mut used=[0u64;8];''')
        once('                counts[l].0 += 1;','''                used[l>>6] |= 1 << (l&63);
                used[h>>6] |= 1 << (h&63);
                counts[l].0 += 1;''')
        once('    for (slot, density) in &mut counts[..=limit] {','''    for (word,&starts) in used.iter().enumerate().take((limit>>6)+1) {
        let mut hot=starts;
        while hot!=0 {
            let slot_id=(word<<6)+hot.trailing_zeros() as usize;
            hot&=hot-1;
            let (slot,density)=&mut counts[slot_id];''')
        once('    counts[0].1 = 1;', '    }\n    counts[0].1 = 1;')
    if 'reuse' in selection:
        once('    events.resize(\n        next as usize,','    if events.len() < next as usize {\n    events.resize(\n        next as usize,')
        once('''            rooted: false,
        },
    );''','''            rooted: false,
        },
    );
    }''')
        once('fn ordered_events<', 'fn ordered_events<')
        pos=s.index("fn ordered_events<")
        end=s.index("    true\n}",pos)
        s=s[:pos]+s[pos:end].replace(') -> bool {',') -> Option<usize> {',1).replace('return false','return None').replace('return true','return Some(0)')+'    Some(next as usize)'+s[end+8:]
        once('    if !ordered_events(&get_spans, x, z, width, events, hanging) {','''    let len=if let Some(n)=ordered_events(&get_spans,x,z,width,events,hanging){n}else{''')
        once('''        events.sort_unstable_by_key(|event| event.y);
    }
    let mut emitted''','''        events.sort_unstable_by_key(|event| event.y);
        events.len()
    };
    let events=&events[..len];
    let mut emitted''')
    if 'dark' in selection:
        once('    let mut block = [0i32; 16];','    let mut block = [0i32; 16];\n    let mut seen = 0u16;')
        once('block.iter().rposition(|&n| n > 0).unwrap_or(0)', '(if seen<4096 {0} else {block.iter().rposition(|&n| n > 0).unwrap_or(0)})')
        once('        block[usize::from((material.2 >> 12) & 15)] += change;','''        seen |= material.2;
        block[usize::from((material.2 >> 12) & 15)] += change;''')
        if 'both' in selection:
            once('sky.iter().rposition(|&n| n > 0).unwrap_or(0)', '(if seen&0xf0==0 {0} else {sky.iter().rposition(|&n| n > 0).unwrap_or(0)})')
    for key,shift in [('block',12),('sky',4)]:
        if key not in selection:continue
        decl=f'    let mut {key} = [0i32; 16];'
        if 'top' in selection:
            once(decl,decl+f'\n    let mut {key}_top = 0usize;')
            once(f'{key}.iter().rposition(|&n| n > 0).unwrap_or(0)', f'{key}_top')
            once(f'        {key}[usize::from((material.2 >> {shift}) & 15)] += change;',f'''        let at=usize::from((material.2 >> {shift}) & 15);
        if at!=0 {{
            {key}[at]+=change;
            {key}_top={key}_top.max(at);
            if at=={key}_top && {key}[at]==0 {{
                {key}_top={key}[..at].iter().rposition(|&n| n > 0).unwrap_or(0);
            }}
        }}''')
            continue
        once(decl,decl+f'\n    let mut {key}_mask = 1u32;')
        once(f'{key}.iter().rposition(|&n| n > 0).unwrap_or(0)', f'((31-{key}_mask.leading_zeros()) as usize)')
        if 'xor' in selection:
            code=f'''        let at=(material.2 >> {shift}) & 15;
        let n=&mut {key}[usize::from(at)];
        let was=*n;
        *n+=change;
        {key}_mask^=(u32::from((was==0)|(*n==0))<<at)&!1;'''
            if 'ifnz' in selection:code=code.replace('let n=', 'if at!=0 {let n=').replace('&!1;', ';}')
            once(f'        {key}[usize::from((material.2 >> {shift}) & 15)] += change;',code)
            continue
        once(f'        {key}[usize::from((material.2 >> {shift}) & 15)] += change;',f'''        let at=(material.2 >> {shift}) & 15;
        if at!=0 {{
            let n=&mut {key}[usize::from(at)];
            *n+=change;
            let bit = 1 << at;
            {key}_mask=({key}_mask & !bit) | (u32::from(*n>0)<<at);
        }}''')
    if 'light' in selection:
        once('    let mut block = [0i32; 16];','''    let mut block = [0i32; 16];
    let mut sky_mask = 1u32;
    let mut block_mask = 1u32;''')
        once('''                let light = (sky.iter().rposition(|&n| n > 0).unwrap_or(0) << 4)
                    | (block.iter().rposition(|&n| n > 0).unwrap_or(0) << 12);''','''                let light = ((31 - sky_mask.leading_zeros()) << 4)
                    | ((31 - block_mask.leading_zeros()) << 12);''')
        once('''        sky[usize::from((material.2 >> 4) & 15)] += change;
        block[usize::from((material.2 >> 12) & 15)] += change;''','''        if material.2 != 0 {
            let mut level = |counts: &mut [i32; 16], mask: &mut u32, at: u16| {
                if at != 0 {
                    let count = &mut counts[usize::from(at)];
                    *count += change;
                    let flag = 1 << at;
                    *mask = (*mask & !flag) | (u32::from(*count > 0) << at);
                }
            };
            level(&mut sky, &mut sky_mask, (material.2 >> 4) & 15);
            level(&mut block, &mut block_mask, (material.2 >> 12) & 15);
        }'''.replace('let mut level','let level'))
    if 'key' in selection:
        assert s.count('material: (BlockStateId, u16),')==2
        s=s.replace('material: (BlockStateId, u16),','material: u64,')
        once('std::cmp::Reverse((vote.material.0.0, vote.material.1))','std::cmp::Reverse(vote.material)')
        once('.map(|vote| vote.material)', '.map(|vote| (BlockStateId((vote.material >> 16) as u32), vote.material as u16))')
        once('let material = (material.0, material.1);','let material = (u64::from(material.0.0) << 16) | u64::from(material.1);')
    return s
if __name__=='__main__':
    filename=Path(__file__).with_name('detail_codec.py')
    body=filename.read_text()
    before="        pre+=body[body.index('/// One end of a column span'):body.index('/// Compact flat storage for a grid')]"
    assert before in body
    body=body.replace(before,'''        snippet=body[body.index('/// One end of a column span'):body.index('/// Compact flat storage for a grid')]
        if name=="new":
            snippet=trial(snippet,os.environ['APPA_REDUCE_TEST'])
        pre+=snippet''')
    exec(compile(body,str(filename),'exec'))
