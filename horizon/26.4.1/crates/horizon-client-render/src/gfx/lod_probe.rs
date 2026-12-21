//! Optional offscreen benchmark recording. Read a grid of actual world
//! depths without a screenshot, a GPU wait or a filesystem call per frame.
//! Gaps in sequence numbers identify any missed readbacks.
use std::{
    fs::File,
    io::{self, BufWriter, Write},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, SyncSender},
    },
    thread::JoinHandle,
};

const GRID: [u32; 2] = [160, 90];
const SIZE: u64 = GRID[0] as u64 * GRID[1] as u64 * 4;
const MAX_FRAMES: u32 = 5120;
const SHADER: &str = r"
@group(0) @binding(0) var source: texture_depth_2d;
@group(0) @binding(1) var<storage, read_write> depths: array<f32>;
@compute @workgroup_size(8,8)
fn main(@builtin(global_invocation_id) gid: vec3<u32>) {
    let grid = vec2(160u,90u);
    if any(gid.xy >= grid) { return; }
    let p = (gid.xy*2u+1u)*textureDimensions(source)/(grid*2u);
    depths[gid.y*grid.x+gid.x] = textureLoad(source,vec2<i32>(p),0);
}
";

struct Frame {
    id: u32,
    size: [u32; 2],
    time: u64,
    camera: [f64; 3],
    projection: [f32; 16],
    bytes: Vec<u8>,
}

fn write(file: File, input: mpsc::Receiver<Option<Frame>>) -> io::Result<()> {
    let mut out = flate2::write::ZlibEncoder::new(
        BufWriter::with_capacity(1 << 21, file),
        flate2::Compression::fast(),
    );
    out.write_all(b"HZSP\x01\0\0\0")?;
    for n in GRID {
        out.write_all(&n.to_le_bytes())?;
    }
    while let Ok(Some(frame)) = input.recv() {
        for n in [frame.id, frame.size[0], frame.size[1]] {
            out.write_all(&n.to_le_bytes())?;
        }
        out.write_all(&frame.time.to_le_bytes())?;
        for n in frame.camera {
            out.write_all(&n.to_le_bytes())?;
        }
        for n in frame.projection {
            out.write_all(&n.to_le_bytes())?;
        }
        out.write_all(&frame.bytes)?;
    }
    out.finish()?.flush()
}

pub(super) struct Probe {
    pipeline: wgpu::ComputePipeline,
    storage: wgpu::Buffer,
    slots: Vec<(wgpu::Buffer, Arc<AtomicBool>)>,
    send: SyncSender<Option<Frame>>,
    worker: Option<JoinHandle<io::Result<()>>>,
    start: Option<u64>,
    last: u64,
    sequence: u32,
}

impl Probe {
    pub(super) fn open(device: &wgpu::Device) -> Option<Self> {
        let path = std::env::var_os("HORIZON_LOD_PROBE")?;
        if path.is_empty() || !crate::lod::trace::enabled() {
            return None;
        }
        let file = File::create_new(path)
            .map_err(|e| log::warn!("Far depth recording: {e}"))
            .ok()?;
        // Allow a short disk stall without interrupting the frame clock.
        // The optional recorder buffers at most 256 frames (14.1 MiB).
        let (send, receive) = mpsc::sync_channel(256);
        let worker = std::thread::Builder::new()
            .name("Depth recorder".into())
            .spawn(move || write(file, receive))
            .ok()?;
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("Benchmark depth"),
            source: wgpu::ShaderSource::Wgsl(SHADER.into()),
        });
        let pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some("Benchmark depth"),
            layout: None,
            module: &shader,
            entry_point: Some("main"),
            compilation_options: Default::default(),
            cache: None,
        });
        let buffer = |usage| {
            device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("Benchmark depth"),
                usage,
                size: SIZE,
                mapped_at_creation: false,
            })
        };
        let storage = buffer(wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC);
        let slots = (0..8)
            .map(|_| {
                (
                    buffer(wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST),
                    Arc::new(AtomicBool::new(false)),
                )
            })
            .collect();
        Some(Self {
            pipeline,
            storage,
            slots,
            send,
            worker: Some(worker),
            start: None,
            last: 0,
            sequence: 0,
        })
    }

    pub(super) fn record(
        &mut self,
        device: &wgpu::Device,
        encoder: &mut wgpu::CommandEncoder,
        depth: &wgpu::TextureView,
        camera: [f64; 3],
        projection: [f32; 16],
        capture: bool,
    ) {
        let texture = depth.texture();
        if self.sequence >= MAX_FRAMES
            || texture.format() != wgpu::TextureFormat::Depth32Float
            || texture.sample_count() != 1
            || !texture
                .usage()
                .contains(wgpu::TextureUsages::TEXTURE_BINDING)
        {
            return;
        }
        let time = crate::lod::trace::clock_us();
        let elapsed = time - *self.start.get_or_insert(time);
        // The offscreen renderer can draw thousands of empty frames a
        // second before input is enabled. Leave room for the actual route.
        // Always keep a paired full-resolution capture.
        let interval = if elapsed > 10_000_000 { 50_000 } else { 10_000 };
        if !capture && self.sequence > 0 && time - self.last < interval {
            return;
        }
        self.last = time;
        let id = self.sequence;
        self.sequence += 1;
        let Some((slot, busy)) = self
            .slots
            .iter()
            .find(|(_, busy)| !busy.load(Ordering::Acquire))
        else {
            return;
        };
        busy.store(true, Ordering::Release);
        let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("Benchmark depth"),
            layout: &self.pipeline.get_bind_group_layout(0),
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(depth),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: self.storage.as_entire_binding(),
                },
            ],
        });
        {
            let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor::default());
            pass.set_pipeline(&self.pipeline);
            pass.set_bind_group(0, &group, &[]);
            pass.dispatch_workgroups(GRID[0].div_ceil(8), GRID[1].div_ceil(8), 1);
        }
        encoder.copy_buffer_to_buffer(&self.storage, 0, slot, 0, SIZE);
        let (read, flag, send) = (slot.clone(), busy.clone(), self.send.clone());
        let size = [texture.width(), texture.height()];
        encoder.map_buffer_on_submit(slot, wgpu::MapMode::Read, .., move |result| {
            if result.is_ok() {
                let bytes = read.get_mapped_range(..).map(|bytes| bytes.to_vec());
                read.unmap();
                if let Ok(bytes) = bytes {
                    let _ = send.try_send(Some(Frame {
                        id,
                        size,
                        time,
                        camera,
                        projection,
                        bytes,
                    }));
                }
            }
            flag.store(false, Ordering::Release);
        });
    }
}

impl Drop for Probe {
    fn drop(&mut self) {
        // A callback may still own a sender. Do not wait for a GPU poll
        // to drop it while the main thread is shutting down.
        let _ = self.send.send(None);
        if let Some(worker) = self.worker.take()
            && !matches!(worker.join(), Ok(Ok(())))
        {
            log::warn!("Far depth recording did not finish");
        }
    }
}
