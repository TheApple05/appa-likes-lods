
    let mode = std::env::var("LOD_CASE").unwrap_or_else(|_| "handoff".into());
    let handoff = mode == "handoff" || mode == "reverse" || mode == "full";
    let (camera,yaw,pitch,fov) = if handoff {
        ([16.,96.,16.], 0., 90., 43.)
    } else if mode == "sample" {
        ([16.,96.,304.], 0., 90., 61.)
    } else if mode.starts_with("tint") {
        ([8.,79.,0.5], 0., 64., 65.)
    } else if mode.starts_with("water") {
        ([15.5,70.5,-4.5], 31., 19., 65.)
    } else {
        ([15.5,70.5,-4.5], 31., 13., 65.)
    };
    let hud = HudBatch::scratch([width, height]);
    let mut frame = scene.frame(&hud);
    frame.camera = camera.into();
    frame.eye = camera.into();
    frame.yaw = yaw;
    frame.pitch = pitch;
    frame.eye_rotation = [yaw, pitch];
    frame.fov_degrees = fov;
    frame.cave_culling = false;
    frame.clouds = None;
    let shot = |renderer: &mut Renderer, label:&str| -> Result<(),Box<dyn std::error::Error>> {
        let path = std::env::current_dir()?.join(format!("{mode}-{label}.png"));
        renderer.screenshot_result = None;
        renderer.screenshot = Some(ScreenshotRequest { path,size:None, scaled:false, background:false });
        for _ in 0..32 {
            renderer.render(&frame)?;
            if let Some(result) = renderer.screenshot_result.take() {
                result?.save()?;
                println!("{mode}-{label}.png");
                return Ok(());
            }
        }
        Err("screenshot was not saved".into())
    };
    let budget = Duration::from_secs(30);
    if handoff {
        use horizon_client_render::mesher::TerrainVertex;
        let key = |x,z,level| TileKey{x,z,level};
        let plane = |key:TileKey, sprite:&str| {
            let mut mesh = SectionMesh::default();
            let layer = *render.sprite_layers.get(sprite)
                .or_else(||render.sprite_layers.get(&format!("minecraft:{sprite}"))).expect("texture") as u16;
            let l = key.size() as f32;
            for [x,z] in [[0.,l],[l,l],[l,0.],[0.,0.]] {
                mesh.solid.push(TerrainVertex::tiled([x,64.,z],[x,l-z],layer,0xffffff,240));
            }
            mesh.note_sprite_layer(layer);
            mesh.finish_sprite_layers();
            mesh.sort_solid_for_lod();
            horizon_client_render::lod::packed::lay_out(&mut mesh);
            (key,mesh)
        };
        let parent = key(0,0,1);
        let child = key(0,0,0);
        let children = if mode=="full" {vec![child,key(0,1,0),key(1,0,0),key(1,1,0)]} else {vec![child]};
        shot(&mut renderer,"empty")?;
        renderer.queue_lods(children.iter().map(|&k|plane(k,"block/stone")).collect(),vec![],None);
        renderer.upload_lods(budget);
        shot(&mut renderer,"from")?;
        renderer.queue_lods(vec![plane(parent,"block/sand")],children,None);
        renderer.upload_lods(budget);
        if mode=="reverse" {
            renderer.queue_lods(vec![plane(child,"block/stone"),plane(key(30,30,0),"block/stone")],vec![parent],None);
            renderer.upload_lods(Duration::ZERO);
        }
        shot(&mut renderer,"first")?;
        std::thread::sleep(Duration::from_millis(650));
        renderer.upload_lods(budget);
        shot(&mut renderer,"settled")?;
    } else if mode == "sample" {
        sample_probe(&root, Arc::new(assets), Arc::new(render), &mut renderer, shot)?;
    } else {
        let tiles = fixtures(&root, Arc::new(assets), Arc::new(render), &mode);
        assert!(!tiles.is_empty());
        renderer.queue_lods(tiles,vec![],None);
        renderer.upload_lods(budget);
        renderer.render(&frame)?;
        shot(&mut renderer,"view")?;
    }
    Ok(())
}
