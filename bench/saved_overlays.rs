if c!=d {
    let (prior,current)=if j==0{(c,d)}else{(d,c)};
    assert_eq!(prior.surface,current.surface);
    let mut original:Vec<lod::Span>=Vec::new();
    for &block in &current.spans {
        let mut run=block;
        let name=assets.registry.state(run.state).unwrap().name.as_str();
        if lod::surface_flower(name){
            assert_eq!(run.max,run.min+1);
            assert!((0..=1).contains(&(i32::from(run.min)-prior.surface.unwrap().height)));
            assert!(prior.surface.unwrap().water.is_none());
            flower+=1;
            continue;
        }
        if lod::water_plant(name){
            run.state=assets.registry.default_state("minecraft:water").unwrap();
            wet+=(i32::from(run.max)-i32::from(run.min))as usize;
        }
        if let Some(last)=original.last_mut() && last.max==run.min &&
            (last.state,last.biome,last.light)==(run.state,run.biome,run.light) {
            last.max=run.max;
        } else {
            original.push(run);
        }
    }
    assert_eq!(prior.spans.as_slice(),original.as_slice(),"changed water, light, biome or terrain at {count}/{k}");
}
