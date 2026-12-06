//! GPU side of Lumen: draws the terminal/chrome scene into an offscreen
//! texture, then runs a full-screen colour-grading pass into the surface.

use std::sync::Arc;

use bytemuck::{Pod, Zeroable};
use wgpu::util::DeviceExt;
use winit::window::Window;

use crate::font::{ColorUpload, GlyphUpload, ATLAS_SIZE, COLOR_ATLAS_SIZE, COPY_ALIGN};

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
pub struct RectInstance {
    pub rect: [f32; 4],
    pub color: [f32; 4],
    /// x = corner radius, y = border width
    pub params: [f32; 4],
    pub border_color: [f32; 4],
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
pub struct TextInstance {
    pub rect: [f32; 4],
    pub uv: [f32; 4],
    pub color: [f32; 4],
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct ScreenUniform {
    size: [f32; 4],
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct BlurUniform {
    size: [f32; 4],
    dir: [f32; 4],
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct PostUniform {
    res: [f32; 2],
    gamma: f32,
    contrast: f32,
    saturation: f32,
    brightness: f32,
    _pad: [f32; 2],
}

#[derive(Clone, Copy)]
pub struct PostParams {
    pub gamma: f32,
    pub contrast: f32,
    pub saturation: f32,
    pub brightness: f32,
}

impl Default for PostParams {
    fn default() -> Self {
        Self {
            gamma: 1.0,
            contrast: 1.03,
            saturation: 1.10,
            brightness: 1.06,
        }
    }
}

pub struct Renderer {
    surface: wgpu::Surface<'static>,
    device: wgpu::Device,
    queue: wgpu::Queue,
    config: wgpu::SurfaceConfiguration,

    rect_pipeline: wgpu::RenderPipeline,
    glass_pipeline: wgpu::RenderPipeline,
    glass_layout: wgpu::BindGroupLayout,
    glass_sampler: wgpu::Sampler,
    glass_material_buf: wgpu::Buffer,
    // Frosted glass runs on a quarter-resolution copy of the scene so the
    // blur never has to fight full-resolution text.
    down_pipeline: wgpu::RenderPipeline,
    blur_pipeline: wgpu::RenderPipeline,
    blur_layout: wgpu::BindGroupLayout,
    blur_sampler: wgpu::Sampler,
    /// Rewritable so the tuning window can change the blur radius live.
    blur_h_buf: Option<wgpu::Buffer>,
    blur_v_buf: Option<wgpu::Buffer>,
    blur_low: (u32, u32),
    glass: crate::glass::FrostedGlass,
    text_pipeline: wgpu::RenderPipeline,
    color_pipeline: wgpu::RenderPipeline,
    post_pipeline: wgpu::RenderPipeline,

    screen_buf: wgpu::Buffer,
    screen_bg: wgpu::BindGroup,
    post_buf: wgpu::Buffer,

    atlas_tex: wgpu::Texture,
    atlas_bg: wgpu::BindGroup,
    color_tex: wgpu::Texture,
    color_bg: wgpu::BindGroup,

    post_layout: wgpu::BindGroupLayout,
    post_sampler: wgpu::Sampler,
    scene_tex: Option<wgpu::Texture>,
    scene_view: Option<wgpu::TextureView>,
    backdrop_tex: Option<wgpu::Texture>,
    backdrop_view: Option<wgpu::TextureView>,
    blur_a_tex: Option<wgpu::Texture>,
    blur_a_view: Option<wgpu::TextureView>,
    blur_b_tex: Option<wgpu::Texture>,
    blur_b_view: Option<wgpu::TextureView>,
    down_bg: Option<wgpu::BindGroup>,
    blur_h_bg: Option<wgpu::BindGroup>,
    blur_v_bg: Option<wgpu::BindGroup>,
    post_bg: Option<wgpu::BindGroup>,

    width: u32,
    height: u32,
}

fn instance_buffer<T: bytemuck::Pod>(
    device: &wgpu::Device,
    label: &str,
    data: &[T],
) -> Option<wgpu::Buffer> {
    if data.is_empty() {
        return None;
    }
    Some(
        device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some(label),
            contents: bytemuck::cast_slice(data),
            usage: wgpu::BufferUsages::VERTEX,
        }),
    )
}

impl Renderer {
    pub fn new(window: Arc<Window>) -> Self {
        let instance = wgpu::Instance::default();
        let surface = instance
            .create_surface(window.clone())
            .expect("create wgpu surface");
        let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::HighPerformance,
            compatible_surface: Some(&surface),
            force_fallback_adapter: false,
            apply_limit_buckets: false,
        }))
        .expect("no suitable GPU adapter");
        let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
            label: Some("lumen-device"),
            required_features: wgpu::Features::empty(),
            required_limits: wgpu::Limits::downlevel_defaults().using_resolution(adapter.limits()),
            experimental_features: wgpu::ExperimentalFeatures::disabled(),
            memory_hints: wgpu::MemoryHints::Performance,
            trace: wgpu::Trace::Off,
        }))
        .expect("create wgpu device");

        let caps = surface.get_capabilities(&adapter);
        // We grade in sRGB space, so prefer a non-sRGB swapchain to avoid a
        // second transfer-function pass.
        let format = caps
            .formats
            .iter()
            .copied()
            .find(|f| !f.is_srgb())
            .unwrap_or(caps.formats[0]);
        let size = window.inner_size();
        let width = size.width.max(1);
        let height = size.height.max(1);
        let config = wgpu::SurfaceConfiguration {
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            format,
            width,
            height,
            color_space: wgpu::SurfaceColorSpace::Auto,
            present_mode: wgpu::PresentMode::AutoVsync,
            alpha_mode: caps.alpha_modes[0],
            view_formats: vec![],
            desired_maximum_frame_latency: 2,
        };
        surface.configure(&device, &config);

        let screen_buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("screen-uniform"),
            size: 16,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let screen_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("screen-bgl"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
                count: None,
            }],
        });
        let screen_bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("screen-bg"),
            layout: &screen_layout,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: screen_buf.as_entire_binding(),
            }],
        });

        let rect_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("rect-shader"),
            source: wgpu::ShaderSource::Wgsl(include_str!("shaders/rect.wgsl").into()),
        });
        let text_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("text-shader"),
            source: wgpu::ShaderSource::Wgsl(include_str!("shaders/text.wgsl").into()),
        });
        let color_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("text-color-shader"),
            source: wgpu::ShaderSource::Wgsl(include_str!("shaders/text_color.wgsl").into()),
        });
        let post_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("post-shader"),
            source: wgpu::ShaderSource::Wgsl(include_str!("shaders/post.wgsl").into()),
        });
        let rect_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("rect-layout"),
            bind_group_layouts: &[Some(&screen_layout)],
            immediate_size: 0,
        });

        let blend = Some(wgpu::BlendState::ALPHA_BLENDING);
        let scene_format = wgpu::TextureFormat::Rgba8Unorm;
        // The blur targets keep 16-bit floats: a near-black glass over a
        // smooth gradient shows 8-bit contour steps ("stair" banding)
        // otherwise, even when the blur kernel itself is correct.
        let blur_format = wgpu::TextureFormat::Rgba16Float;
        let rect_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("rect-pipeline"),
            layout: Some(&rect_layout),
            vertex: wgpu::VertexState {
                module: &rect_shader,
                entry_point: Some("vs"),
                compilation_options: Default::default(),
                buffers: &[Some(wgpu::VertexBufferLayout {
                    array_stride: std::mem::size_of::<RectInstance>() as u64,
                    step_mode: wgpu::VertexStepMode::Instance,
                    attributes: &wgpu::vertex_attr_array![
                        0 => Float32x4,
                        1 => Float32x4,
                        2 => Float32x4,
                        3 => Float32x4
                    ],
                })],
            },
            fragment: Some(wgpu::FragmentState {
                module: &rect_shader,
                entry_point: Some("fs"),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format: scene_format,
                    blend,
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            primitive: wgpu::PrimitiveState::default(),
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        });

        let glass_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("frosted-glass-shader"),
            source: wgpu::ShaderSource::Wgsl(include_str!("shaders/glass.wgsl").into()),
        });
        let glass_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("frosted-glass-bgl"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 3,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
            ],
        });
        let glass_material_buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("frosted-glass-material"),
            size: 32,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let glass_pipeline_layout =
            device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("frosted-glass-layout"),
                bind_group_layouts: &[Some(&glass_layout)],
                immediate_size: 0,
            });
        let glass_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("frosted-glass-pipeline"),
            layout: Some(&glass_pipeline_layout),
            vertex: wgpu::VertexState {
                module: &glass_shader,
                entry_point: Some("vs"),
                compilation_options: Default::default(),
                buffers: &[Some(wgpu::VertexBufferLayout {
                    array_stride: std::mem::size_of::<RectInstance>() as u64,
                    step_mode: wgpu::VertexStepMode::Instance,
                    attributes: &wgpu::vertex_attr_array![
                        0 => Float32x4, 1 => Float32x4, 2 => Float32x4, 3 => Float32x4
                    ],
                })],
            },
            fragment: Some(wgpu::FragmentState {
                module: &glass_shader,
                entry_point: Some("fs"),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format: scene_format,
                    blend,
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            primitive: wgpu::PrimitiveState::default(),
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        });
        let glass_sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("frosted-glass-sampler"),
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            ..Default::default()
        });
        let blur_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("separable-gaussian-blur"),
            source: wgpu::ShaderSource::Wgsl(include_str!("shaders/blur.wgsl").into()),
        });
        let blur_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("separable-blur-bgl"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
            ],
        });
        let blur_pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("separable-blur-pipeline-layout"),
            bind_group_layouts: &[Some(&blur_layout)],
            immediate_size: 0,
        });
        let blur_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("separable-blur-pipeline"),
            layout: Some(&blur_pipeline_layout),
            vertex: wgpu::VertexState {
                module: &blur_shader,
                entry_point: Some("vs"),
                compilation_options: Default::default(),
                buffers: &[],
            },
            fragment: Some(wgpu::FragmentState {
                module: &blur_shader,
                entry_point: Some("fs_blur"),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format: blur_format,
                    blend: None,
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            primitive: wgpu::PrimitiveState::default(),
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        });
        let down_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("backdrop-downsample-pipeline"),
            layout: Some(&blur_pipeline_layout),
            vertex: wgpu::VertexState {
                module: &blur_shader,
                entry_point: Some("vs"),
                compilation_options: Default::default(),
                buffers: &[],
            },
            fragment: Some(wgpu::FragmentState {
                module: &blur_shader,
                entry_point: Some("fs_down"),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format: blur_format,
                    blend: None,
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            primitive: wgpu::PrimitiveState::default(),
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        });
        let blur_sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("separable-blur-sampler"),
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            ..Default::default()
        });

        let atlas_sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("atlas-sampler"),
            mag_filter: wgpu::FilterMode::Nearest,
            min_filter: wgpu::FilterMode::Nearest,
            ..Default::default()
        });
        let atlas_tex = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("glyph-atlas"),
            size: wgpu::Extent3d {
                width: ATLAS_SIZE,
                height: ATLAS_SIZE,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::R8Unorm,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        let atlas_view = atlas_tex.create_view(&wgpu::TextureViewDescriptor::default());
        let text_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("text-bgl"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
            ],
        });
        let atlas_bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("atlas-bg"),
            layout: &text_bgl,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: screen_buf.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::TextureView(&atlas_view),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: wgpu::BindingResource::Sampler(&atlas_sampler),
                },
            ],
        });
        let color_tex = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("color-glyph-atlas"),
            size: wgpu::Extent3d {
                width: COLOR_ATLAS_SIZE,
                height: COLOR_ATLAS_SIZE,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        let color_view = color_tex.create_view(&wgpu::TextureViewDescriptor::default());
        let color_sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("color-atlas-sampler"),
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });
        let color_bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("color-atlas-bg"),
            layout: &text_bgl,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: screen_buf.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::TextureView(&color_view),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: wgpu::BindingResource::Sampler(&color_sampler),
                },
            ],
        });

        // The text pipeline layout must be derived from the same layout object
        // as the bind group, otherwise wgpu rejects it at draw time.
        let text_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("text-layout"),
            bind_group_layouts: &[Some(&text_bgl)],
            immediate_size: 0,
        });

        let text_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("text-pipeline"),
            layout: Some(&text_layout),
            vertex: wgpu::VertexState {
                module: &text_shader,
                entry_point: Some("vs"),
                compilation_options: Default::default(),
                buffers: &[Some(wgpu::VertexBufferLayout {
                    array_stride: std::mem::size_of::<TextInstance>() as u64,
                    step_mode: wgpu::VertexStepMode::Instance,
                    attributes: &wgpu::vertex_attr_array![
                        0 => Float32x4,
                        1 => Float32x4,
                        2 => Float32x4
                    ],
                })],
            },
            fragment: Some(wgpu::FragmentState {
                module: &text_shader,
                entry_point: Some("fs"),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format: scene_format,
                    blend,
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            primitive: wgpu::PrimitiveState::default(),
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        });

        let color_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("text-color-pipeline"),
            layout: Some(&text_layout),
            vertex: wgpu::VertexState {
                module: &color_shader,
                entry_point: Some("vs"),
                compilation_options: Default::default(),
                buffers: &[Some(wgpu::VertexBufferLayout {
                    array_stride: std::mem::size_of::<TextInstance>() as u64,
                    step_mode: wgpu::VertexStepMode::Instance,
                    attributes: &wgpu::vertex_attr_array![
                        0 => Float32x4,
                        1 => Float32x4,
                        2 => Float32x4
                    ],
                })],
            },
            fragment: Some(wgpu::FragmentState {
                module: &color_shader,
                entry_point: Some("fs"),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format: scene_format,
                    blend,
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            primitive: wgpu::PrimitiveState::default(),
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        });

        let post_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("post-bgl"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
            ],
        });

        let post_pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("post-layout"),
            bind_group_layouts: &[Some(&post_layout)],
            immediate_size: 0,
        });
        let post_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("post-pipeline"),
            layout: Some(&post_pipeline_layout),
            vertex: wgpu::VertexState {
                module: &post_shader,
                entry_point: Some("vs"),
                compilation_options: Default::default(),
                buffers: &[],
            },
            fragment: Some(wgpu::FragmentState {
                module: &post_shader,
                entry_point: Some("fs"),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format,
                    blend: None,
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            primitive: wgpu::PrimitiveState::default(),
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        });

        let post_buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("post-uniform"),
            size: std::mem::size_of::<PostUniform>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let post_sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("post-sampler"),
            mag_filter: wgpu::FilterMode::Nearest,
            min_filter: wgpu::FilterMode::Nearest,
            ..Default::default()
        });

        let mut renderer = Self {
            surface,
            device,
            queue,
            config,
            rect_pipeline,
            glass_pipeline,
            glass_layout,
            glass_sampler,
            glass_material_buf,
            down_pipeline,
            blur_pipeline,
            blur_layout,
            blur_sampler,
            blur_h_buf: None,
            blur_v_buf: None,
            blur_low: (1, 1),
            glass: crate::glass::FrostedGlass::default(),
            text_pipeline,
            color_pipeline,
            post_pipeline,
            screen_buf,
            screen_bg,
            post_buf,
            atlas_tex,
            atlas_bg,
            color_tex,
            color_bg,
            post_layout,
            post_sampler,
            scene_tex: None,
            scene_view: None,
            backdrop_tex: None,
            backdrop_view: None,
            blur_a_tex: None,
            blur_a_view: None,
            blur_b_tex: None,
            blur_b_view: None,
            down_bg: None,
            blur_h_bg: None,
            blur_v_bg: None,
            post_bg: None,
            width,
            height,
        };
        renderer.resize(width, height);
        renderer
    }

    pub fn resize(&mut self, width: u32, height: u32) {
        if width == 0 || height == 0 {
            return;
        }
        self.width = width;
        self.height = height;
        self.config.width = width;
        self.config.height = height;
        self.surface.configure(&self.device, &self.config);

        self.queue.write_buffer(
            &self.screen_buf,
            0,
            bytemuck::bytes_of(&ScreenUniform {
                size: [width as f32, height as f32, 0.0, 0.0],
            }),
        );

        let tex = self.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("scene"),
            size: wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT
                | wgpu::TextureUsages::TEXTURE_BINDING
                | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        let view = tex.create_view(&wgpu::TextureViewDescriptor::default());
        let backdrop = self.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("frosted-backdrop-copy"),
            size: wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        let backdrop_view = backdrop.create_view(&wgpu::TextureViewDescriptor::default());
        // Eighth resolution: the downsample has to happen before the blur,
        // otherwise terminal glyphs stay readable through the glass.
        let low_w = width.div_ceil(8).max(1);
        let low_h = height.div_ceil(8).max(1);
        let make_low_target = |label| {
            self.device.create_texture(&wgpu::TextureDescriptor {
                label: Some(label),
                size: wgpu::Extent3d {
                    width: low_w,
                    height: low_h,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::Rgba16Float,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT
                    | wgpu::TextureUsages::TEXTURE_BINDING,
                view_formats: &[],
            })
        };
        let blur_a = make_low_target("frosted-blur-a");
        let blur_a_view = blur_a.create_view(&wgpu::TextureViewDescriptor::default());
        let blur_b = make_low_target("frosted-blur-b");
        let blur_b_view = blur_b.create_view(&wgpu::TextureViewDescriptor::default());
        let blur_uniform = |size: [f32; 4], dir: [f32; 4], label| {
            self.device
                .create_buffer_init(&wgpu::util::BufferInitDescriptor {
                    label: Some(label),
                    contents: bytemuck::bytes_of(&BlurUniform { size, dir }),
                    usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                })
        };
        let down_buf = blur_uniform(
            [low_w as f32, low_h as f32, width as f32, height as f32],
            [0.0; 4],
            "backdrop-downsample-uniform",
        );
        let kernel = self.glass.kernel_radius();
        let blur_h_buf = blur_uniform(
            [low_w as f32, low_h as f32, low_w as f32, low_h as f32],
            [1.0, 0.0, kernel, 0.0],
            "blur-horizontal-uniform",
        );
        let blur_v_buf = blur_uniform(
            [low_w as f32, low_h as f32, low_w as f32, low_h as f32],
            [0.0, 1.0, kernel, 0.0],
            "blur-vertical-uniform",
        );
        let make_blur_bg = |uniform: &wgpu::Buffer, source: &wgpu::TextureView, label| {
            self.device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some(label),
                layout: &self.blur_layout,
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: uniform.as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: wgpu::BindingResource::TextureView(source),
                    },
                    wgpu::BindGroupEntry {
                        binding: 2,
                        resource: wgpu::BindingResource::Sampler(&self.blur_sampler),
                    },
                ],
            })
        };
        let down_bg = make_blur_bg(&down_buf, &backdrop_view, "backdrop-downsample-bg");
        let blur_h_bg = make_blur_bg(&blur_h_buf, &blur_a_view, "blur-horizontal-bg");
        let blur_v_bg = make_blur_bg(&blur_v_buf, &blur_b_view, "blur-vertical-bg");
        let bg = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("post-bg"),
            layout: &self.post_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: self.post_buf.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::TextureView(&view),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: wgpu::BindingResource::Sampler(&self.post_sampler),
                },
            ],
        });
        self.scene_tex = Some(tex);
        self.scene_view = Some(view);
        self.backdrop_tex = Some(backdrop);
        self.backdrop_view = Some(backdrop_view);
        self.blur_h_buf = Some(blur_h_buf);
        self.blur_v_buf = Some(blur_v_buf);
        self.blur_low = (low_w, low_h);
        self.blur_a_tex = Some(blur_a);
        self.blur_a_view = Some(blur_a_view);
        self.blur_b_tex = Some(blur_b);
        self.blur_b_view = Some(blur_b_view);
        self.down_bg = Some(down_bg);
        self.blur_h_bg = Some(blur_h_bg);
        self.blur_v_bg = Some(blur_v_bg);
        self.post_bg = Some(bg);
    }

    /// Update the live material parameters (used by the tuning window).
    pub fn set_glass(&mut self, glass: crate::glass::FrostedGlass) {
        self.glass = glass;
        self.write_glass_material();
        self.write_blur_kernel();
    }

    fn write_glass_material(&self) {
        let g = self.glass;
        self.queue.write_buffer(
            &self.glass_material_buf,
            0,
            bytemuck::bytes_of(&[
                g.saturation,
                g.brightness,
                g.contrast,
                g.highlight_opacity,
                g.glow,
                0.0,
                0.0,
                0.0,
            ]),
        );
    }

    fn write_blur_kernel(&self) {
        let (Some(h), Some(v)) = (&self.blur_h_buf, &self.blur_v_buf) else {
            return;
        };
        let (low_w, low_h) = self.blur_low;
        let size = [low_w as f32, low_h as f32, low_w as f32, low_h as f32];
        let kernel = self.glass.kernel_radius();
        self.queue.write_buffer(
            h,
            0,
            bytemuck::bytes_of(&BlurUniform {
                size,
                dir: [1.0, 0.0, kernel, 0.0],
            }),
        );
        self.queue.write_buffer(
            v,
            0,
            bytemuck::bytes_of(&BlurUniform {
                size,
                dir: [0.0, 1.0, kernel, 0.0],
            }),
        );
    }

    pub fn width(&self) -> u32 {
        self.width
    }

    pub fn height(&self) -> u32 {
        self.height
    }

    pub fn upload_glyphs(&mut self, uploads: Vec<GlyphUpload>) {
        for g in uploads {
            let stride = g.width.div_ceil(COPY_ALIGN) * COPY_ALIGN;
            self.queue.write_texture(
                wgpu::TexelCopyTextureInfo {
                    texture: &self.atlas_tex,
                    mip_level: 0,
                    origin: wgpu::Origin3d {
                        x: g.x,
                        y: g.y,
                        z: 0,
                    },
                    aspect: wgpu::TextureAspect::All,
                },
                &g.data,
                wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(stride),
                    rows_per_image: Some(g.height),
                },
                wgpu::Extent3d {
                    width: g.width,
                    height: g.height,
                    depth_or_array_layers: 1,
                },
            );
        }
    }

    pub fn upload_color_glyphs(&mut self, uploads: Vec<ColorUpload>) {
        for g in uploads {
            let stride = (g.width * 4).div_ceil(COPY_ALIGN) * COPY_ALIGN;
            self.queue.write_texture(
                wgpu::TexelCopyTextureInfo {
                    texture: &self.color_tex,
                    mip_level: 0,
                    origin: wgpu::Origin3d {
                        x: g.x,
                        y: g.y,
                        z: 0,
                    },
                    aspect: wgpu::TextureAspect::All,
                },
                &g.data,
                wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(stride),
                    rows_per_image: Some(g.height),
                },
                wgpu::Extent3d {
                    width: g.width,
                    height: g.height,
                    depth_or_array_layers: 1,
                },
            );
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn render(
        &mut self,
        bg: [f32; 4],
        rects: &[RectInstance],
        texts: &[TextInstance],
        color_texts: &[TextInstance],
        overlay_rects: &[RectInstance],
        overlay_color_texts: &[TextInstance],
        overlay_texts: &[TextInstance],
        post: PostParams,
    ) {
        if rects.is_empty()
            && texts.is_empty()
            && color_texts.is_empty()
            && overlay_rects.is_empty()
            && overlay_color_texts.is_empty()
            && overlay_texts.is_empty()
        {
            return;
        }
        let (
            Some(scene_view),
            Some(scene_tex),
            Some(backdrop_tex),
            Some(blur_a_view),
            Some(blur_b_view),
            Some(down_bg),
            Some(blur_h_bg),
            Some(blur_v_bg),
            Some(post_bg),
        ) = (
            &self.scene_view,
            &self.scene_tex,
            &self.backdrop_tex,
            &self.blur_a_view,
            &self.blur_b_view,
            &self.down_bg,
            &self.blur_h_bg,
            &self.blur_v_bg,
            &self.post_bg,
        )
        else {
            return;
        };
        self.queue.write_buffer(
            &self.post_buf,
            0,
            bytemuck::bytes_of(&PostUniform {
                res: [self.width as f32, self.height as f32],
                gamma: post.gamma,
                contrast: post.contrast,
                saturation: post.saturation,
                brightness: post.brightness,
                _pad: [0.0; 2],
            }),
        );

        let rect_buf = instance_buffer(&self.device, "rect-instances", rects);
        let text_buf = instance_buffer(&self.device, "text-instances", texts);
        let color_buf = instance_buffer(&self.device, "color-text-instances", color_texts);
        let overlay_rect_buf =
            instance_buffer(&self.device, "overlay-rect-instances", overlay_rects);
        let overlay_color_buf = instance_buffer(
            &self.device,
            "overlay-color-text-instances",
            overlay_color_texts,
        );
        let overlay_text_buf =
            instance_buffer(&self.device, "overlay-text-instances", overlay_texts);
        let has_glass = overlay_rects
            .first()
            .is_some_and(|rect| rect.params[3] > 0.5);
        self.write_glass_material();
        let glass_bg = has_glass.then(|| {
            self.device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("frosted-glass-bg"),
                layout: &self.glass_layout,
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: self.screen_buf.as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: wgpu::BindingResource::TextureView(blur_a_view),
                    },
                    wgpu::BindGroupEntry {
                        binding: 2,
                        resource: wgpu::BindingResource::Sampler(&self.glass_sampler),
                    },
                    wgpu::BindGroupEntry {
                        binding: 3,
                        resource: self.glass_material_buf.as_entire_binding(),
                    },
                ],
            })
        });

        // A freshly mapped window reports Outdated on its first frame. Retry
        // once after reconfiguring so the window is painted immediately
        // instead of staying blank until the next input event.
        let mut retried = false;
        let (frame, suboptimal) = loop {
            match self.surface.get_current_texture() {
                wgpu::CurrentSurfaceTexture::Success(f) => break (f, false),
                wgpu::CurrentSurfaceTexture::Suboptimal(f) => break (f, true),
                wgpu::CurrentSurfaceTexture::Outdated | wgpu::CurrentSurfaceTexture::Lost => {
                    if retried {
                        return;
                    }
                    retried = true;
                    self.surface.configure(&self.device, &self.config);
                }
                _ => return,
            }
        };
        let frame_view = frame
            .texture
            .create_view(&wgpu::TextureViewDescriptor::default());
        let mut enc = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("frame"),
            });

        {
            let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("scene-pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: scene_view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color {
                            r: bg[0] as f64,
                            g: bg[1] as f64,
                            b: bg[2] as f64,
                            a: bg[3] as f64,
                        }),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            if let Some(buf) = &rect_buf {
                pass.set_pipeline(&self.rect_pipeline);
                pass.set_bind_group(0, &self.screen_bg, &[]);
                pass.set_vertex_buffer(0, buf.slice(..));
                pass.draw(0..6, 0..rects.len() as u32);
            }
            if let Some(buf) = &text_buf {
                pass.set_pipeline(&self.text_pipeline);
                pass.set_bind_group(0, &self.atlas_bg, &[]);
                pass.set_vertex_buffer(0, buf.slice(..));
                pass.draw(0..6, 0..texts.len() as u32);
            }
            if let Some(buf) = &color_buf {
                pass.set_pipeline(&self.color_pipeline);
                pass.set_bind_group(0, &self.color_bg, &[]);
                pass.set_vertex_buffer(0, buf.slice(..));
                pass.draw(0..6, 0..color_texts.len() as u32);
            }
        }

        if has_glass {
            enc.copy_texture_to_texture(
                wgpu::TexelCopyTextureInfo {
                    texture: scene_tex,
                    mip_level: 0,
                    origin: wgpu::Origin3d::ZERO,
                    aspect: wgpu::TextureAspect::All,
                },
                wgpu::TexelCopyTextureInfo {
                    texture: backdrop_tex,
                    mip_level: 0,
                    origin: wgpu::Origin3d::ZERO,
                    aspect: wgpu::TextureAspect::All,
                },
                wgpu::Extent3d {
                    width: self.width,
                    height: self.height,
                    depth_or_array_layers: 1,
                },
            );

            for (label, target, bind_group, pipeline) in [
                (
                    "backdrop-downsample-pass",
                    blur_a_view,
                    down_bg,
                    &self.down_pipeline,
                ),
                (
                    "blur-horizontal-pass",
                    blur_b_view,
                    blur_h_bg,
                    &self.blur_pipeline,
                ),
                (
                    "blur-vertical-pass",
                    blur_a_view,
                    blur_v_bg,
                    &self.blur_pipeline,
                ),
            ] {
                let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some(label),
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view: target,
                        depth_slice: None,
                        resolve_target: None,
                        ops: wgpu::Operations {
                            load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                            store: wgpu::StoreOp::Store,
                        },
                    })],
                    depth_stencil_attachment: None,
                    timestamp_writes: None,
                    occlusion_query_set: None,
                    multiview_mask: None,
                });
                pass.set_pipeline(pipeline);
                pass.set_bind_group(0, bind_group, &[]);
                pass.draw(0..3, 0..1);
            }
        }

        {
            let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("overlay-pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: scene_view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Load,
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            // Overlays (menus, toasts) are drawn after the terminal text so
            // they stay opaque on top of everything behind them.
            // The first history overlay rectangle is the popover backdrop;
            // sample the already-rendered scene through a frosted-glass pass.
            if let (Some(buf), Some(glass_rect)) = (&overlay_rect_buf, overlay_rects.first()) {
                if glass_rect.params[0] > 0.0 && glass_rect.params[3] > 0.5 {
                    pass.set_pipeline(&self.glass_pipeline);
                    pass.set_bind_group(0, glass_bg.as_ref().unwrap(), &[]);
                    pass.set_vertex_buffer(0, buf.slice(..));
                    pass.draw(0..6, 0..1);
                }
            }
            if let Some(buf) = &overlay_rect_buf {
                pass.set_pipeline(&self.rect_pipeline);
                pass.set_bind_group(0, &self.screen_bg, &[]);
                // The first rect is the glass surface, already painted by the
                // frosted pass; skip it so its tint is not applied twice.
                let skip = if has_glass { 1u32 } else { 0u32 };
                let stride = std::mem::size_of::<RectInstance>() as u64;
                pass.set_vertex_buffer(0, buf.slice(skip as u64 * stride..));
                pass.draw(0..6, 0..overlay_rects.len() as u32 - skip);
            }
            if let Some(buf) = &overlay_color_buf {
                pass.set_pipeline(&self.color_pipeline);
                pass.set_bind_group(0, &self.color_bg, &[]);
                pass.set_vertex_buffer(0, buf.slice(..));
                pass.draw(0..6, 0..overlay_color_texts.len() as u32);
            }
            if let Some(buf) = &overlay_text_buf {
                pass.set_pipeline(&self.text_pipeline);
                pass.set_bind_group(0, &self.atlas_bg, &[]);
                pass.set_vertex_buffer(0, buf.slice(..));
                pass.draw(0..6, 0..overlay_texts.len() as u32);
            }
        }

        {
            let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("post-pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &frame_view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            pass.set_pipeline(&self.post_pipeline);
            pass.set_bind_group(0, post_bg, &[]);
            pass.draw(0..3, 0..1);
        }

        self.queue.submit(Some(enc.finish()));
        self.queue.present(frame);
        if suboptimal {
            // The acquired texture no longer matched the surface; rebuild the
            // swapchain so the next frame is optimal again.
            self.surface.configure(&self.device, &self.config);
        }
    }
}
