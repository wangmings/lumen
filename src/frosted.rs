//! Frosted glass, self-contained.
//!
//! This module owns the whole effect: the material parameters ([`FrostedGlass`]),
//! the GPU resources (downsample + separable Gaussian blur + vibrancy
//! composite) and the shaders. Callers only touch three entry points:
//!
//! * [`FrostedGlass`] to describe the look,
//! * [`GlassRenderer::blur`] to encode the backdrop blur for a frame,
//! * [`GlassRenderer::draw`] to paint the glass surface.
//!
//! No platform blur API is involved; everything is rendered by Lumen.

use bytemuck::{Pod, Zeroable};
use wgpu::util::DeviceExt;

use crate::render::RectInstance;

/// Visual recipe for the frosted-glass surface, modelled on the macOS 15
/// Sequoia material. Values are in logical points unless noted.
#[derive(Clone, Copy, Debug)]
pub struct FrostedGlass {
    /// Gaussian blur radius of the sampled backdrop.
    pub blur_radius: f32,
    /// How much of the blurred backdrop survives; the remainder is the
    /// material tint. The layer itself stays opaque so the sharp scene behind
    /// it cannot bleed through.
    pub opacity: f32,
    /// Backdrop colour saturation. Dark materials desaturate the backdrop --
    /// a value below 1 is intentional, otherwise terminal colours bleed
    /// through as green/cyan smear instead of a neutral frost.
    pub saturation: f32,
    /// Backdrop brightness.
    pub brightness: f32,
    /// Backdrop contrast.
    pub contrast: f32,
    /// Extra tint laid over the blurred backdrop.
    pub tint_opacity: f32,
    /// Panel corner radius.
    pub corner_radius: f32,
    /// Hairline border opacity.
    pub border_opacity: f32,
    /// Hairline border width.
    pub border_width: f32,
    /// Inner edge highlight.
    pub highlight_opacity: f32,
    /// Outer drop shadow.
    pub shadow_opacity: f32,
    /// Gain applied to the blurred backdrop before it is screen-blended over
    /// the panel colour. This vibrancy glow is what makes the frosted surface
    /// show soft waves of the content behind it.
    pub glow: f32,
}

impl Default for FrostedGlass {
    fn default() -> Self {
        Self {
            blur_radius: 24.0,
            opacity: 0.72,
            saturation: 0.45,
            brightness: 1.05,
            contrast: 1.05,
            tint_opacity: 0.12,
            corner_radius: 14.0,
            border_opacity: 0.32,
            border_width: 1.0,
            highlight_opacity: 0.18,
            shadow_opacity: 0.16,
            glow: 0.75,
        }
    }
}

impl FrostedGlass {
    /// Kernel radius in the low-resolution blur target. The backdrop is
    /// downsampled 8x before blurring, so the kernel is expressed in those
    /// texels; the box downsample supplies part of the total smoothing.
    pub fn kernel_radius(&self) -> f32 {
        (self.blur_radius * 0.42).clamp(2.0, 24.0)
    }
}

/// Uniform for the downsample / blur passes.
#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct BlurUniform {
    /// xy = destination resolution, zw = source resolution.
    size: [f32; 4],
    /// xy = blur axis, z = kernel radius in destination texels.
    dir: [f32; 4],
}

/// Uniform for the vibrancy composite.
#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct MaterialUniform {
    /// x = saturation, y = brightness, z = contrast, w = highlight opacity.
    grading: [f32; 4],
    /// x = glow gain.
    extras: [f32; 4],
}

const BLUR_WGSL: &str = include_str!("shaders/blur.wgsl");

const GLASS_WGSL: &str = include_str!("shaders/glass.wgsl");

/// Everything needed to render the glass: pipelines, low-resolution blur
/// targets and the composite bind group.
pub struct GlassRenderer {
    down_pipeline: wgpu::RenderPipeline,
    blur_pipeline: wgpu::RenderPipeline,
    glass_pipeline: wgpu::RenderPipeline,
    blur_layout: wgpu::BindGroupLayout,
    glass_layout: wgpu::BindGroupLayout,
    blur_sampler: wgpu::Sampler,
    glass_sampler: wgpu::Sampler,
    material_buf: wgpu::Buffer,
    texture_format: wgpu::TextureFormat,

    backdrop: Option<wgpu::Texture>,
    backdrop_view: Option<wgpu::TextureView>,
    blur_a: Option<wgpu::Texture>,
    blur_a_view: Option<wgpu::TextureView>,
    blur_b: Option<wgpu::Texture>,
    blur_b_view: Option<wgpu::TextureView>,
    down_buf: Option<wgpu::Buffer>,
    blur_h_buf: Option<wgpu::Buffer>,
    blur_v_buf: Option<wgpu::Buffer>,
    down_bg: Option<wgpu::BindGroup>,
    blur_h_bg: Option<wgpu::BindGroup>,
    blur_v_bg: Option<wgpu::BindGroup>,
    composite_bg: Option<wgpu::BindGroup>,

    low: (u32, u32),
    params: FrostedGlass,
}

impl GlassRenderer {
    pub fn new(device: &wgpu::Device, scene_format: wgpu::TextureFormat) -> Self {
        let blur_format = wgpu::TextureFormat::Rgba16Float;
        let blur_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("frosted-blur-shader"),
            source: wgpu::ShaderSource::Wgsl(BLUR_WGSL.into()),
        });
        let glass_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("frosted-glass-shader"),
            source: wgpu::ShaderSource::Wgsl(GLASS_WGSL.into()),
        });

        let blur_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("frosted-blur-bgl"),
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

        let blur_pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("frosted-blur-pipeline-layout"),
            bind_group_layouts: &[Some(&blur_layout)],
            immediate_size: 0,
        });
        let make_blur_pipeline = |entry: &str, label: &str| {
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some(label),
                layout: Some(&blur_pipeline_layout),
                vertex: wgpu::VertexState {
                    module: &blur_shader,
                    entry_point: Some("vs"),
                    compilation_options: Default::default(),
                    buffers: &[],
                },
                fragment: Some(wgpu::FragmentState {
                    module: &blur_shader,
                    entry_point: Some(entry),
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
            })
        };
        let down_pipeline = make_blur_pipeline("fs_down", "frosted-downsample-pipeline");
        let blur_pipeline = make_blur_pipeline("fs_blur", "frosted-blur-pipeline");

        let glass_pipeline_layout =
            device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("frosted-glass-pipeline-layout"),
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
                    blend: Some(wgpu::BlendState::ALPHA_BLENDING),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            primitive: wgpu::PrimitiveState::default(),
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        });

        let filter = |label: &'static str| {
            device.create_sampler(&wgpu::SamplerDescriptor {
                label: Some(label),
                mag_filter: wgpu::FilterMode::Linear,
                min_filter: wgpu::FilterMode::Linear,
                address_mode_u: wgpu::AddressMode::ClampToEdge,
                address_mode_v: wgpu::AddressMode::ClampToEdge,
                ..Default::default()
            })
        };
        let blur_sampler = filter("frosted-blur-sampler");
        let glass_sampler = filter("frosted-glass-sampler");

        let material_buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("frosted-glass-material"),
            size: std::mem::size_of::<MaterialUniform>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });

        Self {
            down_pipeline,
            blur_pipeline,
            glass_pipeline,
            blur_layout,
            glass_layout,
            blur_sampler,
            glass_sampler,
            material_buf,
            texture_format: blur_format,
            backdrop: None,
            backdrop_view: None,
            blur_a: None,
            blur_a_view: None,
            blur_b: None,
            blur_b_view: None,
            down_buf: None,
            blur_h_buf: None,
            blur_v_buf: None,
            down_bg: None,
            blur_h_bg: None,
            blur_v_bg: None,
            composite_bg: None,
            low: (1, 1),
            params: FrostedGlass::default(),
        }
    }

    /// Update the material parameters (blur radius is a live uniform).
    pub fn set_params(&mut self, queue: &wgpu::Queue, params: FrostedGlass) {
        self.params = params;
        queue.write_buffer(&self.material_buf, 0, bytemuck::bytes_of(&self.material()));
        self.write_kernel(queue);
    }

    /// (Re)create the low-resolution targets for a new window size.
    pub fn resize(
        &mut self,
        device: &wgpu::Device,
        screen_buf: &wgpu::Buffer,
        width: u32,
        height: u32,
    ) {
        let _ = self.texture_format;
        let backdrop = device.create_texture(&wgpu::TextureDescriptor {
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

        // 8x downsample first: blurring full-resolution text leaves glyph
        // shapes visible through the glass.
        let low_w = width.div_ceil(8).max(1);
        let low_h = height.div_ceil(8).max(1);
        let make_low = |label: &'static str| {
            device.create_texture(&wgpu::TextureDescriptor {
                label: Some(label),
                size: wgpu::Extent3d {
                    width: low_w,
                    height: low_h,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: self.texture_format,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT
                    | wgpu::TextureUsages::TEXTURE_BINDING,
                view_formats: &[],
            })
        };
        let blur_a = make_low("frosted-blur-a");
        let blur_a_view = blur_a.create_view(&wgpu::TextureViewDescriptor::default());
        let blur_b = make_low("frosted-blur-b");
        let blur_b_view = blur_b.create_view(&wgpu::TextureViewDescriptor::default());

        let uniform = |size: [f32; 4], dir: [f32; 4], label: &'static str| {
            device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some(label),
                contents: bytemuck::bytes_of(&BlurUniform { size, dir }),
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            })
        };
        let low = (low_w, low_h);
        let kernel = self.params.kernel_radius();
        let down_buf = uniform(
            [low_w as f32, low_h as f32, width as f32, height as f32],
            [0.0; 4],
            "frosted-downsample-uniform",
        );
        let blur_h_buf = uniform(
            [low_w as f32, low_h as f32, low_w as f32, low_h as f32],
            [1.0, 0.0, kernel, 0.0],
            "frosted-blur-h-uniform",
        );
        let blur_v_buf = uniform(
            [low_w as f32, low_h as f32, low_w as f32, low_h as f32],
            [0.0, 1.0, kernel, 0.0],
            "frosted-blur-v-uniform",
        );

        let blur_bg = |buffer: &wgpu::Buffer, source: &wgpu::TextureView, label: &'static str| {
            device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some(label),
                layout: &self.blur_layout,
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: buffer.as_entire_binding(),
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
        let down_bg = blur_bg(&down_buf, &backdrop_view, "frosted-downsample-bg");
        let blur_h_bg = blur_bg(&blur_h_buf, &blur_a_view, "frosted-blur-h-bg");
        let blur_v_bg = blur_bg(&blur_v_buf, &blur_b_view, "frosted-blur-v-bg");

        let composite_bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("frosted-composite-bg"),
            layout: &self.glass_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: screen_buf.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::TextureView(&blur_a_view),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: wgpu::BindingResource::Sampler(&self.glass_sampler),
                },
                wgpu::BindGroupEntry {
                    binding: 3,
                    resource: self.material_buf.as_entire_binding(),
                },
            ],
        });

        self.backdrop = Some(backdrop);
        self.backdrop_view = Some(backdrop_view);
        self.blur_a = Some(blur_a);
        self.blur_a_view = Some(blur_a_view);
        self.blur_b = Some(blur_b);
        self.blur_b_view = Some(blur_b_view);
        self.down_buf = Some(down_buf);
        self.blur_h_buf = Some(blur_h_buf);
        self.blur_v_buf = Some(blur_v_buf);
        self.down_bg = Some(down_bg);
        self.blur_h_bg = Some(blur_h_bg);
        self.blur_v_bg = Some(blur_v_bg);
        self.composite_bg = Some(composite_bg);
        self.low = low;
    }

    /// Encode the backdrop copy, downsample and both blur passes.
    pub fn blur(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        scene_tex: &wgpu::Texture,
        width: u32,
        height: u32,
    ) {
        let (Some(backdrop), Some(blur_a_view), Some(blur_b_view)) =
            (&self.backdrop, &self.blur_a_view, &self.blur_b_view)
        else {
            return;
        };
        let (Some(down_bg), Some(blur_h_bg), Some(blur_v_bg)) =
            (&self.down_bg, &self.blur_h_bg, &self.blur_v_bg)
        else {
            return;
        };
        encoder.copy_texture_to_texture(
            wgpu::TexelCopyTextureInfo {
                texture: scene_tex,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            wgpu::TexelCopyTextureInfo {
                texture: backdrop,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
        );

        for (label, target, bind_group, pipeline) in [
            (
                "frosted-downsample-pass",
                blur_a_view,
                down_bg,
                &self.down_pipeline,
            ),
            (
                "frosted-blur-h-pass",
                blur_b_view,
                blur_h_bg,
                &self.blur_pipeline,
            ),
            (
                "frosted-blur-v-pass",
                blur_a_view,
                blur_v_bg,
                &self.blur_pipeline,
            ),
        ] {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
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

    /// Draw the glass surface. `instances` is the overlay instance buffer and
    /// its first element must be the glass rect.
    pub fn draw<'a>(&'a self, pass: &mut wgpu::RenderPass<'a>, instances: &'a wgpu::Buffer) {
        let Some(bind_group) = &self.composite_bg else {
            return;
        };
        pass.set_pipeline(&self.glass_pipeline);
        pass.set_bind_group(0, bind_group, &[]);
        pass.set_vertex_buffer(0, instances.slice(..));
        pass.draw(0..6, 0..1);
    }

    fn material(&self) -> MaterialUniform {
        let g = self.params;
        MaterialUniform {
            grading: [g.saturation, g.brightness, g.contrast, g.highlight_opacity],
            extras: [g.glow, 0.0, 0.0, 0.0],
        }
    }

    fn write_kernel(&self, queue: &wgpu::Queue) {
        let (Some(h), Some(v)) = (&self.blur_h_buf, &self.blur_v_buf) else {
            return;
        };
        let (low_w, low_h) = self.low;
        let size = [low_w as f32, low_h as f32, low_w as f32, low_h as f32];
        let kernel = self.params.kernel_radius();
        queue.write_buffer(
            h,
            0,
            bytemuck::bytes_of(&BlurUniform {
                size,
                dir: [1.0, 0.0, kernel, 0.0],
            }),
        );
        queue.write_buffer(
            v,
            0,
            bytemuck::bytes_of(&BlurUniform {
                size,
                dir: [0.0, 1.0, kernel, 0.0],
            }),
        );
    }
}
