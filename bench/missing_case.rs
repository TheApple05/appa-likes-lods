#[derive(Clone,Default)]
struct Queue {
    detail_masks: FxHashMap<TileKey,[u64;4]>,
    full: FxHashSet<(i32,i32)>,
}
#[test]
fn compare_lookup_cost(){
    for level in 0..=DETAIL_LEVEL{
        for mode in [0,1,2] {
            let mut slots=vec![];
            let mut sample=Queue::default();
            let count=1088;
            for i in 0..count {
                let key=TileKey{x:i%32-16,z:i/32-19,level};
                slots.push((true,i,key));
                let bits=if mode==0{[0;4]}else if mode==1{
                    [i as u64*0x1d905404b1a7u64,0x75accc35a6dbcd00,0x1111eeeebbee7799,0x0032000034000f02]
                }else{
                    let mut m=[u64::MAX;4];
                    m[(i%4)as usize]^=1<<((i*7)%64);
                    m
                };
                sample.detail_masks.insert(key,bits);
                if i%5==0{sample.full.insert((key.x<<level,key.z<<level));}
            }
            let mut samples=vec![];
            let mut cycles=vec![];
            for i in 0..72 {
                let mut a=sample.clone();let mut b=sample.clone();
                let aa=slots.clone();let bb=slots.clone();
                let one=||time(||a.old(std::hint::black_box(aa)));
                let two=||time(||b.new(std::hint::black_box(bb)));
                let ((x,cx,u),(y,cy,v))=if i%4==0||i%4==3 {(one(),two())}else{let w=two();(one(),w)};
                assert_eq!(u,v);
                assert_eq!(a.detail_masks,b.detail_masks);
                samples.push((x,y));cycles.push(cy as f64/cx as f64);
            }
            let mut a:Vec<_>=samples.iter().map(|s|s.0).collect();
            let mut b:Vec<_>=samples.iter().map(|s|s.1).collect();
            a.sort();b.sort();cycles.sort_by(f64::total_cmp);
            println!("level={level} fill={mode} median ns {}->{} paired cycles {:.4}",a[36],b[36],cycles[36]);
        }
    }
}
