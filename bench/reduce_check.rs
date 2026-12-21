use std::{fs,env,time::Instant,path::Path};
#[derive(Default)]
struct Stats {samples:Vec<(u64,u64)>,cycles:Vec<(u64,u64)>,matches:usize}
fn check(index:usize,cols:&[Column],stats:&mut [Stats]){
    for (i,width) in [2,4,8,16].into_iter().enumerate(){
        let one=||time(||old::reduce(std::hint::black_box(cols),width));
        let two=||time(||new::reduce(std::hint::black_box(cols),width));
        let ((a,ca,before),(b,cb,after))=if (index+i)%4==0||(index+i)%4==3{(one(),two())}else{let t=two();(one(),t)};
        assert_eq!(before.1,after.1,"offsets differ width {width} chunk {index}");
        assert_eq!(before.0.len(),after.0.len());
        for (n,(x,y)) in before.0.iter().zip(after.0.iter()).enumerate(){
            assert_eq!(x,y,"width {width} chunk {index} span {n}");
        }
        let s=&mut stats[i];
        s.matches+=before.0.len();
        s.samples.push((a as u64,b as u64));
        s.cycles.push((ca,cb));
    }
}
fn report(stats:&[Stats]){
    let mut total=0;
    for (i,s) in stats.iter().enumerate(){
        let width=2<<i;
        total+=s.matches;
        let mut text=String::new();
        for sample in [&s.samples,&s.cycles] {
            let mut a:Vec<_>=sample.iter().map(|r|r.0).collect();a.sort_unstable();
            let mut b:Vec<_>=sample.iter().map(|r|r.1).collect();b.sort_unstable();
            let mut ratios:Vec<_>=sample.iter().map(|r|r.1 as f64/r.0.max(1)as f64).collect();
            ratios.sort_by(f64::total_cmp);
            let (m,h)=(a.len()/2,a.len()*99/100);
            text+=&format!(" {}->{} (p99 {}->{}) paired={:.4}",a[m]/1000,b[m]/1000,a[h]/1000,b[h]/1000,ratios[m]);
        }
        println!("width {width} n={} spans={} us and kcycles:{}",s.samples.len(),s.matches,text);
    }
    println!("all {total} spans matched");
}
fn main(){
    let args:Vec<_>=env::args().collect();
    let stride:usize=args[2].parse().unwrap();
    let mut paths:Vec<_>=fs::read_dir(Path::new(&args[1])).unwrap().filter_map(|r|{let p=r.unwrap().path();(p.extension()?=="hlod").then_some(p)}).collect();
    paths.sort();
    let mut n=0;
    let mut stats=Vec::from_iter((0..4).map(|_|Stats::default()));
    for p in paths {
        let file=fs::read(p).unwrap();
        let mut i=16;
        while i<file.len(){
            n+=1;
            let key=&file[i..i+12];
            let len=u32::from_le_bytes(file[i+12..i+16].try_into().unwrap())as usize;
            let record=&file[i+16..i+16+len];
            i+=16+len;
            if (n-1)%stride!=0 {continue;}
            let cols=before::unpack(key,record,256).unwrap();
            check(n,&cols,&mut stats);
        }
    }
    report(&stats);
    let mut seed=0x351423b7u32;
    let mut next=|| {seed^=seed<<13;seed^=seed>>17;seed^=seed<<5;seed};
    let mut art=Vec::from_iter((0..4).map(|_|Stats::default()));
    for k in 0..180{
        let mut cols=vec![Column::default();256];
        for c in &mut cols{
            let mut y=match k%4{0=>-511,1=>-30000,2=>-64,_=>31000};
            y+=(next()%6)as i16;
            for _ in 0..next()%43{
                let gap=if next()%4==0{(next()%13)as i16}else{0};
                let extent=1+(next()%12)as i16;
                y+=gap;
                c.spans.push(Span{min:y,max:y+extent, state:BlockStateId(next()%25),biome:(next()%5)as u16,light:next()as u16});
                y+=extent;
            }
        }
        check(k,&cols,&mut art);
    }
    println!("mixed signed positions and sparsity");
    report(&art)
}
