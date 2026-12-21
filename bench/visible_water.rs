use std::{fs,env,collections::BTreeMap,hint::black_box};
struct Mesh {indices:Option<(u32,u32)>, sort:u64, unused:[u64;40], draw:u64}
struct Tile<M>{mesh:Box<M>, previous:Option<Box<M>>,unused:[u64;6]}
impl Tile<Mesh> {
    fn drawn(&self)->&Mesh {self.previous.as_ref().unwrap_or(&self.mesh)}
    fn drawn_mut(&mut self)->&mut Mesh {self.previous.as_mut().unwrap_or(&mut self.mesh)}
}
#[inline(never)]
fn pass<const K:usize>(tiles:&mut Tiles<Mesh>, visible:&mut [Visible], ix:&mut Vec<usize>, events:&mut Vec<(usize,u32,u32)>) -> u64 {
    events.clear();
    ix.clear();
    let mut sum=0u64;
    for (i,v) in visible.iter_mut().enumerate(){
        let tile=tiles.get(&v.key).unwrap();
        let s=tile.drawn();
        if K==1 {v.translucent=s.indices.is_some();}
        if K==2 && s.indices.is_some(){ix.push(i);}
        sum=sum.wrapping_add(s.draw);
    }
    std::hint::black_box(&sum);
    let mut add=|i:usize,v:&Visible|{
        let mesh=tiles.get_mut(&v.key).unwrap().drawn_mut();
        if let Some((a,b))=mesh.indices {
            mesh.sort=mesh.sort.wrapping_add(1);
            events.push((i,a,b));
        }
    };
    if K!=2 {
        for (i,v) in visible.iter().enumerate() {
            if K==1 && !v.translucent {continue}
            add(i,v);
        }
    }else{
        for &i in ix.iter(){add(i,&visible[i]);}
    }
    sum
}
fn main(){
    let mut entries=BTreeMap::new();
    let mut rng=522698411_u64;
    let mut rand=||{rng^=rng<<13;rng^=rng>>7;rng^=rng<<17;rng};
    for line in fs::read_to_string(env::args().nth(1).unwrap()).unwrap().lines() {
        let [x,z,range,tx,tz,l]:[i32;6]=line.split(',').map(|s|s.parse().unwrap()).collect::<Vec<_>>().try_into().unwrap();
        entries.entry((range,x,z)).or_insert_with(Vec::new).push(TileKey{x:tx,z:tz,level:l as u8});
    }
    let mut checks=0u64;
    println!("visible bytes={} plans={}",size_of::<Visible>(),entries.len());
    for ratio in [0,10,25,50,80,100]{
        let mut med=[0u64;3];
        let mut missed=[0u64;3];
        for (&(range,x,z),keys) in &entries{
            for partial in [false,true]{
                let mut map:Tiles<Mesh>=Tiles::default();
                let mut visible=Vec::new();
                let mut expected=Vec::new();
                let mut mesh=|r:u64|Box::new(Mesh{indices:(r%100<ratio).then_some(((r>>32)as u32,r as u32)),sort:0,unused:[0;40],draw:r.rotate_left(29)});
                for &key in keys {
                    let r=rand();
                    let tile=Tile{mesh:mesh(r),previous:(rand()%11==0).then(||mesh(rand())),unused:[0;6]};
                    let group=if let Some(coord)=cell(key){&mut map.fine.entry(coord).or_insert_with(||Cell{tiles:Default::default(),bounds:[0;3]}).tiles}else{&mut map.coarse};
                    group.insert(key,tile);
                    let w=key.size()as f64;
                    let dx=(key.x as f64+0.5)*w-x as f64;
                    let dz=(key.z as f64+0.5)*w-z as f64;
                    if partial && dx.abs()>dz+0.8*w {continue}
                    let distance=(dx*dx+dz*dz).to_bits();
                    visible.push(Visible{key,distance,origin:[dx as f32,0.,dz as f32],fade:0,old:rand()%2==0,translucent:false});
                }
                visible.sort_unstable_by_key(|v|(v.distance,v.key));
                let len=visible.len();
                let mut out=Vec::with_capacity(len);
                let mut ix=Vec::with_capacity(len);
                let control=pass::<0>(&mut map,&mut visible,&mut ix,&mut expected);
                let mut times:[Vec<u64>;3]=std::array::from_fn(|_|Vec::new());
                for rep in 0..21 {
                    for j in 0..3{
                        let i=(j+rep)%3;
                        let f=[pass::<0>,pass::<1>,pass::<2>][i];
                        let start=cycles();
                        let actual=black_box(f(black_box(&mut map),black_box(&mut visible),&mut ix,&mut out));
                        let dur=cycles()-start;
                        assert_eq!(actual,control);
                        assert_eq!(out,expected);
                        times[i].push(dur);
                        checks+=len as u64;
                    }
                }
                let clock=times.map(|mut t|{t.sort_unstable();t[t.len()/2]});
                for (i,c) in clock.into_iter().enumerate(){med[i]+=c;missed[i]+=u64::from(c>clock[0])}
            }
        }
        println!("water={ratio}% medians={med:?} flag={:.4} list={:.4} losses={missed:?}",med[1]as f64/med[0] as f64,med[2]as f64/med[0]as f64);
    }
    println!("verified {checks} tile lookups");
}
