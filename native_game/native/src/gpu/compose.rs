//! Screen compositor (block 2 stage B2.3): both screens from the two engines' [`Split`]s and the 3D layer, at the 3D
//! layer's scale. The shader (`compose.wgsl`) is `Split::pixel`, sample by sample. `render_raw` builds the split
//! buffers on the GPU; `render` accepts CPU splits for comparison.
use super::Gpu;
use recomp::gfx2d::Split;

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct Engine {
    eva: u32,
    evb: u32,
    bright_mode: u32,
    bright: u32,
    master_mode: u32,
    master: u32,
    pad: [u32; 2],
}

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct Frame {
    engines: [Engine; 2],
    scale: u32,
    a_top: u32,
    /// Widescreen: DS pixels added on each side of both screens.
    margin: u32,
    /// Combined layout: alpha 0 where only the backdrop/background layer shows.
    alpha_mode: u32,
    /// Map overlay: x, y, width, height in output pixels of the 3D screen (0 alpha = none).
    overlay: [u32; 4],
    overlay_alpha: u32,
    overlay_style: u32,
    /// Widescreen races: draw engine A's sprites from `hud` at the sides.
    hud_spread: u32,
    /// Track style: layers left out of the overlay (bit n = layer n, 4 = sprites).
    track_hide: u32,
}

/// How the map overlay shows the other screen.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OverlayStyle {
    /// The whole screen, as it is.
    Picture = 0,
    /// Its map half (DS columns `TRACK_X0`-255) without the backdrop or the background layer: the course outline and the
    /// racers' heads float over the 3D view (the game keeps its whole-course map while this style shows, see `arrange::WholeCourseTap`).
    Track = 1,
}

impl OverlayStyle {
    /// DS columns of the other screen it shows.
    pub fn source_columns(self) -> (u32, u32) {
        match self {
            OverlayStyle::Picture => (0, 256),
            OverlayStyle::Track => (TRACK_X0, 256 - TRACK_X0),
        }
    }
}

/// First DS column of the map half of the race touch screen: right of the positions list, which reaches column ~110
/// in the game's whole-course view (`compose.wgsl` uses the same value).
pub const TRACK_X0: u32 = 116;

const PIXELS: usize = 256 * 192;

/// What the compositor asks of the render worker, from its last frame: bit 0 = it draws from CPU-made split records
/// ([`recomp::machine::RenderSnapshot::splits_spread`]), so the worker makes them ahead (the window thread then only
/// uploads them); bit 1 = with the HUD spread.
pub static CPU_SPLITS: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(0);

/// The runs of scanlines (256 values each) where `new` differs from `old`, runs less than 8 rows apart joined;
/// everything without an `old`.
fn changed_rows<T: PartialEq>(new: &[T], old: Option<&[T]>) -> Vec<std::ops::Range<usize>> {
    let rows = new.len() / 256;
    let Some(old) = old.filter(|old| old.len() == new.len()) else { return vec![0..rows] };
    let mut runs: Vec<std::ops::Range<usize>> = Vec::new();
    for row in 0..rows {
        if new[row * 256..(row + 1) * 256] == old[row * 256..(row + 1) * 256] {
            continue;
        }
        match runs.last_mut() {
            Some(run) if row < run.end + 8 => run.end = row + 1,
            _ => runs.push(row..row + 1),
        }
    }
    runs
}

/// Track style: only the course outline and the racers' heads. The touch-screen layers it leaves out (bit n = layer
/// code n + 1 in `top`: bits 0-3 BG0-BG3, 4 sprites, 5 sprites of the positions list, 6 sprites smaller than a head:
/// labels like START, the start-line flag). The race clock at the top stays, whole. The positions list's bars are BG3 and, while they slide in,
/// sprites that start left of `TRACK_X0`; leaving those out removes the list instead of cropping it. The course
/// outline (BG2 for the whole course, another background in the close-up) and the heads, timer and labels stay.
const TRACK_HIDE: u32 = 0b110_1000;
fn track_hide() -> u32 {
    TRACK_HIDE
}

pub struct Compositor {
    scale: u32,
    margin: u32,
    /// Map overlay rectangle in output pixels of the (wide) 3D screen, its opacity 0-255 and style; `None` = off.
    overlay: Option<([u32; 4], u32, OverlayStyle)>,
    pipeline: wgpu::ComputePipeline,
    base: wgpu::Buffer,
    other: wgpu::Buffer,
    info: wgpu::Buffer,
    /// Per pixel, the top layer's colour without the backdrop/background layer (0 = see-through), for the map overlay.
    top: wgpu::Buffer,
    /// Widescreen races: engine A's sprites with their side (see `two_d.wgsl`).
    hud: wgpu::Buffer,
    /// Spread the HUD to the sides of the wide 3D screen (Widescreen mod, races).
    hud_spread: bool,
    /// `render_raw` takes the split records from the CPU ([`recomp::gfx2d::Engine2d::render_split_spread`], made
    /// by the render worker while the GPU draws the 3D layer) and uploads them, instead of running the `two_d.wgsl`
    /// passes: the small mobile GPUs of the handhelds the SDL window is for take several frames' time for those
    /// (a PowerVR GE8300: 400 ms a frame). `MKDS_CPU_2D=0`/`1` overrides.
    cpu_2d: bool,
    /// The `hud` buffer holds a frame's records (not zeros).
    hud_uploaded: bool,
    /// Engine B's screen is only shown small ([`Compositor::set_small_b`]).
    small_b: bool,
    /// The CPU-made records the buffers hold, per engine, and whether `top` holds them too: only the rows that
    /// changed are uploaded.
    sent: [Option<Split>; 2],
    sent_top: bool,
    uniform: wgpu::Buffer,
    output: wgpu::Texture,
    staging: Vec<u32>,
    two_d: Option<super::two_d::Renderer2d>,
    /// Display capture at the output scale ([`recomp::machine::CaptureCarry`] on the GPU): per VRAM bank A-D,
    /// engine A's screen from the last frame that captured into it, and how many frames ago.
    captured: Vec<wgpu::Texture>,
    capture_age: [Option<u32>; 4],
    /// Combined layout: both engines' background layer over a 512x512 map period (see `two_d.wgsl`'s `backdrop`).
    backdrop: Option<wgpu::Buffer>,
    /// Combined layout: the 3D layer alone with its depth order in alpha (see `compose.wgsl`), same size as the
    /// output; 1x1 otherwise.
    mask: wgpu::Texture,
}

impl Compositor {
    pub const FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8Unorm;

    pub fn new(gpu: &Gpu, scale: u32) -> Compositor {
        Self::new_wide(gpu, scale, 0)
    }

    /// A compositor whose screens are `margin` DS pixels wider on each side (widescreen). The 3D screen shows the
    /// wide 3D layer there; the 2D layers stay centred, and the other screen gets black bars.
    pub fn new_wide(gpu: &Gpu, scale: u32, margin: u32) -> Compositor {
        let device = &gpu.device;
        let width = 256 + 2 * margin;
        let storage = |label| {
            // Created mapped, so they start as initialised zeros: see `buffer` in `three_d.rs`.
            let buffer = device.create_buffer(&wgpu::BufferDescriptor {
                label: Some(label),
                size: (2 * PIXELS * 4) as u64,
                usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::COPY_SRC,
                mapped_at_creation: true,
            });
            buffer.unmap();
            buffer
        };
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("compositor"),
            source: wgpu::ShaderSource::Wgsl(include_str!("compose.wgsl").into()),
        });
        let pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some("compositor"),
            layout: None,
            module: &shader,
            entry_point: Some("main"),
            compilation_options: Default::default(),
            cache: None,
        });
        let output = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("screens"),
            size: wgpu::Extent3d { width: width * scale, height: 384 * scale, depth_or_array_layers: 1 },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: Self::FORMAT,
            usage: wgpu::TextureUsages::STORAGE_BINDING | wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_SRC | wgpu::TextureUsages::COPY_DST,
            // The window samples it through an sRGB view when the window itself is sRGB (colours pass unchanged).
            view_formats: gpu.srgb_view_formats(),
        });
        let captured = (0..4)
            .map(|_| {
                device.create_texture(&wgpu::TextureDescriptor {
                    label: Some("display capture"),
                    // The whole (widescreen) row: the game shows captures on alternate frames when both screens
                    // show 3D, so a 256-column copy would make the side columns flicker.
                    size: wgpu::Extent3d { width: width * scale, height: 192 * scale, depth_or_array_layers: 1 },
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: wgpu::TextureDimension::D2,
                    format: Self::FORMAT,
                    usage: wgpu::TextureUsages::COPY_SRC | wgpu::TextureUsages::COPY_DST,
                    view_formats: &[],
                })
            })
            .collect();
        Compositor {
            scale,
            margin,
            overlay: None,
            captured,
            capture_age: [None; 4],
            pipeline,
            base: storage("compositor base"),
            other: storage("compositor other"),
            info: storage("compositor info"),
            top: storage("compositor top"),
            hud: storage("compositor hud"),
            hud_spread: false,
            cpu_2d: match std::env::var("MKDS_CPU_2D").as_deref() { Ok("0") => false, Ok(_) => true, Err(_) => cfg!(feature = "sdl") },
            hud_uploaded: false,
            small_b: false,
            sent: [None, None],
            sent_top: false,
            uniform: device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("compositor frame"),
                size: std::mem::size_of::<Frame>() as u64,
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            }),
            output,
            staging: vec![0; 2 * PIXELS],
            two_d: None,
            backdrop: None,
            mask: Self::mask_texture(gpu, 1, 1),
        }
    }

    fn mask_texture(gpu: &Gpu, width: u32, height: u32) -> wgpu::Texture {
        gpu.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("compositor 3D layer"),
            size: wgpu::Extent3d { width, height, depth_or_array_layers: 1 },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: Self::FORMAT,
            usage: wgpu::TextureUsages::STORAGE_BINDING | wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: gpu.srgb_view_formats(),
        })
    }

    /// Combined layout: the 3D layer alone (alpha 1 in front of the 2D layers, 0.5 behind), aligned with
    /// [`Compositor::output`].
    pub fn mask(&self) -> &wgpu::Texture {
        &self.mask
    }

    /// Combined layout: also draw each engine's background layer alone ([`Compositor::backdrop`]) and give the
    /// output alpha 0 where a screen shows only that layer.
    pub fn set_combined(&mut self, gpu: &Gpu, on: bool) {
        if on && self.backdrop.is_none() {
            let n = super::two_d::BACKDROP_SIZE as u64;
            self.backdrop = Some(gpu.device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("compositor backdrop"),
                size: 2 * n * n * 4,
                usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC,
                mapped_at_creation: false,
            }));
            self.mask = Self::mask_texture(gpu, self.output.width(), self.output.height());
        } else if !on && self.backdrop.is_some() {
            self.backdrop = None;
            self.mask = Self::mask_texture(gpu, 1, 1);
        }
    }

    /// Combined layout: per engine (A first), 512x512 packed `0xRRGGBBAA` background-layer pixels.
    pub fn backdrop(&self) -> Option<&wgpu::Buffer> {
        self.backdrop.as_ref()
    }

    pub fn scale(&self) -> u32 {
        self.scale
    }

    pub fn margin(&self) -> u32 {
        self.margin
    }

    /// Shows the other screen inside `rect` (x, y, width, height in output pixels of the 3D screen) at `alpha`.
    /// Widescreen races: moves the HUD's left and right parts against the edges of the wide 3D screen.
    /// Comparison tools only: the HUD split of widescreen races without a widescreen margin.
    pub fn force_hud_spread(&mut self) {
        self.hud_spread = true;
    }

    pub fn set_hud_spread(&mut self, on: bool) {
        self.hud_spread = on && self.margin > 0;
    }

    /// Engine B's screen is only shown small (the map over a race on one screen): the render worker may make its
    /// records on alternate frames ([`CPU_SPLITS`] bit 2).
    pub fn set_small_b(&mut self, on: bool) {
        self.small_b = on;
    }

    pub fn set_overlay(&mut self, overlay: Option<([u32; 4], u32, OverlayStyle)>) {
        self.overlay = overlay.filter(|(r, a, _)| *a > 0 && r[2] > 0 && r[3] > 0);
    }

    fn overlay_fields(&self) -> ([u32; 4], u32, u32) {
        match self.overlay {
            Some((r, a, style)) => (r, a.min(255), style as u32),
            None => ([0; 4], 0, 0),
        }
    }

    /// The output texture (both screens, top first), also between frames.
    pub fn output(&self) -> &wgpu::Texture {
        &self.output
    }

    /// Both screens (top first) at the compositor's scale. `layer3d` must be 256*scale x 192*scale `Rgba8Unorm`.
    pub fn render(&mut self, gpu: &Gpu, a: &Split, b: &Split, a_top: bool, layer3d: &wgpu::Texture) -> &wgpu::Texture {
        assert_eq!((layer3d.width(), layer3d.height()), ((256 + 2 * self.margin) * self.scale, 192 * self.scale), "3D layer scale");
        let mut upload = |buffer: &wgpu::Buffer, field: &dyn Fn(&Split, usize) -> u32| {
            for (e, split) in [a, b].into_iter().enumerate() {
                for i in 0..PIXELS {
                    self.staging[e * PIXELS + i] = field(split, i);
                }
            }
            gpu.queue.write_buffer(buffer, 0, bytemuck::cast_slice(&self.staging));
        };
        upload(&self.base, &|s, i| s.base[i]);
        upload(&self.other, &|s, i| s.other[i]);
        upload(&self.info, &|s, i| s.info[i] as u32);
        let engine = |s: &Split| Engine {
            eva: s.eva,
            evb: s.evb,
            bright_mode: s.bright.0,
            bright: s.bright.1,
            master_mode: s.master.0,
            master: s.master.1,
            pad: [0; 2],
        };
        let (overlay, overlay_alpha, style) = self.overlay_fields();
        let frame = Frame { engines: [engine(a), engine(b)], scale: self.scale, a_top: a_top as u32, margin: self.margin, alpha_mode: 0, overlay, overlay_alpha, overlay_style: style, hud_spread: 0, track_hide: track_hide() };
        gpu.queue.write_buffer(&self.uniform, 0, bytemuck::bytes_of(&frame));
        self.dispatch(gpu, layer3d)
    }

    pub fn prepare_raw(&mut self, gpu: &Gpu) {
        self.two_d.get_or_insert_with(|| super::two_d::Renderer2d::new(gpu));
    }

    /// Build the split buffers on the GPU directly from the raw snapshot.
    pub fn render_raw(&mut self, gpu: &Gpu, snap: &recomp::machine::RenderSnapshot, layer3d: &wgpu::Texture) -> &wgpu::Texture {
        self.render_raw_prepared(gpu, snap, None, layer3d)
    }

    /// [`Compositor::render_raw`]; `prepared`: the frame's split records where the render worker made them
    /// ([`CPU_SPLITS`]: HUD spread, engine A, engine B).
    pub fn render_raw_prepared(&mut self, gpu: &Gpu, snap: &recomp::machine::RenderSnapshot, prepared: Option<(bool, Split, Option<(usize, Split)>)>, layer3d: &wgpu::Texture) -> &wgpu::Texture {
        assert_eq!((layer3d.width(), layer3d.height()), ((256 + 2 * self.margin) * self.scale, 192 * self.scale), "3D layer scale");
        // The Combined layout's backdrop comes from the GPU passes only.
        if self.cpu_2d && self.backdrop.is_none() {
            CPU_SPLITS.store(1 | (self.hud_spread as u8) << 1 | (self.small_b as u8) << 2, std::sync::atomic::Ordering::Release);
            let (a, b) = match prepared {
                // Engine B's records come a few scanlines a frame while its screen is small (the first of them and
                // the records): the last whole set is kept here, and those rows replaced in it.
                Some((spread, a, b)) if spread == self.hud_spread && b.as_ref().is_none_or(|(_, part)| part.base.len() == PIXELS || self.sent[1].is_some()) && (b.is_some() || self.sent[1].is_some()) => (a, b),
                // the first frames, and one when the HUD spread starts or stops
                _ => {
                    let (a, b) = snap.splits_spread(self.hud_spread, 2);
                    (a, Some((0, b)))
                }
            };
            // `top` is read by the Track map overlay only (and the Combined layout, which has no CPU records).
            let top = matches!(self.overlay, Some((_, _, OverlayStyle::Track)));
            let sent_top = std::mem::replace(&mut self.sent_top, top);
            for (engine, split) in [Some((0, a)), b].into_iter().enumerate() {
                let Some((first, split)) = split else { continue };
                let old = self.sent[engine].as_ref();
                let part = first * 256..first * 256 + split.base.len();
                let at = |row: usize| ((engine * PIXELS + (first + row) * 256) * 4) as u64;
                for rows in changed_rows(&split.base, old.and_then(|o| o.base.get(part.clone()))) {
                    gpu.queue.write_buffer(&self.base, at(rows.start), bytemuck::cast_slice(&split.base[rows.start * 256..rows.end * 256]));
                }
                if top {
                    for rows in changed_rows(&split.top, old.filter(|_| sent_top).and_then(|o| o.top.get(part.clone()))) {
                        gpu.queue.write_buffer(&self.top, at(rows.start), bytemuck::cast_slice(&split.top[rows.start * 256..rows.end * 256]));
                    }
                }
                // Only engine A has a 3D layer for `other` and `info` to combine with.
                if engine == 0 {
                    for rows in changed_rows(&split.other, old.map(|o| &o.other[..])) {
                        gpu.queue.write_buffer(&self.other, at(rows.start), bytemuck::cast_slice(&split.other[rows.start * 256..rows.end * 256]));
                    }
                    for rows in changed_rows(&split.info, old.map(|o| &o.info[..])) {
                        let staging = &mut self.staging[..rows.len() * 256];
                        for (to, from) in staging.iter_mut().zip(&split.info[rows.start * 256..rows.end * 256]) {
                            *to = *from as u32;
                        }
                        gpu.queue.write_buffer(&self.info, at(rows.start), bytemuck::cast_slice(staging));
                    }
                    // Only widescreen races have HUD records: otherwise the buffer stays zero.
                    if self.hud_spread || self.hud_uploaded {
                        gpu.queue.write_buffer(&self.hud, 0, bytemuck::cast_slice(&split.hud));
                        self.hud_uploaded = self.hud_spread;
                    }
                }
                match &mut self.sent[engine] {
                    Some(whole) if split.base.len() < PIXELS => whole.replace_rows(first, split),
                    sent => *sent = Some(split),
                }
            }
        } else {
            CPU_SPLITS.store(0, std::sync::atomic::Ordering::Release);
            self.sent = [None, None];
            let renderer = self.two_d.get_or_insert_with(|| super::two_d::Renderer2d::new(gpu));
            renderer.render(gpu, snap, &self.base, &self.other, &self.info, &self.top, &self.hud, self.hud_spread);
            if let Some(back) = &self.backdrop {
                renderer.render_backdrop(gpu, back);
            }
        }
        let engine = |offset: usize| {
            let r = |a: usize| u16::from_le_bytes([snap.io[offset + a], snap.io[offset + a + 1]]) as u32;
            let d = r(0) | r(2) << 16;
            let active = (d >> 16) & 3 == 1 && d & 0x80 == 0;
            Engine { eva: (r(0x52) & 31).min(16), evb: ((r(0x52) >> 8) & 31).min(16),
                bright_mode: (r(0x50) >> 6) & 3, bright: (r(0x54) & 31).min(16),
                master_mode: if active { r(0x6c) >> 14 } else { 0 },
                master: if active { (r(0x6c) & 31).min(16) } else { 0 }, pad: [0; 2] }
        };
        let (overlay, overlay_alpha, style) = self.overlay_fields();
        let frame = Frame { engines: [engine(0), engine(0x1000)], scale: self.scale,
            a_top: ((snap.io[0x305] >> 7) & 1) as u32, margin: self.margin, alpha_mode: self.backdrop.is_some() as u32, overlay, overlay_alpha, overlay_style: style,
            hud_spread: self.hud_spread as u32, track_hide: track_hide() };
        gpu.queue.write_buffer(&self.uniform, 0, bytemuck::bytes_of(&frame));
        self.dispatch(gpu, layer3d);
        self.carry_capture(gpu, snap);
        &self.output
    }

    /// Display capture: where engine B shows a recently captured bank, show the engine A image captured there
    /// (at this scale); remember this frame's engine A if it captures.
    fn carry_capture(&mut self, gpu: &Gpu, snap: &recomp::machine::RenderSnapshot) {
        let h = 192 * self.scale;
        let size = wgpu::Extent3d { width: (256 + 2 * self.margin) * self.scale, height: h, depth_or_array_layers: 1 };
        fn at(texture: &wgpu::Texture, x: u32, y: u32) -> wgpu::TexelCopyTextureInfo<'_> {
            wgpu::TexelCopyTextureInfo { texture, mip_level: 0, origin: wgpu::Origin3d { x, y, z: 0 }, aspect: wgpu::TextureAspect::All }
        }
        let x = 0;
        let (a_y, b_y) = if snap.a_top() { (0, h) } else { (h, 0) };
        let mut encoder = gpu.device.create_command_encoder(&Default::default());
        let mut used = false;
        for age in self.capture_age.iter_mut().flatten() {
            *age += 1;
        }
        if let Some(bank) = recomp::machine::CaptureCarry::shown(snap, self.capture_age) {
            encoder.copy_texture_to_texture(at(&self.captured[bank], 0, 0), at(&self.output, x, b_y), size);
            used = true;
        }
        if let Some(bank) = snap.capture_bank() {
            encoder.copy_texture_to_texture(at(&self.output, x, a_y), at(&self.captured[bank], 0, 0), size);
            self.capture_age[bank] = Some(0);
            used = true;
        }
        if used {
            gpu.queue.submit([encoder.finish()]);
        }
    }

    /// Comparison only: verify every split record, including records hidden by the current 3D layer.
    pub fn split_differences(&self, gpu: &Gpu, a: &Split, b: &Split) -> usize {
        let size = (2 * PIXELS * 4) as u64;
        let buffer = gpu.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("2D comparison"), size: size * 5,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ, mapped_at_creation: false,
        });
        let mut encoder = gpu.device.create_command_encoder(&Default::default());
        for (i, source) in [&self.base, &self.other, &self.info, &self.top, &self.hud].into_iter().enumerate() {
            encoder.copy_buffer_to_buffer(source, 0, &buffer, i as u64 * size, size);
        }
        gpu.queue.submit([encoder.finish()]);
        buffer.slice(..).map_async(wgpu::MapMode::Read, |r| r.expect("2D readback"));
        gpu.device.poll(wgpu::PollType::wait_indefinitely()).expect("2D completion");
        let bytes = buffer.slice(..).get_mapped_range().expect("2D mapped range");
        let words: &[u32] = bytemuck::cast_slice(&bytes);
        let mut differences = 0;
        for (engine, s) in [a,b].into_iter().enumerate() {
            for i in 0..PIXELS {
                let at = engine * PIXELS + i;
                differences += usize::from(words[at] != s.base[i] || words[2 * PIXELS + at] != s.other[i] || words[4 * PIXELS + at] != s.info[i] as u32
                    || words[6 * PIXELS + at] != s.top[i] || words[8 * PIXELS + at] != s.hud[i]);
            }
        }
        differences
    }

    pub fn uploaded_2d(&self) -> usize {
        self.two_d.as_ref().map_or(0, |r| r.uploaded)
    }

    fn dispatch(&self, gpu: &Gpu, layer3d: &wgpu::Texture) -> &wgpu::Texture {
        let view3d = layer3d.create_view(&Default::default());
        let out = self.output.create_view(&Default::default());
        let mask = self.mask.create_view(&Default::default());
        let bind = gpu.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("compositor"),
            layout: &self.pipeline.get_bind_group_layout(0),
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: self.base.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 1, resource: self.other.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 2, resource: self.info.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 3, resource: wgpu::BindingResource::TextureView(&view3d) },
                wgpu::BindGroupEntry { binding: 4, resource: wgpu::BindingResource::TextureView(&out) },
                wgpu::BindGroupEntry { binding: 5, resource: self.uniform.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 6, resource: self.top.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 8, resource: self.hud.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 7, resource: wgpu::BindingResource::TextureView(&mask) },
            ],
        });
        let mut encoder = gpu.device.create_command_encoder(&Default::default());
        {
            let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor { label: Some("compose"), timestamp_writes: None });
            pass.set_pipeline(&self.pipeline);
            pass.set_bind_group(0, &bind, &[]);
            // A race on one screen: the other screen's half of the output is not shown (the map over the race
            // comes from its records).
            let rows = if self.small_b { 192 } else { 384 };
            pass.dispatch_workgroups(((256 + 2 * self.margin) * self.scale).div_ceil(8), (rows * self.scale).div_ceil(8), 1);
        }
        gpu.queue.submit([encoder.finish()]);
        &self.output
    }
}

/// Uploads a packed-RGBA 256x192 layer (the software 3D layer) as a texture the compositor can read.
pub fn upload_layer(gpu: &Gpu, pixels: &[u32]) -> wgpu::Texture {
    let texture = gpu.device.create_texture(&wgpu::TextureDescriptor {
        label: Some("software 3d layer"),
        size: wgpu::Extent3d { width: 256, height: 192, depth_or_array_layers: 1 },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba8Unorm,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
    });
    let bytes: Vec<u8> = pixels.iter().flat_map(|p| p.to_be_bytes()).collect();
    gpu.queue.write_texture(
        texture.as_image_copy(),
        &bytes,
        wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(256 * 4), rows_per_image: Some(192) },
        texture.size(),
    );
    texture
}
