"""Run the actual WGSL corner decoder on the host GPU. No window or graphics state is shared."""
from pathlib import Path
import sys,os,json,subprocess
root=Path.cwd()
lab=Path(os.environ['CARGO_TARGET_DIR']).parent
deps=lab/'target/fast/deps'
fp=deps.parent/'.fingerprint'
render=os.environ.get('HORIZON_RENDER_BASE','7441ad5a21cc63f0')
meta=json.loads((fp/f'horizon-client-render-{render}'/'lib-horizon_client_render.json').read_text())
args=['rustc','--edition=2024','--test','-C','opt-level=2','-L','dependency='+str(deps)]
for dep in ['horizon_client_render','bytemuck','wgpu','pollster','naga','flate2','log']:
    if dep=='horizon_client_render':suffix=render
    elif dep=='pollster':
        files=list(deps.glob('libpollster-*.rlib'))
        assert len(files)==1
        suffix=files[0].stem.split('-')[-1]
    else:
        value=next(d[-1] for d in meta['deps'] if d[1]==dep)
        matches=[p for p in fp.glob(dep.replace('_','-')+'-*/lib-'+dep)
            if int.from_bytes(bytes.fromhex(p.read_text()),'little')==value]
        if len(matches)!=1:raise RuntimeError([dep,matches])
        suffix=matches[0].parent.name.split('-')[-1]
    args+=['--extern',dep+'='+str(deps/f'lib{dep}-{suffix}.rlib')]
for output in (deps.parent/'build').glob('*/output'):
    for line in output.read_text(errors='replace').splitlines():
        if 'rustc-link-search=' in line:args+=['-L',line.split('rustc-link-search=',1)[1]]
src=root/'crates/horizon-client-render/src'
if __name__=='__main__':
    test=lab/(sys.argv[1]+'.rs')
    head='use horizon_client_render::mesher;\nmod far {\n'+(src/'lod/packed.rs').read_text()+'\n'
    head+='const TERRAIN:&str=include_str!(r"'+str(src/'terrain.wgsl')+'");\n'
    decoder=Path(__file__).with_name('gpu_decode.rs').read_text()
    if 'fn cutout_vertices(' in head:
        idx=decoder.index('    let instance=wgpu::Instance')
        decoder=decoder[:idx]+Path(__file__).with_name('gpu_cross.rs').read_text()+'\n'+decoder[idx:]
    head+=decoder+'\n'
    if os.getenv('APPA_GLSL'):
        atlas=(src/'gfx/pack_atlas.rs').read_text()
        begin=atlas.index('    fn far_record_decodes_signed_edges')
        check=atlas[begin:atlas.index('    }\n\n    fn check_corners',begin)]
        head+='#[test]\n'+check.replace('use crate::lod::packed;','').replace('use crate::mesher::TerrainVertex;', '').replace('check_corners(vertices, packed::pack(&vertices).unwrap(), true);','assert!(pack(&vertices).is_some());')+'\n}\n'
        head+=atlas[atlas.index('const CORNER_FN:'):atlas.index('/// GLSL: a flat-drawn vertex',atlas.index('const CORNER_FN:'))]
        rest=atlas.split('hz_far_corner(hz_lo, hz_hi, 3u,')[1].split('hz_rest = ')[1].split(';')[0]
        head+=Path(__file__).with_name('gpu_glsl.rs').read_text().replace('__HZ_FAR_REST__',rest)+'\n'
        head+=decoder[decoder.index('    let mut records='):].replace('wgpu::ShaderSource::Wgsl(wgsl.into())','wgpu::ShaderSource::Naga(std::borrow::Cow::Owned(module))')
    if 'horizontal: vec2<f32>' in (src/'terrain.wgsl').read_text():
        fade=Path(__file__).with_name('gpu_fade.rs').read_text()
        lod=(src/'gfx/lod.rs').read_text()
        if 'pub(super) fn overlap_radius' in lod:
            a=lod.index('pub(super) fn overlap_radius')
            b=lod.index('    fn near_bias_ends_after')
            head+=lod[a:lod.index('\n}',a)+2]+'\n#[test]\n'+lod[b:lod.index('\n    }',b)+6].replace('crate::streaming::','horizon_client_render::streaming::')+'\n'
            fade=fade.replace('radius+16.','radius+8.').replace('240.,560.','overlap_radius(192.),240.,560.')
        head+=fade
        head+=decoder[decoder.index('    let instance=wgpu::Instance'):decoder.index('    let actual:&')].replace('vertices','depth values')
        head+='''    let actual:&[[f32;6]]=bytemuck::cast_slice(&bytes);
        for (i,(a,b)) in actual.iter().zip(&expected).enumerate() {
            for j in 0..4 {
                let tol=if records[i][1]==0. {b[j].abs()*2e-7} else {0.000002};
                assert!((a[j]-b[j]).abs()<=tol,"sample {i}: {:?}, actual {a:?} expected {b:?}",records[i]);
            }
        }
    }
    '''
    if os.getenv('APPA_PARSE_ONLY'):
        head=head.replace('    let instance=wgpu::Instance','    if std::env::var_os("APPA_PARSE_ONLY").is_some(){return;}\n    let instance=wgpu::Instance')
    head+='}\n'
    test.write_text(head)
    exe=test.with_suffix('.exe')
    subprocess.run(args+[str(test),'-o',str(exe)],check=True)
    for backend in (sys.argv[2:] or ['vulkan']):
        subprocess.run([exe,'--test-threads=1','--nocapture'],check=True,env=dict(os.environ,WGPU_BACKEND=backend))
