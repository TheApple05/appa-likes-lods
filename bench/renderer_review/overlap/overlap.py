"""Generate the LOD overlap replay as an example in a disposable Horizon checkout."""
from pathlib import Path
import sys
examples = Path(sys.argv[1]) / 'crates/horizon-client-render/examples'
src = (examples/'scene_replay.rs').read_text(encoding='utf-8')
setup = src[src.index('use horizon_client_render::{'):src.index('    // Near sections first:')]
# Two distinguishable 16x16 layers suffice to exercise the same depth path.
setup = setup[:setup.index('    let root = o.root')] + r"""
    let one = [255u8; 4];
    let zero = [0u8; 4];
    let mut pixels = [248u8, 188, 90, 255].repeat(16 * 16);
    pixels.extend([80u8, 136, 224, 255].repeat(16 * 16));
    let mips = [horizon_client_render::mipmap::Settings::default(); 2];
    let mut renderer = pollster::block_on(Renderer::new(
        window, true, &pixels, 16, 16, 2, &mips, &[],
""" + setup[setup.index('        (&one[..], 1, 1),'):]
setup = setup.replace('Some(prepared),', 'None,').replace('    render.pixels.pack();', '')
app = src[src.index('struct App;'):src.index("/// The captured sections' keys")]
body = r'''
    use horizon_client_render::mesher::TerrainVertex;
    let plane = |key: TileKey, sprite: &str| {
        let mut mesh = SectionMesh::default();
        let layer = u16::from(sprite == "fine");
        let l = key.size() as f32;
        for [x, z] in [[0.,l], [l,l], [l,0.], [0.,0.]] {
            mesh.solid.push(TerrainVertex::tiled([x,64.,z], [x,l-z], layer, 0xffffff, 240));
        }
        mesh.note_sprite_layer(layer);
        mesh.finish_sprite_layers();
        mesh.sort_solid_for_lod();
        horizon_client_render::lod::packed::lay_out(&mut mesh);
        (key, mesh)
    };
    let mut publish = |renderer: &mut Renderer, level: u8, texture: &str| {
        renderer.queue_lods(vec![plane(TileKey {x:0,z:0,level}, texture)], vec![], None);
        renderer.upload_lods(Duration::from_secs(30));
        assert!(!renderer.lod_batch_pending());
    };
    let hud = HudBatch::scratch([width, height]);
    let sweep = |renderer: &mut Renderer, label: &str| -> Result<(),Box<dyn std::error::Error>> {
        for i in 0..24 {
            let mut frame = scene.frame(&hud);
            let yaw = -9.7 + i as f32 * 0.087;
            let pitch = 13.63 + i as f32 * 0.021;
            let camera = [2.37 + i as f64 * 0.046, 72.11, -24.4 + i as f64 * 0.021];
            frame.camera = camera.into();
            frame.eye = camera.into();
            frame.yaw = yaw;
            frame.pitch = pitch;
            frame.eye_rotation = [yaw, pitch];
            frame.fov_degrees = 21.;
            frame.cave_culling = false;
            frame.clouds = None;
            let path = std::env::current_dir()?.join(format!("{label}-{i:02}.png"));
            renderer.screenshot_result = None;
            renderer.screenshot = Some(ScreenshotRequest {path, size:None, scaled:false, background:false});
            for _ in 0..32 {
                renderer.render(&frame)?;
                if let Some(result) = renderer.screenshot_result.take() {
                    result?.save()?;
                    break;
                }
            }
            assert!(Path::new(&format!("{label}-{i:02}.png")).is_file());
        }
        println!("{label}: 24 frames");
        Ok(())
    };
    publish(&mut renderer, 1, "coarse");
    sweep(&mut renderer, "parent")?;
    // One fine quadrant is ready, the other three still depend on the parent.
    publish(&mut renderer, 0, "fine");
    sweep(&mut renderer, "both")?;
    renderer.clear_lods();
    publish(&mut renderer, 0, "fine");
    sweep(&mut renderer, "child")?;
    renderer.clear_lods();
    sweep(&mut renderer, "empty")?;
    Ok(())
}
'''
with (examples/'shoreline.rs').open('x', encoding='utf-8',newline='\n') as out:
    out.write('#![allow(unused)]\n'+setup+body+app)
