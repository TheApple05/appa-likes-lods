#[test]
fn near_and_far_depth_in_the_actual_vertex_function() {
    use wgpu::util::DeviceExt;
    let mut wgsl = String::from(r"
struct TestGlobals {
    view_origin: vec4<f32>,
    world_view: vec4<f32>,
}
var<private> globals: TestGlobals;
");
    for name in ["fn instance_step(", "fn fade_code(", "fn fade_depth("] {
        let src=&TERRAIN[TERRAIN.find(name).unwrap()..];
        wgsl.push_str(&src[..src.find("\n}").unwrap()+2]);
        wgsl.push('\n');
    }
    wgsl.push_str(r"
@group(0) @binding(0) var<storage,read> data: array<f32>;
@group(0) @binding(1) var<storage,read_write> output: array<f32>;
@compute @workgroup_size(64)
fn main(@builtin(global_invocation_id) id: vec3<u32>) {
    let k=id.x*6u;
    if k>=arrayLength(&data){return;}
    globals.view_origin=vec4(0.,0.,0.,data[k]);
    globals.world_view=vec4(0.,0.,data[k+1u],0.);
    let clip=vec4(3.,4.,data[k+2u],8.);
    let actual=fade_depth(clip,data[k+3u],vec2(data[k+4u],data[k+5u]));
    output[k]=actual.x;
    output[k+1u]=actual.y;
    output[k+2u]=actual.z;
    output[k+3u]=actual.w;
}
");
    let module=naga::front::wgsl::parse_str(&wgsl).map_err(|e|e.emit_to_string(&wgsl)).unwrap();
    naga::valid::Validator::new(naga::valid::ValidationFlags::all(),naga::valid::Capabilities::all()).validate(&module).unwrap();
    let mut records:Vec<[f32;6]>=vec![];
    let mut expected:Vec<[f32;6]>=vec![];
    for radius in [0f32,80.,240.,560.,1072.] {
        for plane in [0f32,1.] {
            for depth in [0.00001,0.01,0.25,4.,8.] {
                for (step,tile) in [(1./32768f32,false),(1./32f32,true)]{
                    for code in [0,1,26,64,65,129,130,284,513] {
                        for d in [0.,64.,128.,240.,241.,242.,244.,248.,252.,255.,256.,340.,1200.,4096.,67108864.] {
                            for (x,z) in [(d,0.),(0.,d),(-d,0.),(-0.6*d,0.8*d)] {
                                let w=if code==0 {step} else {-(code as f32+step)};
                                records.push([radius,plane,depth,w,x,z]);
                                let bias=if radius==0.||d<=radius{1.0}else if d>=radius+16.{0.0}else{((radius+16.).powi(2)-d*d)/((radius+16.).powi(2)-radius*radius)};
                                let mut scale=if tile{1.0-0.002*bias}else{1.0};
                                if code>0 {
                                    let phase=(code-1)%129;
                                    if phase<64{scale*=1.+5e-6*(64-phase) as f32;}
                                    else if !tile {scale*=1.02;}
                                }
                                let result=if plane==0.{depth*scale}else{8.-(8.-depth)/scale};
                                expected.push([3.,4.,result,8.,0.,0.]);
                            }
                        }
                    }
                }
            }
        }
    }
    // GPU dispatch
