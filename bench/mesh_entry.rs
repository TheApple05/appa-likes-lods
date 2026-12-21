pub fn build(key: TileKey, columns: &[Column], neighbors: &[Column], cover: &FxHashSet<(i32,i32)>, styles:&[(u8,u8,bool)],shade:bool)->SectionMesh{
    mesh_columns_with_neighbors(key,columns,cover,None,neighbors,|s,d,_|{
        let (fluid,inset,casts)=styles.get(s.state.0 as usize).copied().unwrap_or((0,0,true));
        let opaque=fluid!=1;
        Material {
           faces:[Some(Paint{layer:(s.state.0 as u16)&8191,light:s.light,color:0xffee_ccaa-u32::from(d as u8)*0x10101,translucent:fluid==1,look:()}),None],
           fluid,opaque,inset,occlusion:Occlusion::new(casts,shade && opaque && fluid==0 && d!=Direction::Down)
        }
    })
}
