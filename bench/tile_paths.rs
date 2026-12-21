#[test]
fn export_tile_paths() {
    use std::io::Write;
    let mut buf=std::io::BufWriter::new(std::fs::File::create(std::env::current_exe().unwrap().with_file_name("tiles.csv")).unwrap());
    for camera in [[0,0],[101,127],[-49288,652],[-29999980,29999984]] {
        for distance in [32,64,256,1024,4096,MAX_CHUNKS] {
            let plan=Plan::new(camera,12,distance);
            let mut leaves=0;
            for k in plan.nodes.iter().filter(|k| !plan.split.contains(k)) {
                if k.reach(camera)<(12*16i64).pow(2){continue}
                writeln!(buf,"{},{},{},{},{},{}",camera[0],camera[1],distance,k.x,k.z,k.level).unwrap();
                leaves+=1;
            }
            println!("{camera:?} d={distance} leaves={leaves}");
        }
    }
    buf.flush().unwrap();
}
