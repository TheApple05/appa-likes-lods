#[test]
fn every_wgsl_corner_matches_emitted_vertices() {
    use wgpu::util::DeviceExt;
    let mut wgsl=TERRAIN[TERRAIN.find("const TILED_UV_STEPS:").unwrap()..TERRAIN.find("fn arena_vertex").unwrap()].to_owned();
    wgsl.push_str(&TERRAIN[TERRAIN.find("fn far_corner(").unwrap()..TERRAIN.find("struct SectionCorner").unwrap()]);
    wgsl.push_str(r"
@group(0) @binding(0) var<storage,read> data: array<u32>;
@group(0) @binding(1) var<storage,read_write> output: array<u32>;
@compute @workgroup_size(64)
fn main(@builtin(global_invocation_id) id: vec3<u32>) {
    let k=(id.x / 4u)*6u;
    if k >= arrayLength(&data) { return; }
    let a=vec3(data[k],data[k+1u],data[k+2u]);
    let b=vec3(data[k+3u],data[k+4u],data[k+5u]);
    let value=far_corner(a,b,id.x%4u);
    let start=id.x*6u;
    for(var i=0u;i<3u;i++){
        output[start+i]=value.p[i];
        output[start+3u+i]=value.r[i];
    }
}
");
    let module=naga::front::wgsl::parse_str(&wgsl).map_err(|e|e.emit_to_string(&wgsl)).unwrap();
    naga::valid::Validator::new(naga::valid::ValidationFlags::all(),naga::valid::Capabilities::all()).validate(&module).unwrap();
    let mut records=Vec::new();
    let mut expected=Vec::new();
    for axis in Axis::ALL {
        for reversed in [false,true] {
            for u0 in [-524288,-8,0,37,524256] {
                for mask in 0..=255u8 {
                    let f=Face {axis,reversed,plane:i32::from(mask)-122,fractions:[mask%9,(mask/9)%9],u0,v0:i32::from(mask)-127,du:13,dv:21,
                            light:0xa0f0,layer:206,color:0xa1fc397a,tones:0};
                    let colors=corner_colors(f.color,mask);
                    let mut q=f.vertices();
                    for (c,v) in colors.into_iter().zip(&mut q){v.color=c;}
                    records.push(pack(&q).unwrap());
                    expected.extend(bytemuck::cast::<_,[[u32;6];4]>(q));
                }
            }
        }
    }
    let instance=wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle().with_env());
    let adapter=pollster::block_on(instance.request_adapter(&Default::default())).unwrap();
    let info=adapter.get_info();
    println!("{} {:?} {} vertices",info.name,info.backend,expected.len());
    let (device,queue)=pollster::block_on(adapter.request_device(&Default::default())).unwrap();
    let shader=device.create_shader_module(wgpu::ShaderModuleDescriptor{label:None,source:wgpu::ShaderSource::Wgsl(wgsl.into())});
    let pipeline=device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
        label:None,layout:None,module:&shader,entry_point:Some("main"),compilation_options:Default::default(),cache:None});
    let input=device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
        label:None,contents:bytemuck::cast_slice(&records),usage:wgpu::BufferUsages::STORAGE});
    let size=(expected.len()*24) as u64;
    let buffer=|usage|device.create_buffer(&wgpu::BufferDescriptor {label:None,usage,size,mapped_at_creation:false});
    let output=buffer(wgpu::BufferUsages::STORAGE|wgpu::BufferUsages::COPY_SRC);
    let read=buffer(wgpu::BufferUsages::MAP_READ|wgpu::BufferUsages::COPY_DST);
    let group=device.create_bind_group(&wgpu::BindGroupDescriptor{label:None,layout:&pipeline.get_bind_group_layout(0),
        entries:&[&input,&output].into_iter().enumerate().map(|(i,b)|wgpu::BindGroupEntry {
            binding:i as u32,resource:b.as_entire_binding()}).collect::<Vec<_>>()});
    let mut enc=device.create_command_encoder(&Default::default());
    {
        let mut pass=enc.begin_compute_pass(&Default::default());
        pass.set_pipeline(&pipeline);
        pass.set_bind_group(0,&group,&[]);
        pass.dispatch_workgroups((expected.len() as u32).div_ceil(64),1,1);
    }
    enc.copy_buffer_to_buffer(&output,0,&read,0,size);
    queue.submit([enc.finish()]);
    read.slice(..).map_async(wgpu::MapMode::Read,|r|r.unwrap());
    device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
    let bytes=read.slice(..).get_mapped_range().unwrap();
    let actual:&[[u32;6]]=bytemuck::cast_slice(&bytes);
    for (i,(a,b)) in actual.iter().zip(&expected).enumerate(){assert_eq!(a,b,"corner {i}");}
}
