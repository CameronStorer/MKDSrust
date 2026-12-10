//! 2D engine, software (T061 / lane L6): composes one screen (256x192) from the I/O registers,
//! palette, VRAM and OAM of one engine. Implemented: DISPCNT display modes 0/1, text backgrounds
//! (4 and 8 bit, flips, scroll with wrap, all four sizes), regular sprites (1D and 2D tile mapping,
//! all shapes and sizes, flips, priorities), backdrop. Not yet: affine / extended / bitmap
//! backgrounds, rotated sprites, windows, mosaic, blending and brightness, extended palettes.
//! Documented console behaviour only; no game data.

pub const W: usize = 256;
pub const H: usize = 192;

pub struct Engine2d<'a> {
    /// The engine's register block (0x00..0x70: DISPCNT at 0, BGxCNT at 8, scroll at 0x10).
    pub regs: &'a [u8],
    /// Reads a byte of VRAM at a console address (0x06000000.. for A, 0x06200000.. for B).
    pub vram: &'a (dyn Fn(u32) -> u8 + Sync),
    /// The same bytes as a table of pages, where the caller has one (read without a call per byte).
    pub pages: Option<&'a VramPages<'a>>,
    /// BG VRAM base for this engine (0x06000000 or 0x06200000) and OBJ VRAM base (0x06400000 / 0x06600000).
    pub bg_base: u32,
    pub obj_base: u32,
    /// 1 KB palette: 0x000 BG, 0x200 OBJ (RGB555).
    pub pal: &'a [u8],
    /// 1 KB OAM for this engine.
    pub oam: &'a [u8],
    /// The 3D engine's frame (packed `0xRRGGBBAA`, alpha 0 = nothing drawn), shown as BG0 when DISPCNT bit 3 is set.
    pub layer3d: Option<&'a [u32]>,
    /// GPU-only extended palettes: four 8 KiB BG slots and one 8 KiB OBJ slot.
    pub ext_bg: Option<&'a [u8]>,
    pub ext_obj: Option<&'a [u8]>,
}

fn rgb(c: u16) -> u32 {
    let e = |v: u16| {
        let v = (v & 31) as u32;
        (v << 3) | (v >> 2)
    };
    (e(c) << 24) | (e(c >> 5) << 16) | (e(c >> 10) << 8) | 0xFF
}

const OBJ_SIZES: [[(usize, usize); 4]; 3] = [
    [(8, 8), (16, 16), (32, 32), (64, 64)],
    [(16, 8), (32, 8), (32, 16), (64, 32)],
    [(8, 16), (8, 32), (16, 32), (32, 64)],
];

/// VRAM pages: the smallest bank, and what every mapping is aligned to.
const PAGE: usize = 0x4000;

/// An engine's BG and OBJ VRAM as tables of [`PAGE`]-sized pages (unmapped ones all zero).
pub struct VramPages<'a> {
    bg: Vec<&'a [u8; PAGE]>,
    obj: Vec<&'a [u8; PAGE]>,
    bg_base: u32,
    obj_base: u32,
}

impl VramPages<'_> {
    #[inline(always)]
    fn read(&self, a: u32) -> u8 {
        let i = a.wrapping_sub(self.bg_base) as usize;
        if let Some(page) = self.bg.get(i / PAGE) {
            return page[i % PAGE];
        }
        let i = a.wrapping_sub(self.obj_base) as usize;
        self.obj.get(i / PAGE).map_or(0, |page| page[i % PAGE])
    }
}

impl Engine2d<'_> {
    /// A byte of VRAM at a console address.
    #[inline(always)]
    fn v(&self, a: u32) -> u8 {
        match self.pages {
            Some(pages) => pages.read(a),
            None => (self.vram)(a),
        }
    }

    fn r16(&self, off: usize) -> u32 {
        self.regs.get(off).copied().unwrap_or(0) as u32
            | (self.regs.get(off + 1).copied().unwrap_or(0) as u32) << 8
    }
    fn dispcnt(&self) -> u32 {
        self.r16(0) | self.r16(2) << 16
    }
    fn pal(&self, i: usize) -> u16 {
        (self.pal.get(i * 2).copied().unwrap_or(0) as u16)
            | (self.pal.get(i * 2 + 1).copied().unwrap_or(0) as u16) << 8
    }
    fn extended(palette: Option<&[u8]>, index: usize) -> u16 {
        let bytes = palette.and_then(|p| p.get(index * 2..index * 2 + 2));
        bytes.map_or(0, |b| u16::from_le_bytes([b[0], b[1]]))
    }

    /// The standard palettes (backgrounds 0-255, sprites 256-511) as packed colours.
    fn colors(&self) -> [u32; 512] {
        std::array::from_fn(|i| rgb(self.pal(i)))
    }

    /// `N` bytes of VRAM from address `a` on.
    #[inline(always)]
    fn v_row<const N: usize>(&self, a: u32) -> [u8; N] {
        if let Some(pages) = self.pages {
            let i = a.wrapping_sub(pages.bg_base) as usize;
            if let Some(bytes) = pages.bg.get(i / PAGE).and_then(|page| page.get(i % PAGE..i % PAGE + N)) {
                return bytes.try_into().expect("N bytes");
            }
        }
        std::array::from_fn(|k| self.v(a + k as u32))
    }

    /// A whole scanline of text background `bg`: `out[x]` is `bg_pixel(bg, x, y)`, made tile by tile (the map
    /// entry, the tile's row and the registers are read once a tile rather than once a pixel). `colors`:
    /// [`Engine2d::colors`].
    fn bg_line(&self, bg: usize, y: usize, out: &mut [Option<u32>; W], colors: &[u32; 512]) {
        let d = self.dispcnt();
        let cnt = self.r16(8 + 2 * bg);
        let (hofs, vofs) = (self.r16(0x10 + 4 * bg) & 0x1FF, self.r16(0x12 + 4 * bg) & 0x1FF);
        let char_base = self.bg_base + ((d >> 24) & 7) * 0x10000 + ((cnt >> 2) & 15) * 0x4000;
        let screen_base = self.bg_base + ((d >> 27) & 7) * 0x10000 + ((cnt >> 8) & 31) * 0x800;
        let size = (cnt >> 14) & 3;
        let x_mask = if size & 1 != 0 { 511 } else { 255 };
        let py = (y as u32 + vofs) & if size & 2 != 0 { 511 } else { 255 };
        let ty = (py % 256) / 8;
        let (eight_bit, extended) = (cnt & 0x80 != 0, d & (1 << 30) != 0);
        let slot = if bg < 2 && cnt & 0x2000 != 0 { bg + 2 } else { bg };
        let mut x = 0;
        while x < W {
            let px = (x as u32 + hofs) & x_mask;
            let block = match size {
                0 => 0,
                1 => px / 256,
                2 => py / 256,
                _ => (py / 256) * 2 + px / 256,
            };
            let ea = screen_base + block * 0x800 + (ty * 32 + (px % 256) / 8) * 2;
            let ent = u16::from_le_bytes(self.v_row(ea)) as u32;
            let (tile, hf, vf, pal) = (ent & 0x3FF, ent & 0x400 != 0, ent & 0x800 != 0, (ent >> 12) as usize);
            let iy = if vf { 7 - py % 8 } else { py % 8 };
            // the rest of this tile's row (a map wraps on a tile boundary, so `px` only counts up in here)
            let columns = (px % 8) as usize..8.min((px % 8) as usize + W - x);
            let cells = &mut out[x..x + columns.len()];
            x += columns.len();
            if eight_bit {
                let row = u64::from_le_bytes(self.v_row(char_base + tile * 64 + iy * 8));
                for (cell, column) in cells.iter_mut().zip(columns) {
                    let idx = (row >> (if hf { 7 - column } else { column } * 8)) as usize & 255;
                    *cell = (idx != 0).then(|| if extended { rgb(Self::extended(self.ext_bg, slot * 4096 + pal * 256 + idx)) } else { colors[idx] });
                }
            } else {
                let row = u32::from_le_bytes(self.v_row(char_base + tile * 32 + iy * 4));
                if row == 0 {
                    cells.fill(None);
                    continue;
                }
                for (cell, column) in cells.iter_mut().zip(columns) {
                    let idx = (row >> (if hf { 7 - column } else { column } * 4)) as usize & 15;
                    *cell = (idx != 0).then(|| colors[(pal * 16 + idx) & 511]);
                }
            }
        }
    }

    /// Whether background `bg` is a text background in this display mode (else affine, extended or none).
    fn is_text(&self, bg: usize) -> bool {
        matches!((self.dispcnt() & 7, bg), (0, _) | (1, 0 | 1 | 3) | (2..=5, 0 | 1) | (3, 2))
    }

    /// One text-background pixel: palette colour index (0 = transparent) and the resolved colour.
    fn bg_pixel(&self, bg: usize, x: usize, y: usize) -> Option<u32> {
        let d = self.dispcnt();
        let cnt = self.r16(8 + 2 * bg);
        let (hofs, vofs) = (
            self.r16(0x10 + 4 * bg) & 0x1FF,
            self.r16(0x12 + 4 * bg) & 0x1FF,
        );
        let char_base = self.bg_base + ((d >> 24) & 7) * 0x10000 + ((cnt >> 2) & 15) * 0x4000;
        let screen_base = self.bg_base + ((d >> 27) & 7) * 0x10000 + ((cnt >> 8) & 31) * 0x800;
        let size = (cnt >> 14) & 3;
        let (px, py) = (
            (x as u32 + hofs) & if size & 1 != 0 { 511 } else { 255 },
            (y as u32 + vofs) & if size & 2 != 0 { 511 } else { 255 },
        );
        // each 256x256 screen block is 0x800 bytes; wide maps put the second block right after the first,
        // 512x512 maps order them 0 1 / 2 3
        let block = match size {
            0 => 0,
            1 => px / 256,
            2 => py / 256,
            _ => (py / 256) * 2 + px / 256,
        };
        let (tx, ty) = ((px % 256) / 8, (py % 256) / 8);
        let ea = screen_base + block * 0x800 + (ty * 32 + tx) * 2;
        let ent = self.v(ea) as u32 | self.v(ea + 1) as u32 * 256;
        let (tile, hf, vf, pal) = (
            ent & 0x3FF,
            ent & 0x400 != 0,
            ent & 0x800 != 0,
            (ent >> 12) as usize,
        );
        let (mut ix, mut iy) = ((px % 8) as u32, (py % 8) as u32);
        if hf {
            ix = 7 - ix;
        }
        if vf {
            iy = 7 - iy;
        }
        if cnt & 0x80 != 0 {
            let idx = self.v(char_base + tile * 64 + iy * 8 + ix) as usize;
            (idx != 0).then(|| {
                let slot = if bg < 2 && cnt & 0x2000 != 0 {
                    bg + 2
                } else {
                    bg
                };
                rgb(if d & (1 << 30) != 0 {
                    Self::extended(self.ext_bg, slot * 4096 + pal * 256 + idx)
                } else {
                    self.pal(idx)
                })
            })
        } else {
            let b = self.v(char_base + tile * 32 + iy * 4 + ix / 2) as usize;
            let idx = if ix & 1 == 0 { b & 15 } else { b >> 4 };
            (idx != 0).then(|| rgb(self.pal(pal * 16 + idx)))
        }
    }

    /// Affine tile backgrounds, including mode 5's extended 16-bit tile maps.
    fn affine_pixel(&self, bg: usize, x: usize, y: usize, extended: bool) -> Option<u32> {
        let d = self.dispcnt();
        let cnt = self.r16(8 + 2 * bg);
        let reg = 0x20 + (bg - 2) * 0x10;
        let signed16 = |offset| self.r16(offset) as u16 as i16 as i32;
        let reference =
            |offset| ((self.r16(offset) | (self.r16(offset + 2) << 16)) as i32) << 4 >> 4;
        let sx =
            (reference(reg + 8) + signed16(reg) * x as i32 + signed16(reg + 2) * y as i32) >> 8;
        let sy =
            (reference(reg + 12) + signed16(reg + 4) * x as i32 + signed16(reg + 6) * y as i32)
                >> 8;
        let size = (cnt >> 14) & 3;
        let bitmap = extended && cnt & 0x80 != 0;
        let (width, height) = if bitmap {
            [(128, 128), (256, 256), (512, 256), (512, 512)][size as usize]
        } else {
            let side = 128i32 << size;
            (side, side)
        };
        let (sx, sy) = if cnt & 0x2000 != 0 {
            (sx.rem_euclid(width), sy.rem_euclid(height))
        } else if sx < 0 || sy < 0 || sx >= width || sy >= height {
            return None;
        } else {
            (sx, sy)
        };
        let read16 = |a| self.v(a) as u16 | (self.v(a + 1) as u16) << 8;
        if bitmap {
            let base = self.bg_base + ((cnt >> 8) & 31) * 0x4000;
            let offset = (sy * width + sx) as u32;
            return if cnt & 4 != 0 {
                let color = read16(base + offset * 2);
                (color & 0x8000 != 0).then(|| rgb(color))
            } else {
                let index = self.v(base + offset) as usize;
                (index != 0).then(|| rgb(self.pal(index)))
            };
        }
        let base = self.bg_base + ((d >> 27) & 7) * 0x10000 + ((cnt >> 8) & 31) * 0x800;
        let map_index = (sy / 8 * (width / 8) + sx / 8) as u32;
        let entry = if extended {
            read16(base + map_index * 2)
        } else {
            self.v(base + map_index) as u16
        };
        let tile = if extended { entry & 1023 } else { entry };
        let (mut ix, mut iy) = ((sx % 8) as u32, (sy % 8) as u32);
        if extended && entry & 0x400 != 0 {
            ix = 7 - ix;
        }
        if extended && entry & 0x800 != 0 {
            iy = 7 - iy;
        }
        let chars = self.bg_base + ((d >> 24) & 7) * 0x10000 + ((cnt >> 2) & 15) * 0x4000;
        let index = self.v(chars + tile as u32 * 64 + iy * 8 + ix) as usize;
        (index != 0).then(|| {
            rgb(if extended && d & (1 << 30) != 0 {
                Self::extended(
                    self.ext_bg,
                    bg * 4096 + (entry >> 12) as usize * 256 + index,
                )
            } else {
                self.pal(index)
            })
        })
    }

    fn background_pixel(&self, bg: usize, x: usize, y: usize) -> Option<u32> {
        let mode = self.dispcnt() & 7;
        let kind = match (mode, bg) {
            (0, _) | (1, 0 | 1 | 3) | (2..=5, 0 | 1) | (3, 2) => 0,
            (1 | 2 | 4, 2) | (2, 3) => 1,
            (3..=5, 3) | (5, 2) => 2,
            _ => return None,
        };
        match kind {
            0 => self.bg_pixel(bg, x, y),
            1 => self.affine_pixel(bg, x, y, false),
            _ => self.affine_pixel(bg, x, y, true),
        }
    }

    /// Sprites for one scanline: (priority, colour) per x, first sprite in OAM order wins.
    fn sprites_line(&self, y: usize, window: bool) -> [Option<(u8, u32, bool)>; W] {
        self.sprites_line_tagged(y, window).map(|pixel| pixel.map(|(priority, color, semi, _)| (priority, color, semi)))
    }

    /// [`Engine2d::sprites_line`] with the sprite's tag for the GPU compositor (see `sprite` in `two_d.wgsl`): bits
    /// 0-1 the side its middle is on (1 left, 2 centre, 3 right), bit 2 it starts left of the race map's half,
    /// bit 3 it is smaller than 16 x 16.
    fn sprites_line_tagged(&self, y: usize, window: bool) -> [Option<(u8, u32, bool, u8)>; W] {
        let (objects, count) = self.objects(window);
        self.sprites_line_of(&objects[..count], y)
    }

    /// The sprites that can show (`window`: those making the object window instead), in OAM order: their
    /// attributes 0-2, and how many there are.
    fn objects(&self, window: bool) -> ([(u32, u32, u32); 128], usize) {
        let mut objects = [(0, 0, 0); 128];
        let mut count = 0;
        for i in 0..128usize {
            let (a0, a1, a2) = (self.r_oam(i * 8), self.r_oam(i * 8 + 2), self.r_oam(i * 8 + 4));
            let hidden = a0 & 0x300 == 0x200;
            if hidden || ((a0 >> 10) & 3 == 2) != window || (a0 >> 14) & 3 == 3 {
                continue;
            }
            objects[count] = (a0, a1, a2);
            count += 1;
        }
        (objects, count)
    }

    /// [`Engine2d::sprites_line_tagged`] of the sprites `objects` ([`Engine2d::objects`]).
    fn sprites_line_of(&self, objects: &[(u32, u32, u32)], y: usize) -> [Option<(u8, u32, bool, u8)>; W] {
        let mut line = [None; W];
        let d = self.dispcnt();
        let one_d = d & (1 << 4) != 0;
        let boundary = 32u32 << ((d >> 20) & 3);
        for &(a0, a1, a2) in objects {
            let affine = a0 & 0x100 != 0;
            let mode = (a0 >> 10) & 3;
            let shape = ((a0 >> 14) & 3) as usize;
            let (w, h) = OBJ_SIZES[shape][((a1 >> 14) & 3) as usize];
            let double = affine && a0 & 0x200 != 0;
            let (bw, bh) = if double { (w * 2, h * 2) } else { (w, h) };
            let oy = (a0 & 0xFF) as usize;
            let rel = (y + 256 - oy) & 0xFF;
            if rel >= bh {
                continue;
            }
            let ox = ((a1 & 0x1FF) as i32) << 23 >> 23;
            let middle = ox + bw as i32 / 2;
            let tag = if middle < 80 { 1 } else if middle > 176 { 3 } else { 2 }
                | u8::from(ox < 116) << 2
                | u8::from(bw < 16 || bh < 16) << 3;
            let (hf, vf) = (a1 & 0x1000 != 0, a1 & 0x2000 != 0);
            let c256 = a0 & 0x2000 != 0;
            let prio = ((a2 >> 10) & 3) as u8;
            let matrix = ((a1 >> 9) & 31) as usize * 32;
            let coefficient = |n: usize| self.r_oam(matrix + 6 + n * 8) as u16 as i16 as i32;
            for sx in 0..bw {
                let px = ox + sx as i32;
                if !(0..W as i32).contains(&px)
                    || line[px as usize].is_some_and(|(p, _, _, _)| p <= prio)
                {
                    continue;
                }
                let (rx, ry) = if affine {
                    let dx = sx as i32 - bw as i32 / 2;
                    let dy = rel as i32 - bh as i32 / 2;
                    let rx = ((coefficient(0) * dx + coefficient(1) * dy) >> 8) + w as i32 / 2;
                    let ry = ((coefficient(2) * dx + coefficient(3) * dy) >> 8) + h as i32 / 2;
                    if rx < 0 || ry < 0 || rx >= w as i32 || ry >= h as i32 {
                        continue;
                    }
                    (rx as usize, ry as usize)
                } else {
                    (
                        if hf { w - 1 - sx } else { sx },
                        if vf { h - 1 - rel } else { rel },
                    )
                };
                let (tx, ty) = (rx / 8, ry / 8);
                let tile = a2 & 0x3FF;
                let bpt = if c256 { 64u32 } else { 32 };
                let base = self.obj_base;
                let tile_addr = if one_d {
                    base + tile * boundary + (ty * (w / 8) + tx) as u32 * bpt
                } else {
                    base + (tile + (tx as u32) * (bpt / 32) + (ty as u32) * 32) * 32
                };
                let (ix, iy) = ((rx % 8) as u32, (ry % 8) as u32);
                let col = if mode == 3 {
                    if a2 >> 12 == 0 {
                        continue;
                    }
                    let address = if d & 0x40 != 0 {
                        base + tile * (128 << ((d >> 22) & 1)) + (ry * w + rx) as u32 * 2
                    } else {
                        let width = if d & 0x20 != 0 { 256 } else { 128 };
                        let tiles = width / 8;
                        base + ((tile % tiles) * 8
                            + (tile / tiles) * 8 * width
                            + ry as u32 * width
                            + rx as u32)
                            * 2
                    };
                    let color =
                        self.v(address) as u16 | (self.v(address + 1) as u16) << 8;
                    (color & 0x8000 != 0).then(|| rgb(color))
                } else if c256 {
                    let idx = self.v(tile_addr + iy * 8 + ix) as usize;
                    (idx != 0).then(|| {
                        rgb(if d & (1 << 31) != 0 {
                            Self::extended(self.ext_obj, (a2 >> 12) as usize * 256 + idx)
                        } else {
                            self.pal(256 + idx)
                        })
                    })
                } else {
                    let b = self.v(tile_addr + iy * 4 + ix / 2) as usize;
                    let idx = if ix & 1 == 0 { b & 15 } else { b >> 4 };
                    (idx != 0).then(|| rgb(self.pal(256 + ((a2 >> 12) as usize) * 16 + idx)))
                };
                if let Some(c) = col {
                    line[px as usize] = Some((prio, c, mode == 1, tag));
                }
            }
        }
        line
    }

    fn r_oam(&self, off: usize) -> u32 {
        self.oam.get(off).copied().unwrap_or(0) as u32
            | (self.oam.get(off + 1).copied().unwrap_or(0) as u32) << 8
    }

    fn window_mask(&self, d: u32, x: usize, y: usize, object: bool) -> u32 {
        if d & 0xe000 == 0 {
            return 0x3f;
        }
        let contains = |range: u32, point: usize| {
            let (start, end) = ((range >> 8) as usize, (range & 255) as usize);
            if start <= end {
                point >= start && point < end
            } else {
                point >= start || point < end
            }
        };
        for i in 0..2 {
            if d & (0x2000 << i) != 0
                && contains(self.r16(0x40 + i * 2), x)
                && contains(self.r16(0x44 + i * 2), y)
            {
                return (self.r16(0x48) >> (i * 8)) & 0x3f;
            }
        }
        (self.r16(0x4a) >> if object { 8 } else { 0 }) & 0x3f
    }

    /// The two-layer stack `render` builds from a pixel's layers `found` (those of `render`'s scan, in its order,
    /// without its early stops: [`Px`]); `three_d` = `None` (no 3D pixel here) or the alpha of a 3D pixel; same
    /// early stops as `render`.
    #[inline(always)]
    fn fold(found: &[(u8, u32, bool, bool)], effects: &Effects, mask: u32, three_d: Option<u32>) -> [(usize, u32, bool); 2] {
        let blend = effects.blend;
        let mut layers = [(5usize, effects.backdrop, false); 2];
        let mut count = 0;
        for &(layer, color, semi, is_3d) in found {
            let layer = layer as usize;
            let color = match (is_3d, three_d) {
                (true, None) => continue,
                (true, Some(alpha)) => alpha,
                _ => color,
            };
            layers[count] = (layer, color, semi);
            count += 1;
            let alpha = (semi && (layer != 0 || color & 255 != 255)) || (blend >> 6) & 3 == 1 && blend & (1 << layer) != 0;
            if count == 2 || mask & 32 == 0 || blend & 0x3f00 == 0 || !alpha {
                break;
            }
        }
        layers
    }

    /// `render`'s blend of a two-layer stack (before master brightness). `d`: DISPCNT; `mask`: window mask.
    #[inline(always)]
    fn blend_stack(effects: &Effects, d: u32, mask: u32, layers: [(usize, u32, bool); 2]) -> u32 {
        if mask & 32 == 0 {
            return layers[0].1 | 255;
        }
        let (blend, coefficients) = (effects.blend, effects.coefficients);
        let ((first, color, semi), (second, behind, _)) = (layers[0], layers[1]);
        let mut best = color | 255;
        if mask & 32 != 0 {
            let mode = (blend >> 6) & 3;
            let target = blend & (1 << first) != 0;
            if (semi || mode == 1 && target) && blend & (0x100 << second) != 0 {
                let (ea, eb, divisor) = if first == 0 && d & 8 != 0 {
                    (color & 255, 255 - (color & 255), 255)
                } else {
                    ((coefficients & 31).min(16), ((coefficients >> 8) & 31).min(16), 16)
                };
                let channel = |shift: u32| ((((color >> shift) & 255u32) * ea + ((behind >> shift) & 255) * eb) / divisor).min(255);
                best = channel(24) << 24 | channel(16) << 16 | channel(8) << 8 | 255;
            } else if target && matches!(mode, 2 | 3) {
                best = brighten(color, mode, (effects.brightness & 31).min(16));
            }
        }
        best
    }

    /// The screen with its 3D layer left open, so the 3D can be drawn elsewhere (another resolution, the GPU) and
    /// combined afterwards by [`Split::compose`] or the GPU compositor. `Split::compose(layer3d)` equals `render()`
    /// with the same `layer3d`.
    pub fn render_split(&self) -> Split {
        self.render_split_spread(false)
    }

    /// [`Engine2d::render_split`]; `spread`: engine A's HUD goes to [`Split::hud`] instead of its layers while its
    /// 3D is on (widescreen races). Everything here equals the GPU `split` pass (`two_d.wgsl`), record for record.
    pub fn render_split_spread(&self, spread: bool) -> Split {
        self.render_split_rows(spread, 0..H)
    }

    /// The scanlines `rows` of [`Engine2d::render_split_spread`] (the records hold those rows only), so that
    /// several threads can share a screen.
    pub fn render_split_rows(&self, spread: bool, rows: std::ops::Range<usize>) -> Split {
        let (mut split, drawn) = self.split_blank(rows.len());
        if drawn {
            self.render_split_into(spread, rows, split.rows_mut());
        }
        split
    }

    /// The records of `rows` scanlines before anything is drawn in them, and whether there is anything to draw
    /// ([`Engine2d::render_split_into`]): not with the display off or in a mode not supported here.
    fn split_blank(&self, rows: usize) -> (Split, bool) {
        let d = self.dispcnt();
        let pixels = rows * W;
        let blend = self.r16(0x50);
        let coefficients = self.r16(0x52);
        let master = self.r16(0x6c);
        let mut split = Split {
            base: vec![0xFFFF_FFFFu32; pixels],
            info: vec![0u8; pixels],
            other: vec![0u32; pixels],
            top: vec![0u32; pixels],
            hud: vec![0u32; pixels],
            eva: (coefficients & 31).min(16),
            evb: ((coefficients >> 8) & 31).min(16),
            bright: ((blend >> 6) & 3, (self.r16(0x54) & 31).min(16)),
            master: (master >> 14, (master & 31).min(16)),
        };
        let mode = (d >> 16) & 3;
        if mode == 0 || d & 0x80 != 0 {
            split.master = (0, 0);
            return (split, false); // display off / forced blank: white, no 3D
        }
        if mode != 1 {
            split.base.fill(0);
            split.master = (0, 0);
            return (split, false); // VRAM / main-memory display: not supported here
        }
        (split, true)
    }

    /// Draws the scanlines `rows` into `split`, their records as [`Engine2d::split_blank`] left them.
    fn render_split_into(&self, spread: bool, rows: std::ops::Range<usize>, split: SplitRows) {
        let d = self.dispcnt();
        let first_row = rows.start;
        let blend = self.r16(0x50);
        let three_d_on = d & 8 != 0 && d & 0x100 != 0;
        let blend_mode = (blend >> 6) & 3;
        let spread = spread && self.bg_base == 0x0600_0000 && d & 8 != 0;
        // The background layer: the enabled background drawn furthest back (5: none).
        let (mut back, mut back_key) = (5usize, 0u32);
        for bg in 0..4usize {
            if d & (0x100 << bg) == 0 || (bg == 0 && d & 8 != 0) {
                continue;
            }
            let key = (self.r16(8 + bg * 2) & 3) << 2 | bg as u32;
            if back == 5 || key >= back_key {
                (back, back_key) = (bg, key);
            }
        }
        let mut order = Order { stages: [(0, 0); 20], count: 0 };
        for priority in 0..4u8 {
            let backgrounds = (0..4u8).filter(|&bg| d & (0x100 << bg) != 0 && self.r16(8 + 2 * bg as usize) & 3 == priority as u32);
            for stage in (d & 0x1000 != 0).then_some((priority, 0)).into_iter().chain(backgrounds.map(|bg| (priority, bg + 1))) {
                order.stages[order.count] = stage;
                order.count += 1;
            }
        }
        // With no background but the 3D layer (a race's 3D screen), a pixel without a sprite depends on its window
        // mask alone: its records are made once per mask.
        let plain = !spread && (0..4usize).all(|bg| d & (0x100 << bg) == 0 || (bg == 0 && d & 8 != 0));
        let mut plain_records = [None::<(u32, u8, u32)>; 64];
        let effects = Effects { blend, coefficients: self.r16(0x52), brightness: self.r16(0x54), backdrop: rgb(self.pal(0)) };
        let backdrop = effects.backdrop;
        let colors = self.colors();
        // The text backgrounds are drawn a scanline at a time; the others pixel by pixel, where they show.
        let text: [bool; 4] = std::array::from_fn(|bg| d & (0x100 << bg) != 0 && !(bg == 0 && d & 8 != 0) && self.is_text(bg));
        // Nothing blends, so the first layer of a pixel is all of it.
        let never = blend & 0x3f00 == 0;
        let mut pixels = [Px { mask: 0, hole: false, state: 0, reached_3d: false, hud: 0, found: [(5, 0, false, false); 3] }; W];
        let mut line = [None; W];
        let (objects, count) = self.objects(false);
        let objects = &objects[..count];
        for y in rows {
            let sprites = if d & 0x1000 != 0 { self.sprites_line_of(objects, y) } else { [None; W] };
            let object_window = if d & 0x9000 == 0x9000 { self.sprites_line(y, true) } else { [None; W] };
            let mut sprite_priorities = 0u8;
            if d & 0x1000 != 0 {
                for sprite in sprites.iter().flatten() {
                    sprite_priorities |= 1 << sprite.0;
                }
            }
            for (x, pixel) in pixels.iter_mut().enumerate() {
                let mut mask = self.window_mask(d, x, y, object_window[x].is_some());
                // A window that switches the 3D off here (the item box's inside) is HUD too: see `two_d.wgsl`.
                let hole = spread && d & 0x100 != 0 && mask & 1 == 0;
                if hole {
                    mask |= 1;
                }
                (pixel.mask, pixel.hole, pixel.state, pixel.reached_3d, pixel.hud) = (mask as u8, hole, 0, false, 0);
            }
            // The layers, front to back, each across the scanline.
            for &(priority, step) in &order.stages[..order.count] {
                if step == 0 {
                    // the sprites, in front of the backgrounds of their priority
                    if sprite_priorities & (1 << priority) == 0 {
                        continue;
                    }
                    let target = blend_mode == 1 && blend & 16 != 0;
                    for (pixel, sprite) in pixels.iter_mut().zip(&sprites) {
                        let Some((sprite_priority, color, semi, tag)) = *sprite else { continue };
                        if sprite_priority != priority || pixel.state >= 3 || pixel.mask & 16 == 0 {
                            continue;
                        }
                        if spread && !pixel.reached_3d {
                            if pixel.hud == 0 {
                                pixel.hud = color & 0xffff_ff00 | (tag & 3) as u32;
                            }
                            continue;
                        }
                        pixel.push((4, color, semi, false), never || !(semi || target));
                    }
                    continue;
                }
                let bg = step as usize - 1;
                let bit = 1u8 << bg;
                if bg == 0 && d & 8 != 0 {
                    for pixel in pixels.iter_mut() {
                        if pixel.state < 3 && pixel.mask & 1 != 0 {
                            pixel.found[pixel.state as usize] = (0, 0, true, true);
                            pixel.state += 1;
                            pixel.reached_3d = true;
                        }
                    }
                    continue;
                }
                if text[bg] {
                    self.bg_line(bg, y, &mut line, &colors);
                }
                let last = never || !(blend_mode == 1 && blend & (1 << bg) != 0);
                for (x, pixel) in pixels.iter_mut().enumerate() {
                    if pixel.state >= 3 || pixel.mask & bit == 0 {
                        continue;
                    }
                    let color = if text[bg] { line[x] } else { self.background_pixel(bg, x, y) };
                    let Some(color) = color else { continue };
                    if spread && !pixel.reached_3d {
                        if pixel.hud == 0 {
                            pixel.hud = color & 0xffff_ff00 | side_of(x);
                        }
                        continue;
                    }
                    pixel.push((bg as u8, color, false, false), last);
                }
            }
            for x in 0..W {
                let i = (y - first_row) * W + x;
                let pixel = &pixels[x];
                let (mask, hole) = (pixel.mask as u32, pixel.hole);
                let plain = plain && sprites[x].is_none();
                if let Some((base, info, other)) = plain_records[mask as usize & 63].filter(|_| plain) {
                    (split.base[i], split.info[i], split.other[i]) = (base, info, other);
                    continue;
                }
                // Both stacks (without and with a 3D pixel) are folded from the pixel's layers.
                let found = &pixel.found[..(pixel.state & 3) as usize];
                let without = Self::fold(found, &effects, mask, None);
                split.hud[i] = if pixel.hud == 0 && hole { backdrop & 0xffff_ff00 | side_of(x) } else { pixel.hud };
                split.base[i] = Self::blend_stack(&effects, d, mask, without);
                // The top layer's own colour, named in the alpha byte (1-4 BG0-BG3, 5 sprites, 6 sprites of the
                // positions list, 7 small sprites); 0 where it is the backdrop or the background layer.
                let (first, color, _) = without[0];
                if first != 5 && first != back {
                    let tag = sprites[x].map_or(0, |sprite| sprite.3);
                    let layer = if first == 4 && tag & 4 != 0 { 6 } else if first == 4 && tag & 8 != 0 { 7 } else { first as u32 + 1 };
                    split.top[i] = color & 0xffff_ff00 | layer;
                }
                'with_3d: {
                if !three_d_on || mask & 1 == 0 {
                    break 'with_3d;
                }
                // Where would a translucent 3D pixel sit, and what is next to it?
                let with = Self::fold(found, &effects, mask, Some(0x80));
                let effective = mask & 32 != 0;
                if with[0].0 == 0 {
                    // 3D on top. Translucent: `render` collected the real layer behind it. Opaque: `render` stops at
                    // the 3D pixel, so "behind" is the backdrop and any blend returns the 3D colour itself.
                    let (second, behind) = (with[1].0, with[1].1);
                    let translucent_blends = effective && blend & (0x100 << second) != 0;
                    let opaque_blends = effective && blend & (0x100 << 5) != 0;
                    let brightens = effective && blend & 1 != 0 && matches!(blend_mode, 2 | 3);
                    split.info[i] = 1 | (translucent_blends as u8) << 2 | (opaque_blends as u8) << 3 | (brightens as u8) << 4;
                    split.other[i] = behind;
                } else if with[1].0 == 0 {
                    // 3D directly under the top layer: either they blend, or the top layer shows with a result that
                    // may differ from `base` (whose second layer is what lies under the 3D).
                    let (first, color, semi) = with[0];
                    let target = blend & (1 << first) != 0;
                    if effective && (semi || blend_mode == 1 && target) && blend & 0x100 != 0 {
                        split.info[i] = 2;
                        split.other[i] = color;
                    } else {
                        split.info[i] = 3;
                        split.other[i] = Self::blend_stack(&effects, d, mask, [with[0], (0, 0, true)]);
                    }
                }
                }
                if plain {
                    debug_assert!(split.top[i] == 0 && split.hud[i] == 0);
                    plain_records[mask as usize & 63] = Some((split.base[i], split.info[i], split.other[i]));
                }
            }
        }
    }

    /// Render the whole screen as packed `0xRRGGBBAA`.
    pub fn render(&self) -> Vec<u32> {
        self.render_rows(0..H)
    }

    /// Scanlines `rows` of [`Engine2d::render`]: scanlines do not depend on each other, so bands of them can be
    /// rendered on several threads.
    pub fn render_rows(&self, rows: std::ops::Range<usize>) -> Vec<u32> {
        let d = self.dispcnt();
        let mut out = vec![0xFFFF_FFFFu32; W * rows.len()];
        let mode = (d >> 16) & 3;
        if mode == 0 {
            return out; // display off: white
        }
        if d & 0x80 != 0 {
            return out;
        } // forced blank
        if mode != 1 {
            return vec![0u32; W * rows.len()]; // VRAM / main-memory display: not supported here
        }
        let backdrop = rgb(self.pal(0));
        let blend = self.r16(0x50);
        let coefficients = self.r16(0x52);
        for y in rows.clone() {
            let sprites = if d & 0x1000 != 0 {
                self.sprites_line(y, false)
            } else {
                [None; W]
            };
            let object_window = if d & 0x9000 == 0x9000 {
                self.sprites_line(y, true)
            } else {
                [None; W]
            };
            for x in 0..W {
                let mask = self.window_mask(d, x, y, object_window[x].is_some());
                let mut layers = [(5usize, backdrop, false); 2];
                let mut count = 0;
                let mut add = |layer, color, semi| {
                    layers[count] = (layer, color, semi);
                    count += 1;
                    let alpha = (semi && (layer != 0 || color & 255 != 255))
                        || (blend >> 6) & 3 == 1 && blend & (1 << layer) != 0;
                    count == 2 || mask & 32 == 0 || blend & 0x3f00 == 0 || !alpha
                };
                // Objects precede backgrounds at equal priority; the second
                // visible layer is needed for alpha effects and 3D composition.
                'p: for prio in 0..4u32 {
                    if let Some((sp, c, semi)) = sprites[x] {
                        if mask & 16 != 0 && sp as u32 == prio && add(4, c, semi) {
                            break 'p;
                        }
                    }
                    for bg in 0..4usize {
                        if mask & (1 << bg) == 0 {
                            continue;
                        }
                        if bg == 0 && d & 8 != 0 && d & 0x100 != 0 && self.r16(8) & 3 == prio {
                            if let Some(l) = self.layer3d {
                                let c = l[y * W + x];
                                if c & 0xFF != 0 && add(0, c, true) {
                                    break 'p;
                                }
                            }
                            continue;
                        }
                        if d & (0x100 << bg) != 0 && self.r16(8 + 2 * bg) & 3 == prio {
                            if let Some(c) = self.background_pixel(bg, x, y) {
                                if add(bg, c, false) {
                                    break 'p;
                                }
                            }
                        }
                    }
                }
                let ((first, color, semi), (second, behind, _)) = (layers[0], layers[1]);
                let mut best = color | 255;
                if mask & 32 != 0 {
                    let mode = (blend >> 6) & 3;
                    let target = blend & (1 << first) != 0;
                    if (semi || mode == 1 && target) && blend & (0x100 << second) != 0 {
                        let (ea, eb, divisor) = if first == 0 && d & 8 != 0 {
                            (color & 255, 255 - (color & 255), 255)
                        } else {
                            (
                                (coefficients & 31).min(16),
                                ((coefficients >> 8) & 31).min(16),
                                16,
                            )
                        };
                        let channel = |shift: u32| {
                            ((((color >> shift) & 255u32) * ea + ((behind >> shift) & 255) * eb)
                                / divisor)
                                .min(255)
                        };
                        best = channel(24) << 24 | channel(16) << 16 | channel(8) << 8 | 255;
                    } else if target && matches!(mode, 2 | 3) {
                        let amount = (self.r16(0x54) & 31).min(16);
                        let channel = |shift: u32| {
                            let value = (color >> shift) & 255;
                            if mode == 2 {
                                value + (255 - value) * amount / 16
                            } else {
                                value - value * amount / 16
                            }
                        };
                        best = channel(24) << 24 | channel(16) << 16 | channel(8) << 8 | 255;
                    }
                }
                out[(y - rows.start) * W + x] = best;
            }
        }
        let master = self.r16(0x6c);
        let factor = (master & 31).min(16);
        if matches!(master >> 14, 1 | 2) && factor != 0 {
            for pixel in &mut out {
                let channel = |shift: u32| {
                    let value = (*pixel >> shift) & 255u32;
                    if master >> 14 == 1 {
                        value + (255 - value) * factor / 16
                    } else {
                        value - value * factor / 16
                    }
                };
                *pixel = (channel(24) << 24) | (channel(16) << 16) | (channel(8) << 8) | 255;
            }
        }
        out
    }
}

/// Brightness up (`mode` 2) or down (3) of a packed colour by `amount`/16, as BLDCNT / BLDY do.
fn brighten(color: u32, mode: u32, amount: u32) -> u32 {
    let channel = |shift: u32| {
        let value = (color >> shift) & 255;
        if mode == 2 { value + (255 - value) * amount / 16 } else { value - value * amount / 16 }
    };
    channel(24) << 24 | channel(16) << 16 | channel(8) << 8 | 255
}

/// One engine's screen with the 3D layer left open (see [`Engine2d::render_split`]). Everything is at 256x192; the
/// 3D layer may be sampled at any resolution, each 3D sample combining with the record of the DS pixel it lies in.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Split {
    /// The colour wherever no 3D pixel shows (packed `0xRRGGBBAA`, before master brightness).
    pub base: Vec<u32>,
    /// Per pixel, bits 0-1: 0 = a 3D pixel here is hidden; 1 = it is on top; 2 = it blends under the layer above
    /// (`other`) with `eva`/`evb`; 3 = it makes the layers above show as `other`. For 1: bit 2 = a translucent 3D pixel
    /// blends with `other` (the layer behind it) by its alpha, bit 3 = an opaque one counts as blended (no
    /// brightness), bit 4 = brightness (`bright`) applies when it does not blend.
    pub info: Vec<u8>,
    pub other: Vec<u32>,
    /// Map overlay: the top layer's own colour with the layer named in the alpha byte (1-4 BG0-BG3, 5 sprites,
    /// 6 sprites of the positions list, 7 small sprites), 0 where it is the backdrop or the background layer.
    pub top: Vec<u32>,
    /// Widescreen races ([`Engine2d::render_split_spread`]): the HUD pixel taken out of the layers, colour | side
    /// (1 left, 2 centre, 3 right), 0 for none.
    pub hud: Vec<u32>,
    pub eva: u32,
    pub evb: u32,
    /// BLDCNT mode (2 = up, 3 = down) and BLDY amount.
    pub bright: (u32, u32),
    /// MASTER_BRIGHT mode (1 = up, 2 = down) and factor, applied last.
    pub master: (u32, u32),
}

/// Some scanlines of a [`Split`]'s records, to draw into.
pub(crate) struct SplitRows<'a> {
    base: &'a mut [u32],
    info: &'a mut [u8],
    other: &'a mut [u32],
    top: &'a mut [u32],
    hud: &'a mut [u32],
}

impl Split {
    fn rows_mut(&mut self) -> SplitRows<'_> {
        SplitRows { base: &mut self.base, info: &mut self.info, other: &mut self.other, top: &mut self.top, hud: &mut self.hud }
    }

    /// The records in bands of `rows` scanlines, top to bottom.
    fn bands_mut(&mut self, rows: usize) -> impl Iterator<Item = SplitRows<'_>> {
        let n = rows * W;
        let rest = self.other.chunks_mut(n).zip(self.top.chunks_mut(n)).zip(self.hud.chunks_mut(n));
        self.base.chunks_mut(n).zip(self.info.chunks_mut(n)).zip(rest).map(|((base, info), ((other, top), hud))| SplitRows { base, info, other, top, hud })
    }

    /// Puts the rows of `below` ([`Engine2d::render_split_rows`], same frame) under this one's.
    pub fn append(&mut self, below: Split) {
        self.base.extend(below.base);
        self.info.extend(below.info);
        self.other.extend(below.other);
        self.top.extend(below.top);
        self.hud.extend(below.hud);
    }

    /// The colour of one sample: DS pixel `i` with the 3D sample `c3` (packed `0xRRGGBBAA`, alpha 0 = none).
    /// The GPU compositor's shader is this function; keep them in step.
    pub fn pixel(&self, i: usize, c3: u32) -> u32 {
        let info = self.info[i] as u32;
        let a3 = c3 & 255;
        let other = self.other[i];
        let mut c = match info & 3 {
            _ if a3 == 0 => self.base[i],
            0 => self.base[i],
            1 => {
                let blends = if a3 == 255 { info & 8 != 0 } else { info & 4 != 0 };
                if blends {
                    // An opaque pixel gives `other` weight 0: the 3D colour itself, but no brightness.
                    let ch = |s: u32| ((((c3 >> s) & 255) * a3 + ((other >> s) & 255) * (255 - a3)) / 255).min(255);
                    ch(24) << 24 | ch(16) << 16 | ch(8) << 8 | 255
                } else if info & 16 != 0 {
                    brighten(c3, self.bright.0, self.bright.1)
                } else {
                    c3 | 255
                }
            }
            2 => {
                let ch = |s: u32| ((((other >> s) & 255) * self.eva + ((c3 >> s) & 255) * self.evb) / 16).min(255);
                ch(24) << 24 | ch(16) << 16 | ch(8) << 8 | 255
            }
            _ => other,
        };
        if matches!(self.master.0, 1 | 2) && self.master.1 != 0 {
            c = brighten(c, if self.master.0 == 1 { 2 } else { 3 }, self.master.1);
        }
        c
    }

    /// The finished screen at 256x192 from a 3D layer of the same size (the software path).
    pub fn compose(&self, layer3d: Option<&[u32]>) -> Vec<u32> {
        (0..W * H).map(|i| self.pixel(i, layer3d.map_or(0, |l| l[i]))).collect()
    }
}

/// Render engine `engine` (0 = A, 1 = B) from the live memory model.
pub fn render_bus(hw: &mut crate::ds_mem::Bus, engine: usize) -> Vec<u32> {
    render_bus_with_3d(hw, engine, None)
}

/// As [`render_bus`], with the 3D frame available to engine A's BG0.
pub fn render_bus_with_3d(
    hw: &mut crate::ds_mem::Bus,
    engine: usize,
    layer3d: Option<&[u32]>,
) -> Vec<u32> {
    render_memory(&hw.io, &hw.palette, &hw.oam, &hw.vram, engine, layer3d)
}

/// Render from borrowed GPU memory; shared by live-bus and immutable-snapshot callers.
pub(crate) fn render_memory(
    io: &[u8], palette: &[u8], oam_bytes: &[u8], vram: &[crate::ds_mem::Bank],
    engine: usize, layer3d: Option<&[u32]>,
) -> Vec<u32> {
    with_engine(io, palette, oam_bytes, vram, engine, layer3d, |e| e.render())
}

/// As [`render_memory`], with the 3D layer left open ([`Engine2d::render_split`]).
pub(crate) fn split_memory(io: &[u8], palette: &[u8], oam_bytes: &[u8], vram: &[crate::ds_mem::Bank], engine: usize) -> Split {
    with_engine(io, palette, oam_bytes, vram, engine, None, |e| e.render_split())
}

/// The frame's layers in `render`'s scan order: per priority the sprites (`(priority, 0)`), then each enabled
/// background of that priority (`(priority, background + 1)`).
struct Order {
    stages: [(u8, u8); 20],
    count: usize,
}

/// What a frame's blending needs: BLDCNT, BLDALPHA, BLDY and the backdrop colour.
struct Effects {
    blend: u32,
    coefficients: u32,
    brightness: u32,
    backdrop: u32,
}

/// A pixel of the scanline being made ([`Engine2d::render_split_into`]).
#[derive(Clone, Copy)]
struct Px {
    /// The window mask, bit 0 set in a `hole`.
    mask: u8,
    hole: bool,
    /// How many layers are in `found` (bits 0-1); bit 7: neither stack needs another.
    state: u8,
    reached_3d: bool,
    /// Widescreen races (see `split` in `two_d.wgsl`): every 2D pixel in front of the 3D layer is HUD; the topmost
    /// one leaves the stack for here (colour | side, 0 for none).
    hud: u32,
    /// The layers here, front to back: `(layer, colour, semi, is_3d)` (layer 0-3 BG, 4 OBJ; the 3D layer as layer
    /// 0 with `is_3d`). Three are enough for both stacks [`Engine2d::fold`] derives (two layers besides the single
    /// 3D one).
    found: [(u8, u32, bool, bool); 3],
}

impl Px {
    /// Adds a layer. `last`: nothing shows behind it, so with only the 3D layer in front (or nothing), both
    /// stacks end here.
    #[inline(always)]
    fn push(&mut self, layer: (u8, u32, bool, bool), last: bool) {
        let n = self.state;
        self.found[n as usize] = layer;
        self.state = n + 1;
        if (last || self.mask & 32 == 0) && (n == 0 || n == 1 && self.reached_3d) {
            self.state |= 0x80;
        }
    }
}

impl Split {
    /// Puts `part` (whole scanlines, as [`Engine2d::render_split_rows`] makes them) at scanline `first_row`; the
    /// screen's blend and brightness settings become `part`'s.
    pub fn replace_rows(&mut self, first_row: usize, part: Split) {
        let at = first_row * W;
        self.base[at..at + part.base.len()].copy_from_slice(&part.base);
        self.info[at..at + part.info.len()].copy_from_slice(&part.info);
        self.other[at..at + part.other.len()].copy_from_slice(&part.other);
        self.top[at..at + part.top.len()].copy_from_slice(&part.top);
        self.hud[at..at + part.hud.len()].copy_from_slice(&part.hud);
        (self.eva, self.evb, self.bright, self.master) = (part.eva, part.evb, part.bright, part.master);
    }
}

/// The side of the screen a HUD pixel in column `x` belongs to: 1 left, 2 centre, 3 right.
fn side_of(x: usize) -> u32 {
    if x < 80 { 1 } else if x >= 176 { 3 } else { 2 }
}

/// Both engines' [`Engine2d::render_split_spread`] (`spread`: engine A's) for the GPU compositor, on `threads`
/// threads: they take the two screens in bands of scanlines, whichever is next, so any number of threads shares the
/// work evenly however the two screens differ.
pub(crate) fn splits_memory(io: &[u8], palette: &[u8], oam_bytes: &[u8], vram: &[crate::ds_mem::Bank], spread: bool, threads: usize) -> (Split, Split) {
    let (a, b) = splits_memory_engines(io, palette, oam_bytes, vram, spread, threads, 0..SPLIT_BANDS);
    (a, b.expect("engine B"))
}

/// Scanlines in one of the [`SPLIT_BANDS`] bands a screen's records are made in.
pub const SPLIT_BAND: usize = 16;
pub const SPLIT_BANDS: usize = H / SPLIT_BAND;

/// [`splits_memory`]; of engine B's records only the bands `engine_b` (their rows alone, for
/// [`Split::replace_rows`]; `None` for no band): a host that shows that screen small can make a few bands a frame.
pub(crate) fn splits_memory_engines(io: &[u8], palette: &[u8], oam_bytes: &[u8], vram: &[crate::ds_mem::Bank], spread: bool, threads: usize, engine_b: std::ops::Range<usize>) -> (Split, Option<Split>) {
    const BAND: usize = SPLIT_BAND;
    const BANDS: usize = SPLIT_BANDS;
    let engine_b = engine_b.start.min(BANDS)..engine_b.end.min(BANDS);
    with_engine(io, palette, oam_bytes, vram, 0, None, |a| {
        with_engine(io, palette, oam_bytes, vram, 1, None, |b| {
            // Each screen's records are made in place, in bands that the threads take whichever is next.
            let (mut screen_a, draw_a) = a.split_blank(H);
            let (mut screen_b, draw_b) = b.split_blank(engine_b.len() * BAND);
            let bands_a = screen_a.bands_mut(BAND).enumerate().filter(|_| draw_a).map(|(band, rows)| (true, band, rows));
            let bands_b = screen_b.bands_mut(BAND).enumerate().filter(|_| draw_b).map(|(band, rows)| (false, band + engine_b.start, rows));
            let bands = std::sync::Mutex::new(bands_a.chain(bands_b));
            let work = || loop {
                let next = bands.lock().expect("2D bands").next();
                let Some((is_a, band, rows)) = next else { return };
                let lines = band * BAND..(band + 1) * BAND;
                if is_a { a.render_split_into(spread, lines, rows) } else { b.render_split_into(false, lines, rows) }
            };
            std::thread::scope(|s| {
                for _ in 1..threads {
                    s.spawn(work);
                }
                work();
            });
            drop(bands);
            (screen_a, (!engine_b.is_empty()).then_some(screen_b))
        })
    })
}

/// Both screens as [`render_memory`] draws them (engine A with `layer3d`, then engine B), on `threads` threads that
/// take bands of scanlines, whichever is next.
pub(crate) fn screens_memory(io: &[u8], palette: &[u8], oam_bytes: &[u8], vram: &[crate::ds_mem::Bank], layer3d: &[u32], threads: usize) -> (Vec<u32>, Vec<u32>) {
    const BAND: usize = 16;
    const BANDS: usize = H / BAND;
    with_engine(io, palette, oam_bytes, vram, 0, Some(layer3d), |a| {
        with_engine(io, palette, oam_bytes, vram, 1, None, |b| {
            let bands = in_bands(2 * BANDS, threads, |band| {
                let rows = band % BANDS * BAND..(band % BANDS + 1) * BAND;
                if band < BANDS { a.render_rows(rows) } else { b.render_rows(rows) }
            });
            let mut screens = bands.chunks(BANDS).map(|screen| screen.concat());
            (screens.next().expect("engine A"), screens.next().expect("engine B"))
        })
    })
}

/// `work(0..count)` on `threads` threads (this one included), each taking whichever item is next; the results in
/// item order.
pub(crate) fn in_bands<T: Send>(count: usize, threads: usize, work: impl Fn(usize) -> T + Sync) -> Vec<T> {
    let next = std::sync::atomic::AtomicUsize::new(0);
    let run = || {
        let mut done = Vec::new();
        loop {
            let item = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            if item >= count {
                return done;
            }
            done.push((item, work(item)));
        }
    };
    let mut all = std::thread::scope(|s| {
        let others: Vec<_> = (1..threads.min(count)).map(|_| s.spawn(run)).collect();
        let mut all = run();
        for other in others {
            all.extend(other.join().expect("render band"));
        }
        all
    });
    all.sort_by_key(|(item, _)| *item);
    all.into_iter().map(|(_, result)| result).collect()
}

/// Builds engine `engine` over borrowed GPU memory and hands it to `f`.
fn with_engine<R>(
    io: &[u8], palette: &[u8], oam_bytes: &[u8], vram: &[crate::ds_mem::Bank],
    engine: usize, layer3d: Option<&[u32]>, f: impl FnOnce(&Engine2d) -> R,
) -> R {
    let io_off = if engine == 0 { 0 } else { 0x1000 };
    let regs: Vec<u8> = (0..0x70).map(|i| io[io_off + i]).collect();
    let pal: Vec<u8> = palette[engine * 0x400..engine * 0x400 + 0x400].to_vec();
    let oam: Vec<u8> = oam_bytes[engine * 0x400..engine * 0x400 + 0x400].to_vec();
    let (ext_bg, ext_obj) = extended_palettes(io, vram, engine);
    let (bg, obj) = if engine == 0 {
        (0x0600_0000, 0x0640_0000)
    } else {
        (0x0620_0000, 0x0660_0000)
    };
    // Resolve bank mappings once per frame, rather than doing a CPU bus lookup (and scanning all nine banks) for
    // every tile/palette sample of every pixel: a table of 16 KiB pages (the smallest bank, and every mapping's
    // alignment) that point into the banks themselves.
    static NO_PAGE: [u8; PAGE] = [0; PAGE];
    let sizes = if engine == 0 { [0x80000, 0x40000] } else { [0x20000, 0x20000] };
    let mut pages: [Vec<&[u8; PAGE]>; 2] = sizes.map(|size| vec![&NO_PAGE; size / PAGE]);
    let mut shared = false; // two banks at one address: their bytes are ORed
    for bank in 0..9 {
        let cnt = io[if bank < 7 { 0x240 + bank } else { 0x248 + bank - 7 }];
        if cnt & 0x80 == 0 {
            continue;
        }
        let Some(base) = crate::ds_mem::vram_place(bank, cnt & 7, (cnt >> 3) & 3) else {
            continue;
        };
        for (start, pages) in [bg, obj].into_iter().zip(&mut pages) {
            if base < start || (base - start) as usize % PAGE != 0 {
                shared |= base >= start && ((base - start) as usize) < pages.len() * PAGE;
                continue;
            }
            for (page, bytes) in pages.iter_mut().skip((base - start) as usize / PAGE).zip(vram[bank].chunks_exact(PAGE)) {
                shared |= !std::ptr::eq(*page, &NO_PAGE);
                *page = bytes.try_into().expect("page");
            }
        }
    }
    let mut merged = [Vec::new(), Vec::new()];
    if shared {
        for ((start, size), bytes) in [bg, obj].into_iter().zip(sizes).zip(&mut merged) {
            bytes.resize(size, 0u8);
            for bank in 0..9 {
                let cnt = io[if bank < 7 { 0x240 + bank } else { 0x248 + bank - 7 }];
                let Some(base) = (cnt & 0x80 != 0).then(|| crate::ds_mem::vram_place(bank, cnt & 7, (cnt >> 3) & 3)).flatten() else {
                    continue;
                };
                if base < start || base as u64 >= start as u64 + size as u64 {
                    continue;
                }
                for (to, from) in bytes[(base - start) as usize..].iter_mut().zip(vram[bank].iter()) {
                    *to |= *from;
                }
            }
        }
        for (pages, bytes) in pages.iter_mut().zip(&merged) {
            *pages = bytes.chunks_exact(PAGE).map(|page| page.try_into().expect("page")).collect();
        }
    }
    let [bg_pages, obj_pages] = pages;
    let pages = VramPages { bg: bg_pages, obj: obj_pages, bg_base: bg, obj_base: obj };
    let read = |a: u32| pages.read(a);
    f(&Engine2d {
        regs: &regs,
        vram: &read,
        pages: Some(&pages),
        bg_base: bg,
        obj_base: obj,
        pal: &pal,
        oam: &oam,
        layer3d,
        ext_bg: Some(&ext_bg),
        ext_obj: Some(&ext_obj),
    })
}

/// Extended palettes are GPU mappings, not CPU BG/OBJ VRAM windows.
fn extended_palettes(io: &[u8], vram: &[crate::ds_mem::Bank], engine: usize) -> (Vec<u8>, Vec<u8>) {
    let mut bg = vec![0; 0x8000];
    let mut obj = vec![0; 0x2000];
    for (bank, reg) in [
        0x240, 0x241, 0x242, 0x243, 0x244, 0x245, 0x246, 0x248, 0x249,
    ]
    .into_iter()
    .enumerate()
    {
        let control = io[reg];
        if control & 0x80 == 0 {
            continue;
        }
        let mapping = match (engine, bank, control & 7) {
            (0, 4, 4) | (1, 7, 2) => Some((false, 0, 0x8000)),
            (0, 5 | 6, 4) => Some((false, ((control as usize >> 3) & 1) * 0x4000, 0x4000)),
            (0, 5 | 6, 5) | (1, 8, 3) => Some((true, 0, 0x2000)),
            _ => None,
        };
        if let Some((is_obj, offset, size)) = mapping {
            let target = if is_obj { &mut obj } else { &mut bg };
            for (to, from) in target[offset..offset + size]
                .iter_mut()
                .zip(&vram[bank][..size])
            {
                *to |= *from;
            }
        }
    }
    (bg, obj)
}

/// Binary PPM (P6) of a packed-RGBA frame.
pub fn to_ppm(frame: &[u32]) -> Vec<u8> {
    let mut out = format!(
        "P6
{W} {H}
255
"
    )
    .into_bytes();
    for &p in frame {
        out.extend_from_slice(&[(p >> 24) as u8, (p >> 16) as u8, (p >> 8) as u8]);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The engines' view of VRAM is the banks' own bytes at the addresses VRAMCNT gives them, ORed where two
    /// banks share an address.
    #[test]
    fn engine_memory_follows_the_bank_mappings() {
        let banks: Vec<crate::ds_mem::Bank> =
            crate::ds_mem::VRAM_BANK_SIZE.iter().enumerate().map(|(k, &n)| (0..n).map(|i| (i * 7 + k * 31 + i / 253) as u8 | 1 << (k % 8)).collect()).collect();
        // VRAMCNT A..I: plain mappings; banks sharing an address; banks off and elsewhere.
        for cnts in [
            [0x81, 0x89, 0x82, 0x84, 0x81, 0x82, 0x8a, 0x81, 0x82],
            [0x81, 0x81, 0x82, 0x82, 0x81, 0x81, 0x89, 0x81, 0x81],
            [0x83, 0x00, 0x91, 0x99, 0x82, 0x91, 0x99, 0x82, 0x83],
        ] {
            let mut io = vec![0u8; 0x1070];
            io[0x240..0x247].copy_from_slice(&cnts[..7]);
            io[0x248..0x24a].copy_from_slice(&cnts[7..]);
            let expected = |a: u32| {
                (0..9).fold(0u8, |byte, bank| match crate::ds_mem::vram_place(bank, cnts[bank] & 7, (cnts[bank] >> 3) & 3) {
                    Some(base) if cnts[bank] & 0x80 != 0 && a >= base && ((a - base) as usize) < banks[bank].len() => byte | banks[bank][(a - base) as usize],
                    _ => byte,
                })
            };
            for (engine, ranges) in [(0, [0x0600_0000..0x0608_0000u32, 0x0640_0000..0x0644_0000]), (1, [0x0620_0000..0x0622_0000, 0x0660_0000..0x0662_0000])] {
                with_engine(&io, &[0; 0x800], &[0; 0x800], &banks, engine, None, |e| {
                    for a in ranges.iter().cloned().flatten() {
                        assert_eq!((e.vram)(a), expected(a), "engine {engine} {a:08x} {cnts:02x?}");
                    }
                    for a in [0x05ff_ffff, ranges[0].end, ranges[1].start - 1, ranges[1].end, 0x06ff_ffff] {
                        assert_eq!((e.vram)(a), 0, "outside: {a:08x}");
                    }
                });
            }
        }
    }
    use std::collections::HashMap;

    #[test]
    fn mode5_affine_minimap_uses_transforms_flips_and_extended_palette() {
        use crate::rt::Mem;
        let mut hw = crate::ds_mem::Bus::new();
        hw.w8(0x0400_0242, 0x84);
        hw.w8(0x0400_0248, 0x82);
        hw.w32(0x0400_1000, (1 << 30) | (1 << 16) | 0x400 | 5);
        hw.w16(0x0400_100c, 0x0104); // BG2: extended tiles, chars 0x4000, map 0x800
        hw.w16(0x0400_1020, 256);
        hw.w16(0x0400_1026, 256);
        hw.w16(0x0620_0800, 0x5401); // palette 5, horizontal flip, tile 1
        hw.w8(0x0620_4047, 3);
        let offset = 2 * 0x2000 + 5 * 0x200 + 3 * 2;
        hw.vram[7][offset..offset + 2].copy_from_slice(&0x001fu16.to_le_bytes());
        assert_eq!(render_bus(&mut hw, 1)[0], 0xff0000ff);
        hw.w32(0x0400_1028, 0x0fff_ff00); // -1 pixel reference: transparent without wrap
        assert_eq!(render_bus(&mut hw, 1)[0], 0x000000ff);
        assert_eq!(render_bus(&mut hw, 1)[1], 0xff0000ff);
    }

    #[test]
    fn mode5_direct_bitmap_obeys_pixel_alpha() {
        use crate::rt::Mem;
        let mut hw = crate::ds_mem::Bus::new();
        hw.w8(0x0400_0242, 0x84);
        hw.w32(0x0400_1000, (1 << 16) | 0x800 | 5);
        hw.w16(0x0400_100e, 0x0084); // BG3 direct-colour bitmap
        hw.w16(0x0400_1030, 256);
        hw.w16(0x0400_1036, 256);
        hw.w16(0x0620_0000, 0x801f);
        hw.w16(0x0620_0002, 0x001f);
        hw.w16(0x0500_0400, 0x03e0);
        let image = render_bus(&mut hw, 1);
        assert_eq!(image[0], 0xff0000ff);
        assert_eq!(
            image[1], 0x00ff00ff,
            "transparent bitmap pixel exposes backdrop"
        );
    }

    #[test]
    fn sub_engine_uses_extended_palette_bank_and_selected_bg_slot() {
        use crate::rt::Mem;
        let mut hw = crate::ds_mem::Bus::new();
        hw.w8(0x0400_0242, 0x84); // C: sub BG data
        hw.w8(0x0400_0248, 0x82); // H: sub extended BG palette
        hw.w32(0x0400_1000, (1 << 30) | (1 << 16) | 0x100);
        hw.w16(0x0400_1008, 0x2180); // slot 2, 8bpp, screen base 1
        hw.w8(0x0620_0000, 3);
        hw.w16(0x0620_0800, 0x5000); // tile 0, extended palette 5
        let offset = 2 * 0x2000 + 5 * 0x200 + 3 * 2;
        hw.vram[7][offset..offset + 2].copy_from_slice(&0x03e0u16.to_le_bytes());
        assert_eq!(render_bus(&mut hw, 1)[0], 0x00ff00ff);
        hw.w8(0x0400_0248, 0); // bank disabled: no accidental normal-palette fallback
        assert_eq!(render_bus(&mut hw, 1)[0], 0x000000ff);
    }

    #[test]
    fn master_brightness_and_forced_blank_apply_to_the_output() {
        use crate::rt::Mem;
        let mut hw = crate::ds_mem::Bus::new();
        hw.w32(0x0400_0000, 1 << 16);
        hw.w16(0x0500_0000, 31);
        hw.w16(0x0400_006c, 0x8010);
        assert!(render_bus(&mut hw, 0).iter().all(|p| *p == 0x000000ff));
        hw.w16(0x0400_006c, 0x401f); // clamp coefficient to 16
        assert!(render_bus(&mut hw, 0).iter().all(|p| *p == 0xffffffff));
        hw.w16(0x0400_006c, 0);
        hw.w32(0x0400_0000, (1 << 16) | 0x80);
        assert!(render_bus(&mut hw, 0).iter().all(|p| *p == 0xffffffff));
    }

    fn regs(dispcnt: u32) -> Vec<u8> {
        let mut r = vec![0u8; 0x70];
        r[0..4].copy_from_slice(&dispcnt.to_le_bytes());
        r
    }
    fn set16(r: &mut [u8], off: usize, v: u16) {
        r[off..off + 2].copy_from_slice(&v.to_le_bytes());
    }

    /// `render_split` + `Split::compose` must equal `render` for any registers, sprites and 3D layer: random
    /// blend modes, coefficients, windows, master brightness, layer priorities and 3D pixels (none, opaque,
    /// translucent), with garbage VRAM and OAM so every layer shows something.
    #[test]
    fn split_then_compose_equals_render_for_random_screens() {
        let mut seed = 0x2545_f491_4f6c_dd1du64;
        let mut next = move || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed
        };
        let vram_seed = next();
        let read = move |a: u32| ((a as u64).wrapping_mul(0x9e37_79b9_7f4a_7c15) ^ vram_seed).rotate_left(a & 31) as u8;
        for case in 0..60 {
            let mut r = vec![0u8; 0x70];
            for b in r.iter_mut() {
                *b = next() as u8;
            }
            let set = |r: &mut Vec<u8>, off: usize, v: u32| r[off..off + 2].copy_from_slice(&(v as u16).to_le_bytes());
            let dispcnt = (1 << 16) | 8 | (next() as u32 & 0xff00) | 0x100; // graphics mode, BG0 = 3D, BG0 on
            r[..4].copy_from_slice(&(dispcnt & !0x87).to_le_bytes()); // mode 0 text BGs, no forced blank
            set(&mut r, 0x6c, match case % 4 { 0 => 0, 1 => 0x4000 | 9, 2 => 0x8000 | 16, _ => next() as u32 });
            let pal: Vec<u8> = (0..1024).map(|_| next() as u8).collect();
            let oam: Vec<u8> = (0..1024).map(|_| next() as u8).collect();
            let layer: Vec<u32> = (0..W * H)
                .map(|_| {
                    let v = next();
                    let rgb = (v as u32) & 0xffff_ff00;
                    match v >> 62 {
                        0 => 0,
                        1 => rgb | 255,
                        _ => rgb | ((v >> 40) as u32 % 254 + 1),
                    }
                })
                .collect();
            let engine = |layer3d| Engine2d {
                regs: &r,
                vram: &read,
                pages: None,
                bg_base: 0x0600_0000,
                obj_base: 0x0640_0000,
                pal: &pal,
                oam: &oam,
                layer3d,
                ext_bg: None,
                ext_obj: None,
            };
            let want = engine(Some(&layer)).render();
            let got = engine(None).render_split().compose(Some(&layer));
            let bad = want.iter().zip(&got).position(|(a, b)| a != b);
            assert!(bad.is_none(), "case {case}: pixel {bad:?} differs ({:08x} vs {:08x})", want[bad.unwrap()], got[bad.unwrap()]);
        }
    }

    fn pal_with(entries: &[(usize, u16)]) -> Vec<u8> {
        let mut p = vec![0u8; 1024];
        for &(i, c) in entries {
            p[i * 2..i * 2 + 2].copy_from_slice(&c.to_le_bytes());
        }
        p
    }

    #[test]
    fn text_bg_tile_flip_and_scroll() {
        // BG0 on, mode 0, screen block 0, char block 0 (char base 0, screen base 0 from BGCNT)
        let mut r = regs(1 << 16 | 0x100);
        set16(&mut r, 8, (1 << 8) | 0); // screen base 1 (0x800), char base 0, 16-colour
        let mut vram: HashMap<u32, u8> = HashMap::new();
        // tile 1: pixel (0,0) = index 3 (low nibble of first byte)
        vram.insert(32, 0x03);
        // map entry (0,0) = tile 1, palette 2; entry (1,0) = tile 1 with hflip
        vram.insert(0x800, 1);
        vram.insert(0x801, 0x20);
        vram.insert(0x802, 1);
        vram.insert(0x803, 0x24);
        let pal = pal_with(&[(0, 0x001F), (2 * 16 + 3, 0x7C00)]);
        let read = |a: u32| *vram.get(&(a - 0x0600_0000)).unwrap_or(&0);
        let e = Engine2d {
            regs: &r,
            vram: &read,
            pages: None,
            bg_base: 0x0600_0000,
            obj_base: 0x0640_0000,
            pal: &pal,
            oam: &[0; 1024],
            layer3d: None,
            ext_bg: None,
            ext_obj: None,
        };
        let img = e.render();
        assert_eq!(img[0], 0x0000_FFFF, "blue tile pixel"); // 0x7C00 = blue
        assert_eq!(img[1], 0xFF00_00FF, "transparent shows backdrop (red)");
        assert_eq!(
            img[8 + 7],
            0x0000_FFFF,
            "hflipped tile: pixel lands at x=7 of tile 1"
        );
        // scroll right by 8: tile 1's pixel moves to x=0
        let mut r2 = r.clone();
        set16(&mut r2, 0x10, 8);
        let e2 = Engine2d {
            regs: &r2,
            vram: &read,
            pages: None,
            bg_base: 0x0600_0000,
            obj_base: 0x0640_0000,
            pal: &pal,
            oam: &[0; 1024],
            layer3d: None,
            ext_bg: None,
            ext_obj: None,
        };
        assert_eq!(e2.render()[7], 0x0000_FFFF);
    }

    /// A scanline of a text background made at once is, pixel for pixel, what the per-pixel lookup gives: every map
    /// size, both colour depths, flips, palettes (extended ones too) and scroll positions that wrap the map.
    #[test]
    fn a_text_background_line_equals_its_pixels() {
        // arbitrary but fixed memory: map entries with flips and palettes, tile data, colours
        let read = |a: u32| (a.wrapping_mul(0x9E37_79B1) >> 13) as u8 ^ (a >> 3) as u8;
        let pal: Vec<u8> = (0..1024u32).map(|i| (i * 37 + 11) as u8).collect();
        let ext: Vec<u8> = (0..0x8000u32).map(|i| (i * 29 + i / 7) as u8).collect();
        for (bg, size, eight_bit, extended) in [(0, 0, false, false), (1, 1, true, false), (2, 2, false, false), (3, 3, true, true), (0, 3, true, true), (1, 2, true, true)] {
            for (hofs, vofs) in [(0u32, 0u32), (3, 5), (250, 190), (509, 511), (263, 77)] {
                let mut r = regs(1 << 16 | 0x0f00 | (extended as u32) << 30 | 2 << 24 | 1 << 27);
                set16(&mut r, 8 + 2 * bg, (size << 14 | (eight_bit as u32) << 7 | 0x2000 | 3 << 8 | 1 << 2) as u16);
                set16(&mut r, 0x10 + 4 * bg, hofs as u16);
                set16(&mut r, 0x12 + 4 * bg, vofs as u16);
                let e = Engine2d {
                    regs: &r, vram: &read, pages: None, bg_base: 0x0600_0000, obj_base: 0x0640_0000, pal: &pal, oam: &[0; 1024],
                    layer3d: None, ext_bg: Some(&ext), ext_obj: None,
                };
                assert!(e.is_text(bg));
                let mut seen = [false; 2];
                for y in 0..H {
                    let mut line = [None; W];
                    e.bg_line(bg, y, &mut line, &e.colors());
                    for x in 0..W {
                        assert_eq!(line[x], e.bg_pixel(bg, x, y), "bg {bg} size {size} at ({x}, {y}), scroll ({hofs}, {vofs})");
                        seen[line[x].is_some() as usize] = true;
                    }
                }
                assert_eq!(seen, [true, true], "transparent and drawn pixels both occur");
            }
        }
    }

    #[test]
    fn windows_and_blend_targets_control_composition() {
        let mut r = regs((1 << 16) | 0x0300 | 0x2000);
        set16(&mut r, 8, 0x100); // BG0 red, priority 0
        set16(&mut r, 10, 0x201); // BG1 blue, priority 1
        set16(&mut r, 0x40, 0x0008);
        set16(&mut r, 0x44, 0x0008);
        set16(&mut r, 0x48, 0x23); // inside: both BGs and effects
        set16(&mut r, 0x4a, 0x02); // outside: BG1 only, effects disabled
        set16(&mut r, 0x50, 0x0241); // BG0 over BG1
        set16(&mut r, 0x52, 0x0808);
        let read = |a: u32| match a.checked_sub(0x0600_0000) {
            Some(0..=31) => 0x11,
            Some(32..=63) => 0x22,
            Some(0x1000..=0x17ff) => {
                if a & 1 == 0 {
                    1
                } else {
                    0
                }
            }
            _ => 0,
        };
        let pal = pal_with(&[(1, 0x001f), (2, 0x7c00)]);
        let draw = |r: &[u8]| {
            Engine2d {
                regs: r,
                vram: &read,
                pages: None,
                bg_base: 0x0600_0000,
                obj_base: 0x0640_0000,
                pal: &pal,
                oam: &[0; 1024],
                layer3d: None,
                ext_bg: None,
                ext_obj: None,
            }
            .render()
        };
        let image = draw(&r);
        assert_eq!(image[0], 0x7f007fff, "red/blue blend inside the window");
        assert_eq!(image[8], 0x0000ffff, "BG0 is masked outside the window");
        set16(&mut r, 0x50, 0x00c1); // darken BG0
        set16(&mut r, 0x54, 8);
        assert_eq!(draw(&r)[0], 0x800000ff);
        set16(&mut r, 0x40, 0xf808); // wrapped horizontal window
        assert_eq!(draw(&r)[255], 0x800000ff);
    }

    #[test]
    fn affine_objects_keep_their_center_and_obey_object_priority() {
        let r = regs((1 << 16) | 0x1010);
        let mut oam = vec![0; 1024];
        for i in 0..128 {
            set16(&mut oam, i * 8, 0x200);
        }
        set16(&mut oam, 0, 20 | 0x100);
        set16(&mut oam, 2, 20);
        set16(&mut oam, 4, 2 << 10); // red affine object, priority 2
        set16(&mut oam, 6, 256);
        set16(&mut oam, 30, 256); // identity, matrix 0
        set16(&mut oam, 8, 20);
        set16(&mut oam, 10, 20);
        set16(&mut oam, 12, 1); // green regular object, priority 0, later in OAM
        let read = |a: u32| match a.checked_sub(0x0640_0000) {
            Some(0..=31) => 0x11,
            Some(32..=63) => 0x22,
            _ => 0,
        };
        let pal = pal_with(&[(257, 0x001f), (258, 0x03e0)]);
        let draw = |oam: &[u8]| {
            Engine2d {
                regs: &r,
                vram: &read,
                pages: None,
                bg_base: 0x0600_0000,
                obj_base: 0x0640_0000,
                pal: &pal,
                oam,
                layer3d: None,
                ext_bg: None,
                ext_obj: None,
            }
            .render()
        };
        assert_eq!(
            draw(&oam)[20 * W + 20],
            0x00ff00ff,
            "later object with higher priority wins"
        );
        set16(&mut oam, 12, 1 | (2 << 10));
        assert_eq!(
            draw(&oam)[20 * W + 20],
            0xff0000ff,
            "OAM order breaks equal-priority ties"
        );
        set16(&mut oam, 8, 0x200);
        set16(&mut oam, 0, 20 | 0x300); // double bounding area, texture stays centered
        let image = draw(&oam);
        assert_eq!(image[20 * W + 20], 0x000000ff);
        assert_eq!(image[24 * W + 24], 0xff0000ff);
        assert_eq!(image[31 * W + 31], 0xff0000ff);
        assert_eq!(image[32 * W + 32], 0x000000ff);
    }

    #[test]
    fn bitmap_object_uses_direct_color_alpha_and_bitmap_mapping() {
        let r = regs((1 << 16) | 0x1040); // bitmap 1D, 128-byte tile steps
        let mut oam = vec![0; 1024];
        for i in 0..128 {
            set16(&mut oam, i * 8, 0x200);
        }
        set16(&mut oam, 0, 0x0c00);
        set16(&mut oam, 4, 0xf001);
        let read = |a: u32| match a.checked_sub(0x0640_0080) {
            Some(0) => 0x1f,
            Some(1) => 0x80,
            Some(2) => 0x1f,
            _ => 0,
        };
        let pal = pal_with(&[(0, 0x03e0)]);
        let image = Engine2d {
            regs: &r,
            vram: &read,
            pages: None,
            bg_base: 0x0600_0000,
            obj_base: 0x0640_0000,
            pal: &pal,
            oam: &oam,
            layer3d: None,
            ext_bg: None,
            ext_obj: None,
        }
        .render();
        assert_eq!(image[0], 0xff0000ff);
        assert_eq!(
            image[1], 0x00ff00ff,
            "direct-color bit15 controls transparency"
        );
    }

    #[test]
    fn sprite_above_background_at_equal_priority() {
        let mut r = regs(1 << 16 | 0x100 | 0x1000 | 0x10); // BG0 + OBJ, 1D mapping
        set16(&mut r, 8, 1 << 8); // screen map at 0x800 (all entries = tile 0)
        let mut vram: HashMap<u32, u8> = HashMap::new();
        vram.insert(0, 0x11); // BG tile 0 all index 1 at row 0
        vram.insert(0x400000, 0x22); // obj tile 0, pixel(0,0)/(1,0) index 2
        for i in 0..4 {
            vram.insert(i, 0x11);
        }
        let mut oam = vec![0u8; 1024];
        oam[0..2].copy_from_slice(&0u16.to_le_bytes()); // y=0, normal, square
        oam[2..4].copy_from_slice(&0u16.to_le_bytes()); // x=0, size 8x8
        oam[4..6].copy_from_slice(&0u16.to_le_bytes()); // tile 0, prio 0, pal 0
        for i in 1..128 {
            oam[i * 8] = 160; // park the rest off-screen at y=160 (width irrelevant) ... and hide
            oam[i * 8 + 1] = 0x02; // hidden
        }
        let pal = pal_with(&[(1, 0x03E0), (256 + 2, 0x001F)]);
        let read = |a: u32| *vram.get(&(a - 0x0600_0000)).unwrap_or(&0);
        let e = Engine2d {
            regs: &r,
            vram: &read,
            pages: None,
            bg_base: 0x0600_0000,
            obj_base: 0x0640_0000,
            pal: &pal,
            oam: &oam,
            layer3d: None,
            ext_bg: None,
            ext_obj: None,
        };
        let img = e.render();
        assert_eq!(img[0], 0xFF00_00FF, "sprite (red) over BG (green)");
        assert_eq!(
            img[2], 0x00FF_00FF,
            "BG where the sprite pixel is transparent... index 0 of sprite -> BG visible"
        );
    }

    #[test]
    fn render_from_bus_and_ppm() {
        let mut hw = crate::ds_mem::Bus::new();
        hw.io[0] = 0;
        hw.io[2] = 1; // DISPCNT bits 16-17 = 1: normal display
        hw.palette[0] = 0x1F; // backdrop red
        let f = render_bus(&mut hw, 0);
        assert_eq!(f[0], 0xFF00_00FF);
        let ppm = to_ppm(&f);
        assert!(ppm.starts_with(
            b"P6
256 192
255
"
        ));
        assert_eq!(ppm.len(), 15 + W * H * 3);
        assert_eq!(&ppm[15..18], &[0xFF, 0, 0]);
    }

    #[test]
    fn display_off_is_white() {
        let r = regs(0);
        let read = |_a: u32| 0u8;
        let e = Engine2d {
            regs: &r,
            vram: &read,
            pages: None,
            bg_base: 0,
            obj_base: 0,
            pal: &[0; 1024],
            oam: &[0; 1024],
            layer3d: None,
            ext_bg: None,
            ext_obj: None,
        };
        assert!(e.render().iter().all(|&p| p == 0xFFFF_FFFF));
    }
}
