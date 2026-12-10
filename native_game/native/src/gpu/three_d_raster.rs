//! The 3D layer drawn with the graphics chip's own triangle rasterizer (render pipelines, depth buffer, stencil,
//! blending) instead of [`super`]'s compute shader. Handheld chips (a PowerVR GE8300: 20 ms a frame for the compute
//! rasterizer) draw triangles this way in a millisecond or two.
//!
//! It follows the same rules (`three_d_raster.wgsl` evaluates the same plane equations per pixel), but where the
//! compute shader keeps exact per-pixel state, this path uses eight stencil bits and fixed-function blending, so it
//! is close to the software layer rather than identical:
//! - Stencil: bits 0-5 the polygon ID last written, bit 6 set when a translucent pixel wrote it, bit 7 the shadow
//!   mask. A translucent pixel therefore forgets the opaque ID under it, and a shadow clears the mask where it drew
//!   (one shadow per pixel and mask group) instead of remembering its ID.
//! - Blending onto a pixel that has no 3D yet (alpha 0) must keep the colour whole: the target holds colour times
//!   alpha, and a last pass divides it out. Two translucent layers over nothing blend slightly differently.
//! - Depth is 24-bit; the "equal within a tolerance" test is a small bias.
use super::{Frame, Gpu, Triangle};

/// What a run of triangles (instances) is drawn as.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Kind {
    /// Opaque pixels; `id` is the polygon ID.
    Opaque,
    /// Translucent pixels, with or without writing depth.
    Translucent { depth: bool },
    /// A shadow mask (shadow polygons with ID 0): marks where it is behind the scene.
    Mask,
    /// A shadow: inside the mask, not on the polygons with its own ID.
    Shadow { depth: bool },
    /// Forget the shadow mask (a new group of masks starts).
    ClearMask,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Draw {
    pub kind: Kind,
    pub id: u32,
    pub triangles: std::ops::Range<u32>,
}

/// Appends a draw, joining it to the previous one when that only extends its run of triangles.
/// Shadows with one ID join too: all of them are kept off their own polygons first and blended after, which is what
/// one after the other does (a shadow only takes the mask away where it drew, where the next one's first step
/// has nothing left to do), and each shadow's two draws cost a handheld chip far more than its pixels.
pub(super) fn push(draws: &mut Vec<Draw>, kind: Kind, id: u32, triangles: std::ops::Range<u32>) {
    if let Some(last) = draws.last_mut() {
        if last.kind == kind && last.id == id && last.triangles.end == triangles.start && kind != Kind::ClearMask {
            last.triangles.end = triangles.end;
            return;
        }
    }
    draws.push(Draw { kind, id, triangles });
}

/// Joins opaque runs across translucent draws. A polygon with a translucent texture is two draws, its opaque pixels
/// and its translucent ones, so a row of them alternates between two pipelines, a draw each (a tenth of a
/// millisecond each on a handheld chip: 65 draws for the 32 triangles under the kart of the kart menu). Its opaque
/// draw goes before the translucent draws of the polygons before it instead, into the opaque draw there, when none
/// of its triangles overlaps one of theirs: draws that share no pixel give the same picture in either order.
#[derive(Default)]
pub(super) struct Batch {
    /// The opaque draw that runs may join, and the corners of the triangles in the translucent draws after it.
    opaque: Option<usize>,
    corners: Vec<[[f32; 2]; 3]>,
}

impl Batch {
    /// Translucent triangles compared with each opaque run; past this many, the next opaque run starts a new draw.
    const MOST: usize = 96;

    fn corners(triangles: &[Triangle]) -> impl Iterator<Item = [[f32; 2]; 3]> + '_ {
        triangles.iter().map(|t| [[t.edges[0][3], t.a.color[3]], [t.edges[1][3], t.b.color[3]], [t.edges[2][3], t.c.color[3]]])
    }

    /// A polygon's opaque pixels.
    pub(super) fn opaque(&mut self, draws: &mut Vec<Draw>, id: u32, run: std::ops::Range<u32>, triangles: &[Triangle]) {
        if let Some(at) = self.opaque.filter(|at| at + 1 < draws.len() && draws[*at].id == id) {
            if !Self::corners(triangles).any(|t| self.corners.iter().any(|other| overlap(&t, other))) {
                // The triangles between are of the translucent draws: none of their pixels is opaque.
                draws[at].triangles.end = run.end;
                return;
            }
        }
        push(draws, Kind::Opaque, id, run);
        self.opaque = Some(draws.len() - 1);
        self.corners.clear();
    }

    /// A polygon's translucent pixels.
    pub(super) fn translucent(&mut self, draws: &mut Vec<Draw>, depth: bool, id: u32, run: std::ops::Range<u32>, triangles: &[Triangle]) {
        push(draws, Kind::Translucent { depth }, id, run);
        if self.opaque.is_some() {
            if self.corners.len() + triangles.len() > Self::MOST {
                self.end();
            } else {
                self.corners.extend(Self::corners(triangles));
            }
        }
    }

    /// Another kind of draw follows: nothing joins across it.
    pub(super) fn end(&mut self) {
        self.opaque = None;
        self.corners.clear();
    }
}

/// Whether two triangles (corners in pixels) share more than an edge: no line along a side of either has them on
/// opposite sides of it. Triangles that only touch draw no pixel twice.
fn overlap(a: &[[f32; 2]; 3], b: &[[f32; 2]; 3]) -> bool {
    for (one, other) in [(a, b), (b, a)] {
        for i in 0..3 {
            let (p, q) = (one[i], one[(i + 1) % 3]);
            let normal = [q[1] - p[1], p[0] - q[0]];
            let along = |v: &[f32; 2]| (v[0] - p[0]) * normal[0] + (v[1] - p[1]) * normal[1];
            let span = |t: &[[f32; 2]; 3]| t.iter().map(along).fold((f32::INFINITY, f32::NEG_INFINITY), |(low, high), d| (low.min(d), high.max(d)));
            let ((low, high), (other_low, other_high)) = (span(one), span(other));
            // A thousandth of a pixel of overlap is none: no pixel centre is that near two sides.
            let slack = 0.001 * (normal[0].abs() + normal[1].abs());
            if high <= other_low + slack || other_high <= low + slack {
                return false;
            }
        }
    }
    true
}

const DEPTH: wgpu::TextureFormat = wgpu::TextureFormat::Depth24PlusStencil8;
const MASK: u32 = 0x80;
const TRANSLUCENT: u32 = 0x40;

pub(super) struct Raster {
    /// Colour times alpha, and the depth/stencil buffer, at the layer's size.
    blended: wgpu::TextureView,
    depth: wgpu::TextureView,
    opaque: wgpu::RenderPipeline,
    translucent: [wgpu::RenderPipeline; 2],
    mask: wgpu::RenderPipeline,
    shadow_own: wgpu::RenderPipeline,
    shadow: [wgpu::RenderPipeline; 2],
    clear_mask: wgpu::RenderPipeline,
    resolve: wgpu::RenderPipeline,
    /// The triangles, a frame's in each buffer in turn (`turn`: the last written): writing a buffer the graphics
    /// chip still draws the frame before from makes mobile drivers wait for it, or copy the buffer first.
    instances: [wgpu::Buffer; 3],
    turn: usize,
    layout: wgpu::BindGroupLayout,
    resolve_bind: wgpu::BindGroup,
    size: (u32, u32),
}

impl Raster {
    pub(super) fn new(gpu: &Gpu, target: &wgpu::Texture, uniform: &wgpu::Buffer) -> Raster {
        let device = &gpu.device;
        let size = (target.width(), target.height());
        let texture = |label, format, usage| {
            device
                .create_texture(&wgpu::TextureDescriptor {
                    label: Some(label),
                    size: wgpu::Extent3d { width: size.0, height: size.1, depth_or_array_layers: 1 },
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: wgpu::TextureDimension::D2,
                    format,
                    usage,
                    view_formats: &[],
                })
                .create_view(&Default::default())
        };
        let blended = texture("3d blended", super::Renderer3d::FORMAT, wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING);
        let depth = texture("3d depth", DEPTH, wgpu::TextureUsages::RENDER_ATTACHMENT);
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("3d triangles"),
            source: wgpu::ShaderSource::Wgsl(include_str!("three_d_raster.wgsl").into()),
        });
        let resolve_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("3d resolve"),
            source: wgpu::ShaderSource::Wgsl(include_str!("three_d_resolve.wgsl").into()),
        });
        let entry = |binding, ty| wgpu::BindGroupLayoutEntry { binding, visibility: wgpu::ShaderStages::VERTEX_FRAGMENT, ty, count: None };
        let uniform_ty = wgpu::BindingType::Buffer { ty: wgpu::BufferBindingType::Uniform, has_dynamic_offset: false, min_binding_size: None };
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("3d triangles"),
            entries: &[
                entry(0, wgpu::BindingType::Texture { sample_type: wgpu::TextureSampleType::Uint, view_dimension: wgpu::TextureViewDimension::D2Array, multisampled: false }),
                entry(1, uniform_ty),
            ],
        });
        let resolve_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("3d resolve"),
            entries: &[
                entry(0, wgpu::BindingType::Texture { sample_type: wgpu::TextureSampleType::Float { filterable: false }, view_dimension: wgpu::TextureViewDimension::D2, multisampled: false }),
                entry(1, uniform_ty),
            ],
        });
        let pipeline_layout = |label, layout: &wgpu::BindGroupLayout| {
            device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor { label: Some(label), bind_group_layouts: &[Some(layout)], immediate_size: 0 })
        };
        let triangles_layout = pipeline_layout("3d triangles", &layout);
        // One instance is a `Triangle`: twelve vec4<f32> and its four flag words.
        let mut attributes: Vec<wgpu::VertexAttribute> = (0..12)
            .map(|i| wgpu::VertexAttribute { format: wgpu::VertexFormat::Float32x4, offset: 16 * i, shader_location: i as u32 })
            .collect();
        attributes.push(wgpu::VertexAttribute { format: wgpu::VertexFormat::Uint32x4, offset: 16 * 12, shader_location: 12 });
        let instance_layout = Some(wgpu::VertexBufferLayout {
            array_stride: std::mem::size_of::<Triangle>() as u64,
            step_mode: wgpu::VertexStepMode::Instance,
            attributes: &attributes,
        });
        let blend = wgpu::BlendState {
            color: wgpu::BlendComponent { src_factor: wgpu::BlendFactor::SrcAlpha, dst_factor: wgpu::BlendFactor::OneMinusSrcAlpha, operation: wgpu::BlendOperation::Add },
            alpha: wgpu::BlendComponent { src_factor: wgpu::BlendFactor::One, dst_factor: wgpu::BlendFactor::OneMinusSrcAlpha, operation: wgpu::BlendOperation::Add },
        };
        let face = |compare, depth_fail_op, pass_op| wgpu::StencilFaceState { compare, fail_op: wgpu::StencilOperation::Keep, depth_fail_op, pass_op };
        use wgpu::{CompareFunction as Cmp, StencilOperation as Op};
        struct State {
            label: &'static str,
            fragment: &'static str,
            /// Colour is written (blended or whole), or only depth and stencil.
            color: Option<Option<wgpu::BlendState>>,
            depth_compare: Cmp,
            depth_write: bool,
            stencil: wgpu::StencilFaceState,
            read_mask: u32,
            write_mask: u32,
        }
        let make = |s: State, whole: bool| {
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some(s.label),
                layout: Some(&triangles_layout),
                vertex: wgpu::VertexState {
                    module: &shader,
                    entry_point: Some(if whole { "vs_whole" } else { "vs" }),
                    compilation_options: Default::default(),
                    buffers: if whole { &[] } else { std::slice::from_ref(&instance_layout) },
                },
                primitive: wgpu::PrimitiveState::default(),
                depth_stencil: Some(wgpu::DepthStencilState {
                    format: DEPTH,
                    depth_write_enabled: Some(s.depth_write),
                    depth_compare: Some(s.depth_compare),
                    stencil: wgpu::StencilState { front: s.stencil, back: s.stencil, read_mask: s.read_mask, write_mask: s.write_mask },
                    bias: Default::default(),
                }),
                multisample: wgpu::MultisampleState::default(),
                fragment: Some(wgpu::FragmentState {
                    module: &shader,
                    entry_point: Some(s.fragment),
                    compilation_options: Default::default(),
                    targets: &[Some(wgpu::ColorTargetState {
                        format: super::Renderer3d::FORMAT,
                        blend: s.color.flatten(),
                        write_mask: if s.color.is_some() { wgpu::ColorWrites::ALL } else { wgpu::ColorWrites::empty() },
                    })],
                }),
                multiview_mask: None,
                cache: None,
            })
        };
        // Opaque: write the ID (clearing the translucent bit), keep the shadow mask.
        let opaque = make(
            State { label: "3d opaque", fragment: "fs_opaque", color: Some(None), depth_compare: Cmp::Less, depth_write: true,
                stencil: face(Cmp::Always, Op::Keep, Op::Replace), read_mask: 0xff, write_mask: 0x7f },
            false,
        );
        // Translucent: once per polygon ID at a pixel (reference: ID with the translucent bit).
        let translucent = [false, true].map(|depth_write| {
            make(
                State { label: "3d translucent", fragment: "fs_translucent", color: Some(Some(blend)), depth_compare: Cmp::Less, depth_write,
                    stencil: face(Cmp::NotEqual, Op::Keep, Op::Replace), read_mask: 0x7f, write_mask: 0x7f },
                false,
            )
        });
        // Shadow mask: set the mask bit where the mask polygon is behind the scene (reference: the mask bit).
        let mask = make(
            State { label: "3d shadow mask", fragment: "fs_depth", color: None, depth_compare: Cmp::Less, depth_write: false,
                stencil: face(Cmp::Always, Op::Replace, Op::Keep), read_mask: 0xff, write_mask: MASK },
            false,
        );
        // Shadow, first: no shadow on the opaque polygons with its own ID (reference: mask bit + that ID).
        let shadow_own = make(
            State { label: "3d shadow own", fragment: "fs_depth", color: None, depth_compare: Cmp::Always, depth_write: false,
                stencil: face(Cmp::Equal, Op::Keep, Op::Zero), read_mask: 0xff, write_mask: MASK },
            false,
        );
        // Shadow, then: blend inside the mask, once per pixel.
        let shadow = [false, true].map(|depth_write| {
            make(
                State { label: "3d shadow", fragment: "fs_blend", color: Some(Some(blend)), depth_compare: Cmp::Less, depth_write,
                    stencil: face(Cmp::Equal, Op::Keep, Op::Zero), read_mask: MASK, write_mask: MASK },
                false,
            )
        });
        let clear_mask = make(
            State { label: "3d clear mask", fragment: "fs_nothing", color: None, depth_compare: Cmp::Always, depth_write: false,
                stencil: face(Cmp::Always, Op::Zero, Op::Zero), read_mask: 0xff, write_mask: MASK },
            true,
        );
        let resolve = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("3d resolve"),
            layout: Some(&pipeline_layout("3d resolve", &resolve_layout)),
            vertex: wgpu::VertexState { module: &resolve_shader, entry_point: Some("vs_whole"), compilation_options: Default::default(), buffers: &[] },
            primitive: wgpu::PrimitiveState::default(),
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            fragment: Some(wgpu::FragmentState {
                module: &resolve_shader,
                entry_point: Some("fs_resolve"),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState { format: super::Renderer3d::FORMAT, blend: None, write_mask: wgpu::ColorWrites::ALL })],
            }),
            multiview_mask: None,
            cache: None,
        });
        let resolve_bind = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("3d resolve"),
            layout: &resolve_layout,
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(&blended) },
                wgpu::BindGroupEntry { binding: 1, resource: uniform.as_entire_binding() },
            ],
        });
        Raster {
            blended, depth, opaque, translucent, mask, shadow_own, shadow, clear_mask, resolve,
            instances: std::array::from_fn(|_| super::buffer(device, "3d triangle instances", 1024 * 1024, wgpu::BufferUsages::VERTEX)),
            turn: 0,
            layout, resolve_bind, size,
        }
    }

    /// Draws `draws` (runs of `triangles`) into `target`. `frame` is already in `uniform`.
    pub(super) fn draw(&mut self, gpu: &Gpu, triangles: &[Triangle], draws: &[Draw], frame: &Frame, uniform: &wgpu::Buffer, texels: &wgpu::TextureView, target: &wgpu::Texture) {
        let data: &[u8] = bytemuck::cast_slice(triangles);
        self.turn = (self.turn + 1) % self.instances.len();
        let instances = &mut self.instances[self.turn];
        if data.len() as u64 > instances.size() {
            *instances = super::buffer(&gpu.device, "3d triangle instances", data.len().next_power_of_two() as u64, wgpu::BufferUsages::VERTEX);
        }
        if !data.is_empty() {
            gpu.queue.write_buffer(instances, 0, data);
        }
        let bind = gpu.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("3d triangles"),
            layout: &self.layout,
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(texels) },
                wgpu::BindGroupEntry { binding: 1, resource: uniform.as_entire_binding() },
            ],
        });
        let mut encoder = gpu.device.create_command_encoder(&Default::default());
        {
            // The target holds colour times alpha.
            let [r, g, b, a] = frame.clear.map(f64::from);
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("3d triangles"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &self.blended,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color { r: r * a, g: g * a, b: b * a, a }), store: wgpu::StoreOp::Store },
                })],
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                    view: &self.depth,
                    depth_ops: Some(wgpu::Operations { load: wgpu::LoadOp::Clear(1.0), store: wgpu::StoreOp::Discard }),
                    stencil_ops: Some(wgpu::Operations { load: wgpu::LoadOp::Clear(0), store: wgpu::StoreOp::Discard }),
                }),
                ..Default::default()
            });
            pass.set_bind_group(0, &bind, &[]);
            pass.set_vertex_buffer(0, instances.slice(..));
            pass.set_viewport(0.0, 0.0, self.size.0 as f32, self.size.1 as f32, 0.0, 1.0);
            for d in draws {
                let runs = d.triangles.clone();
                match d.kind {
                    Kind::Opaque => {
                        pass.set_pipeline(&self.opaque);
                        pass.set_stencil_reference(d.id);
                        pass.draw(0..3, runs);
                    }
                    Kind::Translucent { depth } => {
                        pass.set_pipeline(&self.translucent[usize::from(depth)]);
                        pass.set_stencil_reference(TRANSLUCENT | d.id);
                        pass.draw(0..3, runs);
                    }
                    Kind::Mask => {
                        pass.set_pipeline(&self.mask);
                        pass.set_stencil_reference(MASK);
                        pass.draw(0..3, runs);
                    }
                    Kind::Shadow { depth } => {
                        pass.set_pipeline(&self.shadow_own);
                        pass.set_stencil_reference(MASK | d.id);
                        pass.draw(0..3, runs.clone());
                        pass.set_pipeline(&self.shadow[usize::from(depth)]);
                        pass.set_stencil_reference(MASK);
                        pass.draw(0..3, runs);
                    }
                    Kind::ClearMask => {
                        pass.set_pipeline(&self.clear_mask);
                        pass.draw(0..3, 0..1);
                    }
                }
            }
        }
        {
            let view = target.create_view(&Default::default());
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("3d resolve"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT), store: wgpu::StoreOp::Store },
                })],
                ..Default::default()
            });
            pass.set_pipeline(&self.resolve);
            pass.set_bind_group(0, &self.resolve_bind, &[]);
            pass.draw(0..3, 0..1);
        }
        gpu.queue.submit([encoder.finish()]);
    }
}
