#[test]
    fn grid_mesh_sweep(){
        let path=std::path::PathBuf::from(std::env::var("MESH_RAW").unwrap());
        for dim in 0..3{
            let tiles=(0..100).map(|n|{
                let bytes=std::fs::read(path.join(format!("{dim}-{n:03}.raw"))).unwrap();
                let cols=crate::fixed::decode(&bytes,256).unwrap();
                (TileKey{x:0,z:0,level:n%10},cols)
            }).collect::<Vec<_>>();
            for (lo,hi) in [(0,6),(6,10)]{
                let generate=||{
                    tiles.iter().filter(|(k,_)|k.level>=lo && k.level<hi)
                        .map(|(key,cols)|mesh_columns(*key,cols,&FxHashSet::default(),None,material))
                        .collect::<Vec<_>>()
                };
                let mut hash=0xcbf29ce484222325u64;
                let mut quads=0;
                for tile in generate(){
                    for v in tile.solid.iter().chain(&tile.translucent){
                        for x in v.pos {
                            hash=(hash^u64::from(x.to_bits())).wrapping_mul(0x100000001b3);
                        }
                        hash=(hash^u64::from(v.layer)).wrapping_mul(0x100000001b3);
                        quads+=1;
                    }
                }
                let mut times=vec![];
                for _ in 0..9{
                    let now=std::time::Instant::now();
                    std::hint::black_box(generate());
                    times.push(now.elapsed().as_micros());
                }
                times.sort();
                println!("dim={dim} range={lo}..{hi} quads={} median_us={} hash={hash:016x}",quads/4,times[4]);
            }
        }
    }

    #[test]
    fn compare_shaded_geometry(){
        let path=std::path::PathBuf::from(std::env::var("MESH_RAW").unwrap());
        let mut tiles=Vec::new();
        for dim in 0..3 {
            for n in (0..100).step_by(10) {
                let bytes=std::fs::read(path.join(format!("{dim}-{n:03}.raw"))).unwrap();
                tiles.push(crate::fixed::decode(&bytes,256).unwrap());
            }
        }
        for smooth in [false,true]{
            let mut counts=(0,0,0,0);
            for grid in &tiles{
                let mesh=mesh_columns(TileKey{x:0,z:0,level:0},grid,&FxHashSet::default(),None,|s,d,p|{
                    let mut m=material(s,d,p);
                    m.occlusion=Occlusion::new(!matches!(s.state.0,2),smooth && s.state.0!=2 && d!=Direction::Down);
                    m
                });
                for q in mesh.solid.as_chunks::<4>().0 {
                    counts.0+=1;
                    let gradient=q.iter().any(|v|v.color!=q[0].color);
                    if gradient {counts.1+=1;}
                    if let Some(w)=crate::packed_probe::pack(q){
                        counts.2+=1;
                        assert_eq!(bytemuck::cast::<_,[[u32;6];4]>(*q),
                                   bytemuck::cast::<_,[[u32;6];4]>(crate::packed_probe::corners(w).unwrap()));
                    } else if gradient {counts.3+=1;}
                }
            }
            println!("dim=combined smooth={smooth} (total, gradients, compact, gradient spills)={counts:?}");
            assert_eq!(counts.3,0);
            assert_eq!(counts.1!=0,smooth);
        }
    }
