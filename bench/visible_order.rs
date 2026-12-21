use std::{env,fs,collections::BTreeMap,hint::black_box};

#[inline(always)]
fn bucket<const N:usize,const SHIFT:u32,const MIN:u32>(bits:u64)->usize {
    (bits>>SHIFT).saturating_sub(((1023+MIN as u64)<<52)>>SHIFT).min(N as u64-1) as usize
}
fn before(out:&mut [Visible]) {
    out.sort_unstable_by_key(|v| (v.distance,v.key));
}
fn then(out:&mut [Visible]) {
    out.sort_unstable_by(|a,b|a.distance.cmp(&b.distance).then_with(||a.key.cmp(&b.key)));
}
fn scatter<const N:usize,const SHIFT:u32>(out:&mut [Visible],temp:&mut Vec<Visible>) {
    if out.len()<256{return then(out)}
    let mut next=[0u32;N];
    for v in out.iter() {next[bucket::<N,SHIFT,12>(v.distance)]+=1}
    let mut sum=0;
    for n in &mut next {let prev=*n;*n=sum;sum+=prev;}
    temp.resize(out.len(),out[0]);
    for &v in out.iter(){let b=bucket::<N,SHIFT,12>(v.distance);temp[next[b] as usize]=v;next[b]+=1;}
    let mut offset=0;
    for end in next {
        let end=end as usize;
        if end > offset+1 {then(&mut temp[offset..end]);}
        offset=end;
    }
    out.copy_from_slice(temp);
}
fn spread<const N:usize>(data:&mut Vec<Visible>,temp:&mut Vec<Visible>){
    if data.len()<200{return then(data)}
    let (lo,hi)=data.iter().fold((u64::MAX,0u64),|(lo,hi),v|(lo.min(v.distance),hi.max(v.distance)));
    let shift=(hi-lo).checked_ilog2().unwrap_or(0).saturating_sub(N.ilog2()-1);
    let bin=|v:&Visible|((v.distance-lo)>>shift) as usize;
    let mut next=[0u32;N];
    for v in data.iter(){next[bin(v)]+=1}
    let mut sum=0;
    for n in &mut next{let prev=*n;*n=sum;sum+=prev;}
    temp.resize(data.len(),data[0]);
    for &v in data.iter(){let b=bin(&v);temp[next[b] as usize]=v;next[b]+=1}
    let mut offset=0;
    for end in next {
        let end=end as usize;
        if end > offset+1 {then(&mut temp[offset..end]);}
        offset=end;
    }
    std::mem::swap(temp,data);
}
fn main() {
    visible_order_is_exact_for_ties_and_extreme_distance_ranges();
    let mut entries=BTreeMap::new();
    let mut rng=523973_u64;
    let mut rand=|| {rng^=rng<<13;rng^=rng>>7;rng^=rng<<17;rng};
    for line in fs::read_to_string(env::args().nth(1).unwrap()).unwrap().lines() {
        let [x,z,range,tx,tz,l]:[i32;6]=line.split(',').map(|s|s.parse().unwrap()).collect::<Vec<_>>().try_into().unwrap();
        let k=TileKey{x:tx,z:tz,level:l as u8};
        entries.entry((range,x,z)).or_insert_with(Vec::new).push(k);
    }
    const M:usize=10;
    let mut all=BTreeMap::new();
    let mut checks=0;
    for ((range,x,z),tiles) in entries {
        for variant in 0..4 {
            let mut data=Vec::new();
            for key in &tiles {
                let w=(16<<key.level) as f64;
                let dx=(key.x as f64+0.5)*w-x as f64;
                let dz=(key.z as f64+0.5)*w-z as f64;
                if variant==1 && dx.abs()>dz+0.8*w {continue}
                if variant==2 && dx.abs()*3. > dz+2.0*w {continue}
                let y=match variant {0=>0.,3=>5500.,_=>((rand()%256) as f64)-125.};
                let distance=(dx*dx+dz*dz+y*y).to_bits();
                data.push(Visible{key:*key,distance,origin:[dx as f32,y as f32,dz as f32],fade:rand()as u32,old:rand()%3==0});
            }
            if data.is_empty(){continue}
            for i in 0..data.len(){let j=rand() as usize%data.len();data.swap(i,j);}
            let n=data.len();
            let mut good=data.clone();
            before(&mut good);
            let mut out=good.clone();
            let mut temp=Vec::with_capacity(n);
            let mut ts:[Vec<u64>;M]=std::array::from_fn(|_|vec![]);
            for rep in 0..31{
                for j in 0..M{
                    let i=(j+rep)%M;
                    out.copy_from_slice(&data);
                    temp.clear();
                    let o=black_box(&mut out[..]);
                    let start=cycles();
                    match i{
                        0=>before(o),
                        1=>then(o),
                        2=>spread::<256>(&mut out,&mut temp),
                        3=>spread::<512>(&mut out,&mut temp),
                        4=>spread::<1024>(&mut out,&mut temp),
                        5=>spread::<2048>(&mut out,&mut temp),
                        6=>spread::<4096>(&mut out,&mut temp),
                        7=>scatter::<1024,48>(o,&mut temp),
                        8=>scatter::<2048,47>(o,&mut temp),
                        9=>candidate(&mut out,&mut temp),
                        _=>unreachable!()
                    }
                    black_box(&out);
                    let dt=cycles()-start;
                    if rep>=1{ts[i].push(dt);}
                    assert_eq!(out,good);
                    checks+=n;
                }
            }
            let med=ts.map(|mut v|{v.sort_unstable();v[v.len()/2]});
            let t=all.entry((range,variant)).or_insert([0u64;M+1]);
            t[0]+=n as u64;
            for j in 0..M {t[j+1]+=med[j];}
        }
    }
    for ((range,variant),stats) in &all {println!("{range},{variant},{}",stats.map(|s|s.to_string()).join(","));}
    println!("Matched {checks} records of {} bytes",size_of::<Visible>());
}
