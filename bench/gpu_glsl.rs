#[test]
fn every_glsl_corner_matches_emitted_vertices() {
    use wgpu::util::DeviceExt;
    let glsl = format!(r#"#version 450
layout(local_size_x=64) in;
layout(std430,set=0,binding=0) readonly buffer Source {{ uint hz_vertices[]; }};
layout(std430,set=0,binding=1) buffer Output {{ uint dst[]; }};
{CORNER_FN}
void main(){{
    uint i=gl_GlobalInvocationID.x;
    uint k=(i/4u)*6u;
    if(k >= uint(hz_vertices.length())) return;
    uvec3 hz_lo=uvec3(hz_vertices[k],hz_vertices[k+1u],hz_vertices[k+2u]);
    uvec3 hz_hi=uvec3(hz_vertices[k+3u],hz_vertices[k+4u],hz_vertices[k+5u]);
    uint hz_own=i&3u;
    uvec3 pos;
    uint uv;
    hz_far_corner(hz_lo,hz_hi,hz_own,pos,uv);
    uvec2 hue=__HZ_FAR_REST__;
    k=i*6u;
    dst[k]=pos.x;dst[k+1u]=pos.y;dst[k+2u]=pos.z;
    dst[k+3u]=uv;dst[k+4u]=hue.x;dst[k+5u]=hue.y;
}}"#);
    let module=naga::front::glsl::Frontend::default().parse(&naga::front::glsl::Options::from(naga::ShaderStage::Compute),&glsl).expect("GLSL far decoder");
    naga::valid::Validator::new(naga::valid::ValidationFlags::all(),naga::valid::Capabilities::all()).validate(&module).unwrap();
