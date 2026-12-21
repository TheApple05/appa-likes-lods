#[test]
fn coherent_gaps() {
    let mut counts = [[0;4];10];
    let path=std::path::PathBuf::from(std::env::var("MESH_RAW").unwrap());
    for n in 0..100 {
        let bytes=std::fs::read(path.join(format!("0-{n:03}.raw"))).unwrap();
        let cols=crate::fixed::decode(&bytes,256).unwrap();
        let samples=cols.iter().map(|column| (None,column.spans.iter().rev().map(|s| (s.min as i32,s.max as i32,s.state)).collect())).collect::<Vec<LodColumn>>();
        let level=n%10;
        let count=&mut counts[level];
        for (i,mut col) in cols.into_iter().enumerate(){
            let raw=col.clone();
            let old_height=col.spans.last().map(|s|s.max);
            if col.spans.windows(2).any(|p|p[0].max<p[1].min) {count[0]+=1;}
            let opening=supported_opening(&samples,i,16,1<<level);
            if opening.is_some() {count[1]+=1;}
            fill_under_surface(&mut col,opening,|s|s.0==89);
            assert_eq!(col.spans.last().map(|s|s.max),old_height);
            let gaps=col.spans.windows(2).filter(|p|p[0].max<p[1].min).map(|p|(p[0].max,p[1].min)).collect::<Vec<_>>();
            if !gaps.is_empty() {
                count[2]+=1;
                assert_eq!(gaps.as_slice(),&[opening.unwrap()]);
                assert!(raw.spans.windows(2).any(|p| (p[0].max,p[1].min)==gaps[0]));
            }
            if col.spans.windows(2).any(|p|p[0].max<p[1].min && p[0].state.0==89){count[3]+=1;}
        }
    }
    eprintln!("source, supported, retained, over water = {counts:?}");
}
