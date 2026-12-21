// Include the actual renderer function before this file. Cover ties,
// missing instances, empty sections, unusual tier ratios and OIT order.
use std::{time::Instant,hint::black_box};
type D=(u64,usize,[u32;5],(u32,Option<u32>));
type Draws=(Vec<[u32;5]>,Vec<(u32,Option<u32>)>);
fn before(items:&mut [D],n:usize,s:usize,old:&[bool],oit:bool,out:&mut Draws) {
    if !oit&&items.len()>s {
        items.sort_unstable_by_key(|&(d,i,..)| {
            let tier=if i<n{0}else if old[i-n]{2}else{1};
            (tier,std::cmp::Reverse(d),std::cmp::Reverse(i))
        });
    }
    for &(_,_,q,p) in items.iter() {out.0.push(q);out.1.push(p);}
}
fn after(items:&[D],n:usize,s:usize,old:&[bool],oit:bool,out:&mut Draws) {
    let (near,far)=items.split_at(if oit{items.len()}else{s});
    emit_water(near,far,|&(_,i,..)|old[i-n],|&(_,_,q,p)|{out.0.push(q);out.1.push(p)});
}
fn main(){
    let mut total=0;
    for (n,k) in [(0,0),(300,0),(0,8),(4096,1024),(2048,4096),(3400,9400),(6500,25000)] {
        for style in [0,1,2,3,4] {
            let mut seed=5u64;
            let mut rand=|| {seed^=seed<<13;seed^=seed>>7;seed^=seed<<17;seed};
            let mut near=Vec::new();let mut far=Vec::new();let mut old=Vec::new();
            for i in 0..n+k {
                if i>=n {old.push(match style{0=>false,1=>rand()%8==0,2=>rand()%2==0,_=>true});}
                if rand()%5==0{continue;}
                let j=if i>=n{i-n}else{i};
                let d=(j/6)as u64;
                let q=(d,i,[rand()as u32,1,rand()as u32,i as u32,i as u32],((rand()&7)as u32,Some((rand()&7)as u32)));
                if i>=n {far.push(q);}else{near.push(q);}
            }
            let s=near.len();
            near.reverse(); near.extend(far);
            let oit=style==4;
            let loops=if n+k<1000{200}else{60};
            let mut timings=[vec![],vec![]];
            let mut outs:[Draws;2]=std::array::from_fn(|_|Default::default());
            let mut input=near.clone();
            for rep in 0..loops {
                for pos in 0..2 {
                    let t=(rep+pos)%2;
                    let out=&mut outs[t];
                    out.0.clear();out.1.clear();
                    input.copy_from_slice(&near);
                    let now=cycles();
                    if t==0{before(black_box(&mut input),n,s,&old,oit,out);}
                    else{after(black_box(&input),n,s,&old,oit,out);}
                    black_box(&out);
                    timings[t].push(cycles()-now);
                }
                assert_eq!(outs[0],outs[1]);
                total+=near.len();
            }
            let med=timings.map(|mut v|{v.sort_unstable();v[v.len()/2]});
            println!("visible={n}+{k} style={style} draws={} cycles={} -> {} ratio={:.3}",near.len(),med[0],med[1],(med[1]as f64)/(med[0]as f64));
        }
    }
    println!("all {total} matched")
}
