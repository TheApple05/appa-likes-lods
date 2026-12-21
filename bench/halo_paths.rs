// Replay nominal, uninterrupted request order. Arcs, bytes and structure
// exclusions are verified separately on native generated terrain.
type Key=(i32,i32);
fn path(batch:Key)->Vec<Key>{
    let (a,b)=batch;
    let mut seen=std::collections::HashSet::new();
    let mut positions=Vec::new();
    for (x,z) in decoration_order::vanilla_order((a+4,b+4),4){
        if x<a-1 || x>a+8 || z<b-1 || z>b+8{continue}
        for u in x-1..=x+1 {for v in z-1..=z+1 {
            if seen.insert((u,v)){positions.push((u,v));}
        }}
    }
    assert_eq!(positions.len(),144);positions
}
fn main(){
    let mut memo=std::collections::HashMap::new();
    let dir=std::path::PathBuf::from(std::env::args_os().nth(1).unwrap());
    for file in std::fs::read_dir(dir).unwrap().flatten(){
        let file=file.path();
        if file.extension().unwrap()!="txt"{continue;}
        let text=std::fs::read_to_string(&file).unwrap();
        let mut out=vec![];
        for line in text.lines(){
            let mut nums=line.split_whitespace().map(|v|v.parse::<i32>().unwrap());
            let b=(nums.next().unwrap(),nums.next().unwrap());
            for &(x,z)in memo.entry(b).or_insert_with(||path(b)).iter(){
                for num in [b.0,b.1,x,z]{out.extend_from_slice(&num.to_le_bytes());}
            }
        }
        std::fs::write(file.with_extension("path"),out).unwrap();
    }
    println!("{} distinct batches",memo.len());
}
