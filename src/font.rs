//! Font loading, glyph rasterisation and the dynamic R8 glyph atlas.
//!
//! The terminal is a strict monospace grid, so we bypass full text shaping and
//! rasterise one glyph per cell with `swash`. Glyphs are packed into a single
//! 4096x4096 R8 atlas that the renderer uploads incrementally.

use std::collections::HashMap;
use std::ops::Deref;
use std::path::Path;

use memmap2::{Mmap, MmapOptions};
use swash::scale::{Render, ScaleContext, Source};
use swash::FontRef;

pub const ATLAS_SIZE: u32 = 4096;
pub const COPY_ALIGN: u32 = 256;

#[derive(Clone, Copy, Debug)]
pub struct Glyph {
    /// Normalised atlas rect (u0, v0, u1, v1).
    pub uv: [f32; 4],
    pub w: f32,
    pub h: f32,
    /// Offset from the cell origin to the bitmap's left edge.
    pub left: f32,
    /// Offset from the baseline up to the bitmap's top edge.
    pub top: f32,
}

impl Glyph {
    pub const EMPTY: Glyph = Glyph {
        uv: [0.0; 4],
        w: 0.0,
        h: 0.0,
        left: 0.0,
        top: 0.0,
    };
}

pub struct GlyphUpload {
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
    /// Rows padded to `COPY_ALIGN` bytes (wgpu's copy row alignment).
    pub data: Vec<u8>,
}

#[derive(Clone, Copy)]
struct StyleMetrics {
    ascent: f32,
    descent: f32,
    advance: f32,
}

/// Backing storage for a font: memory-mapped when possible so its pages stay
/// file-backed and reclaimable instead of being copied into the heap (CJK
/// fonts can be 18+ MB per weight).
enum FontData {
    Mapped(Mmap),
    Owned(Vec<u8>),
}

impl Deref for FontData {
    type Target = [u8];

    fn deref(&self) -> &[u8] {
        match self {
            FontData::Mapped(m) => m,
            FontData::Owned(v) => v,
        }
    }
}

pub struct FontSet {
    bytes: [FontData; 4],
    ctx: ScaleContext,
    glyphs: HashMap<(u8, u16, u16), Glyph>,
    metrics: HashMap<(u8, u16), StyleMetrics>,
    atlas: Atlas,
    /// Terminal face size in physical pixels.
    pub px: f32,
    pub cell_w: f32,
    pub cell_h: f32,
    pub baseline: f32,
    pub scale: f32,
    /// Base terminal font size in logical points.
    pub base_pt: f32,
}

impl FontSet {
    pub fn new(scale: f32) -> Self {
        let bytes = load_fonts();
        let mut set = Self {
            bytes,
            ctx: ScaleContext::new(),
            glyphs: HashMap::new(),
            metrics: HashMap::new(),
            atlas: Atlas::new(),
            px: 0.0,
            cell_w: 0.0,
            cell_h: 0.0,
            baseline: 0.0,
            scale,
            base_pt: 19.0,
        };
        set.set_scale(scale);
        set
    }

    pub fn set_scale(&mut self, scale: f32) {
        self.scale = scale;
        self.px = (self.base_pt * scale).round().clamp(8.0, 160.0);
        let m = self.style_metrics(0, self.px);
        self.cell_w = m.advance.round().max(1.0);
        let line = (self.px * 1.44).round();
        self.cell_h = line;
        let body = m.ascent + m.descent;
        self.baseline = ((line - body) * 0.5 + m.ascent).round();
    }

    fn style_metrics(&mut self, style: u8, px: f32) -> StyleMetrics {
        let px_u = px.round().clamp(4.0, 160.0) as u16;
        if let Some(m) = self.metrics.get(&(style, px_u)) {
            return *m;
        }
        let font = match FontRef::from_index(&self.bytes[style as usize], 0) {
            Some(f) => f,
            None => {
                return StyleMetrics {
                    ascent: px * 0.78,
                    descent: px * 0.22,
                    advance: px * 0.6,
                }
            }
        };
        let metrics = font.metrics(&[]).scale(px_u as f32);
        let gid = font.charmap().map('M');
        let advance = font
            .glyph_metrics(&[])
            .scale(px_u as f32)
            .advance_width(gid);
        let m = StyleMetrics {
            ascent: metrics.ascent,
            descent: metrics.descent.abs(),
            advance: if advance > 0.0 { advance } else { px * 0.6 },
        };
        self.metrics.insert((style, px_u), m);
        m
    }

    pub fn advance_at(&mut self, px: f32) -> f32 {
        self.style_metrics(0, px).advance
    }

    pub fn ascent_at(&mut self, px: f32) -> f32 {
        self.style_metrics(0, px).ascent
    }

    pub fn descent_at(&mut self, px: f32) -> f32 {
        self.style_metrics(0, px).descent
    }

    pub fn text_width(&mut self, text: &str, px: f32) -> f32 {
        let adv = self.advance_at(px);
        text.chars().count() as f32 * adv
    }

    /// Rasterise (or fetch) a glyph at `px` physical pixels.
    pub fn glyph(&mut self, style: u8, ch: char, px: f32) -> Option<Glyph> {
        let px = px.round().clamp(4.0, 160.0);
        let style = style.min(3);
        let font = FontRef::from_index(&self.bytes[style as usize], 0)?;
        let gid = font.charmap().map(ch);
        if gid == 0 {
            return None;
        }
        let key = (style, gid, px as u16);
        if let Some(g) = self.glyphs.get(&key) {
            return Some(*g);
        }

        let mut scaler = self.ctx.builder(font).size(px).hint(true).build();
        let render = Render::new(&[Source::Outline]);
        let image = match render.render(&mut scaler, gid) {
            Some(i) => i,
            None => {
                self.glyphs.insert(key, Glyph::EMPTY);
                return Some(Glyph::EMPTY);
            }
        };
        let w = image.placement.width;
        let h = image.placement.height;
        if w == 0 || h == 0 || image.data.is_empty() {
            self.glyphs.insert(key, Glyph::EMPTY);
            return Some(Glyph::EMPTY);
        }

        let packed = self.atlas.pack(w, h, &image.data)?;
        let g = Glyph {
            uv: packed.uv,
            w: w as f32,
            h: h as f32,
            left: image.placement.left as f32,
            top: image.placement.top as f32,
        };
        self.glyphs.insert(key, g);
        Some(g)
    }

    pub fn take_uploads(&mut self) -> Vec<GlyphUpload> {
        std::mem::take(&mut self.atlas.pending)
    }
}

struct Packed {
    uv: [f32; 4],
}

struct Atlas {
    x: u32,
    y: u32,
    row_h: u32,
    pending: Vec<GlyphUpload>,
    full: bool,
}

impl Atlas {
    fn new() -> Self {
        Self {
            x: 0,
            y: 0,
            row_h: 0,
            pending: Vec::new(),
            full: false,
        }
    }

    fn pack(&mut self, w: u32, h: u32, data: &[u8]) -> Option<Packed> {
        if self.full {
            return None;
        }
        if w + 1 > ATLAS_SIZE {
            return None;
        }
        if self.x + w + 1 > ATLAS_SIZE {
            self.x = 0;
            self.y += self.row_h + 1;
            self.row_h = 0;
        }
        if self.y + h + 1 > ATLAS_SIZE {
            self.full = true;
            eprintln!("glyph atlas exhausted; further glyphs will be skipped");
            return None;
        }
        let x = self.x;
        let y = self.y;
        self.x += w + 1;
        self.row_h = self.row_h.max(h);

        let stride = w.div_ceil(COPY_ALIGN) * COPY_ALIGN;
        let mut padded = vec![0u8; (stride * h) as usize];
        for row in 0..h {
            let src = (row * w) as usize;
            let dst = (row * stride) as usize;
            let n = w as usize;
            if src + n <= data.len() {
                padded[dst..dst + n].copy_from_slice(&data[src..src + n]);
            }
        }
        self.pending.push(GlyphUpload {
            x,
            y,
            width: w,
            height: h,
            data: padded,
        });

        let s = ATLAS_SIZE as f32;
        Some(Packed {
            uv: [
                x as f32 / s,
                y as f32 / s,
                (x + w) as f32 / s,
                (y + h) as f32 / s,
            ],
        })
    }
}

fn load_fonts() -> [FontData; 4] {
    let home = std::env::var("HOME")
        .or_else(|_| std::env::var("USERPROFILE"))
        .unwrap_or_default();
    let mut candidates: Vec<[String; 4]> = Vec::new();

    for dir in [
        format!("{home}/Library/Fonts"),
        format!("{home}/.local/share/fonts"),
        format!("{home}/.fonts"),
    ] {
        candidates.push([
            format!("{dir}/JetBrainsMapleMono-Medium.ttf"),
            format!("{dir}/JetBrainsMapleMono-SemiBold.ttf"),
            format!("{dir}/JetBrainsMapleMono-MediumItalic.ttf"),
            format!("{dir}/JetBrainsMapleMono-SemiBoldItalic.ttf"),
        ]);
    }
    candidates.push([
        "/usr/share/fonts/truetype/jetbrains-mono/JetBrainsMono-Regular.ttf".into(),
        "/usr/share/fonts/truetype/jetbrains-mono/JetBrainsMono-Bold.ttf".into(),
        "/usr/share/fonts/truetype/jetbrains-mono/JetBrainsMono-Italic.ttf".into(),
        "/usr/share/fonts/truetype/jetbrains-mono/JetBrainsMono-BoldItalic.ttf".into(),
    ]);
    candidates.push([
        "/usr/share/fonts/truetype/dejavu/DejaVuSansMono.ttf".into(),
        "/usr/share/fonts/truetype/dejavu/DejaVuSansMono-Bold.ttf".into(),
        "/usr/share/fonts/truetype/dejavu/DejaVuSansMono-Oblique.ttf".into(),
        "/usr/share/fonts/truetype/dejavu/DejaVuSansMono-BoldOblique.ttf".into(),
    ]);
    candidates.push([
        "C:/Windows/Fonts/CascadiaMono.ttf".into(),
        "C:/Windows/Fonts/CascadiaMono.ttf".into(),
        "C:/Windows/Fonts/CascadiaMono.ttf".into(),
        "C:/Windows/Fonts/CascadiaMono.ttf".into(),
    ]);
    candidates.push([
        "C:/Windows/Fonts/consola.ttf".into(),
        "C:/Windows/Fonts/consolab.ttf".into(),
        "C:/Windows/Fonts/consolai.ttf".into(),
        "C:/Windows/Fonts/consolaz.ttf".into(),
    ]);
    candidates.push([
        "/System/Library/Fonts/Menlo.ttc".into(),
        "/System/Library/Fonts/Menlo.ttc".into(),
        "/System/Library/Fonts/Menlo.ttc".into(),
        "/System/Library/Fonts/Menlo.ttc".into(),
    ]);

    for [regular, bold, italic, bold_italic] in candidates {
        if !Path::new(&regular).exists() {
            continue;
        }
        let load = |p: &str| -> FontData {
            let path = if Path::new(p).exists() {
                p
            } else {
                regular.as_str()
            };
            let Ok(file) = std::fs::File::open(path) else {
                return FontData::Owned(std::fs::read(&regular).unwrap());
            };
            // SAFETY: font files are read-only data for the lifetime of the
            // process; we never mutate them through this mapping.
            match unsafe { MmapOptions::new().map(&file) } {
                Ok(map) => FontData::Mapped(map),
                Err(_) => FontData::Owned(std::fs::read(path).unwrap()),
            }
        };
        return [
            load(&regular),
            load(&bold),
            load(&italic),
            load(&bold_italic),
        ];
    }
    panic!("no usable monospace font found");
}
