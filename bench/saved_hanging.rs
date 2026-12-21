if c!=d {
    let (prior,current)=if j==0{(c,d)}else{(d,c)};
    assert_eq!(prior.surface,current.surface);
    let mut original=Vec::new();
    for &block in &current.spans {
        let name=assets.registry.state(block.state).unwrap().name.as_str();
        if matches!(name,"minecraft:vine"|"minecraft:pale_hanging_moss") {
            assert_eq!(block.light&0x0f0f,0,"sublevel light tag in {name}");
            strands+=usize::try_from(block.max-block.min).unwrap();
        }else{
            original.push(block);
        }
    }
    assert_eq!(prior.spans.as_slice(),original.as_slice(),"changed water, light, biome or terrain at {count}/{k}");
}
