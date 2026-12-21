#[test]
fn verify_capture() {
    let instance=wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle().with_env());
    let adapter=pollster::block_on(instance.request_adapter(&Default::default())).unwrap();
    println!("{:?} {}", adapter.get_info().backend,adapter.get_info().name);
    let (device,queue)=pollster::block_on(adapter.request_device(&Default::default())).unwrap();
    let mut recorder=lod_probe::Probe::open(&device).unwrap();
    assert!(lod_probe::Probe::open(&device).is_none(),"should never replace a file");
    let depth=device.create_texture(&wgpu::TextureDescriptor{
        label:None,size:wgpu::Extent3d{width:2560,height:1440,depth_or_array_layers:1},
        mip_level_count:1,sample_count:1,dimension:wgpu::TextureDimension::D2,format:wgpu::TextureFormat::Depth32Float,
        usage:wgpu::TextureUsages::TEXTURE_BINDING|wgpu::TextureUsages::RENDER_ATTACHMENT,
        view_formats:&[],texture_binding_view_dimension:None,
    });
    let view=depth.create_view(&Default::default());
    for i in 0..32 {
        let mut e=device.create_command_encoder(&Default::default());
        {
            let _pass=e.begin_render_pass(&wgpu::RenderPassDescriptor{
                label:None,color_attachments:&[],
                depth_stencil_attachment:Some(wgpu::RenderPassDepthStencilAttachment{
                    view:&view,
                    depth_ops:Some(wgpu::Operations{load:wgpu::LoadOp::Clear((i+1) as f32/64.),store:wgpu::StoreOp::Store}),
                    stencil_ops:None,
                }),
                ..Default::default()
            });
        }
        recorder.record(&device,&mut e,&view,[-431.,82.25,62.],[i as f32;16],i>=17);
        queue.submit([e.finish()]);
        if i%4==3{device.poll(wgpu::PollType::wait_indefinitely()).unwrap();}
    }
    drop(recorder);
}
