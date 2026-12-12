//! Effects run as wgpu compute shaders on their own device; the UI keeps its glow renderer,
//! which the transparent acrylic window relies on.
use std::sync::OnceLock;
use wgpu::util::DeviceExt;

struct Gpu {
    device: wgpu::Device,
    queue: wgpu::Queue,
    pipeline: wgpu::ComputePipeline,
}

static GPU: OnceLock<Option<Gpu>> = OnceLock::new();

fn init() -> Option<Gpu> {
    let instance = wgpu::Instance::default();
    let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
        power_preference: wgpu::PowerPreference::HighPerformance,
        ..Default::default()
    }))?;
    let desc = wgpu::DeviceDescriptor { required_limits: adapter.limits(), ..Default::default() };
    let (device, queue) = pollster::block_on(adapter.request_device(&desc, None)).ok()?;
    let module = device.create_shader_module(wgpu::include_wgsl!("fx.wgsl"));
    let pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
        label: Some("effects"),
        layout: None,
        module: &module,
        entry_point: Some("main"),
        compilation_options: Default::default(),
        cache: None,
    });
    Some(Gpu { device, queue, pipeline })
}

/// True once a start-up attempt has failed.
pub fn failed() -> bool {
    matches!(GPU.get(), Some(None))
}

/// Applies `effect` to tightly packed RGBA8. `None` if there is no usable GPU or the image is too big for it.
pub fn run(rgba: &[u8], w: u32, h: u32, effect: u32, strength: u32) -> Option<Vec<u8>> {
    let gpu = GPU.get_or_init(init).as_ref()?;
    let size = rgba.len() as u64;
    let limits = gpu.device.limits();
    if size > limits.max_storage_buffer_binding_size as u64 || size > limits.max_buffer_size {
        return None;
    }
    let dev = &gpu.device;
    let mut params = Vec::with_capacity(16);
    for v in [w, h, effect, strength] {
        params.extend_from_slice(&v.to_le_bytes());
    }
    let init_buf = |contents: &[u8], usage| dev.create_buffer_init(&wgpu::util::BufferInitDescriptor { label: None, contents, usage });
    let uniform = init_buf(&params, wgpu::BufferUsages::UNIFORM);
    let input = init_buf(rgba, wgpu::BufferUsages::STORAGE);
    let buffer = |usage| dev.create_buffer(&wgpu::BufferDescriptor { label: None, size, usage, mapped_at_creation: false });
    let output = buffer(wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC);
    let readback = buffer(wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST);
    let bind = dev.create_bind_group(&wgpu::BindGroupDescriptor {
        label: None,
        layout: &gpu.pipeline.get_bind_group_layout(0),
        entries: &[
            wgpu::BindGroupEntry { binding: 0, resource: uniform.as_entire_binding() },
            wgpu::BindGroupEntry { binding: 1, resource: input.as_entire_binding() },
            wgpu::BindGroupEntry { binding: 2, resource: output.as_entire_binding() },
        ],
    });
    let mut enc = dev.create_command_encoder(&Default::default());
    {
        let mut pass = enc.begin_compute_pass(&Default::default());
        pass.set_pipeline(&gpu.pipeline);
        pass.set_bind_group(0, &bind, &[]);
        pass.dispatch_workgroups(w.div_ceil(8), h.div_ceil(8), 1);
    }
    enc.copy_buffer_to_buffer(&output, 0, &readback, 0, size);
    gpu.queue.submit([enc.finish()]);
    let slice = readback.slice(..);
    let (tx, rx) = std::sync::mpsc::channel();
    slice.map_async(wgpu::MapMode::Read, move |r| {
        let _ = tx.send(r);
    });
    dev.poll(wgpu::Maintain::Wait);
    rx.recv().ok()?.ok()?;
    let out = slice.get_mapped_range().to_vec();
    Some(out)
}
