//! Font loading, glyph rasterisation and the dynamic R8 glyph atlas.
//!
//! The terminal is a strict monospace grid, so we bypass full text shaping and
//! rasterise one glyph per cell with `swash`. Glyphs are packed into a single
//! 4096x4096 R8 atlas that the renderer uploads incrementally.

use std::collections::HashMap;
use std::ops::Deref;
use std::path::Path;

use memmap2::{Mmap, MmapOptions};
use swash::scale::image::Content;
use swash::scale::{Render, ScaleContext, Source, StrikeWith};
use swash::FontRef;

pub const ATLAS_SIZE: u32 = 4096;
pub const COLOR_ATLAS_SIZE: u32 = 2048;
pub const COPY_ALIGN: u32 = 256;

/// Glyph font slots stored in `FontSet::bytes`.
const ICON_SLOT: usize = 4;
const UI_SLOT: usize = 5;
const UI_CJK_SLOT: usize = 6;
const UI_BOLD_SLOT: usize = 7;

struct LoadedFonts {
    bytes: Vec<FontData>,
    faces: Vec<usize>,
    emoji_slot: Option<usize>,
    symbols_slot: Option<usize>,
    fallback_slot: Option<usize>,
}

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
    /// True when the glyph lives in the colour (RGBA) atlas.
    pub color: bool,
}

impl Glyph {
    pub const EMPTY: Glyph = Glyph {
        uv: [0.0; 4],
        w: 0.0,
        h: 0.0,
        left: 0.0,
        top: 0.0,
        color: false,
    };
}

#[derive(Clone)]
pub struct GlyphUpload {
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
    /// Rows padded to `COPY_ALIGN` bytes (wgpu's copy row alignment).
    pub data: Vec<u8>,
}

#[derive(Clone)]
pub struct ColorUpload {
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
    /// RGBA rows padded to `COPY_ALIGN` bytes.
    pub data: Vec<u8>,
}

struct ColorAtlas {
    x: u32,
    y: u32,
    row_h: u32,
    pending: Vec<ColorUpload>,
    full: bool,
}

impl ColorAtlas {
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
        if w + 1 > COLOR_ATLAS_SIZE {
            return None;
        }
        if self.x + w + 1 > COLOR_ATLAS_SIZE {
            self.x = 0;
            self.y += self.row_h + 1;
            self.row_h = 0;
        }
        if self.y + h + 1 > COLOR_ATLAS_SIZE {
            self.full = true;
            eprintln!("colour glyph atlas exhausted; further emoji will be skipped");
            return None;
        }
        let x = self.x;
        let y = self.y;
        self.x += w + 1;
        self.row_h = self.row_h.max(h);

        let stride = (w * 4).div_ceil(COPY_ALIGN) * COPY_ALIGN;
        let mut padded = vec![0u8; (stride * h) as usize];
        for row in 0..h {
            let src = (row * w * 4) as usize;
            let dst = (row * stride) as usize;
            let n = (w * 4) as usize;
            if src + n <= data.len() {
                padded[dst..dst + n].copy_from_slice(&data[src..src + n]);
            }
        }
        self.pending.push(ColorUpload {
            x,
            y,
            width: w,
            height: h,
            data: padded,
        });

        let s = COLOR_ATLAS_SIZE as f32;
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
    Static(&'static [u8]),
}

impl Deref for FontData {
    type Target = [u8];

    fn deref(&self) -> &[u8] {
        match self {
            FontData::Mapped(m) => m,
            FontData::Owned(v) => v,
            FontData::Static(b) => b,
        }
    }
}

pub struct FontSet {
    bytes: Vec<FontData>,
    faces: Vec<usize>,
    ctx: ScaleContext,
    glyphs: HashMap<(u8, u16, u16), Glyph>,
    color_glyphs: HashMap<(u16, u16), Glyph>,
    metrics: HashMap<(u8, u16), StyleMetrics>,
    atlas: Atlas,
    color_atlas: ColorAtlas,
    images: HashMap<String, Glyph>,
    emoji_slot: Option<usize>,
    symbols_slot: Option<usize>,
    fallback_slot: Option<usize>,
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
        let LoadedFonts {
            bytes,
            faces,
            emoji_slot,
            symbols_slot,
            fallback_slot,
        } = load_fonts();
        let mut set = Self {
            bytes,
            faces,
            emoji_slot,
            symbols_slot,
            fallback_slot,
            ctx: ScaleContext::new(),
            glyphs: HashMap::new(),
            color_glyphs: HashMap::new(),
            metrics: HashMap::new(),
            atlas: Atlas::new(),
            color_atlas: ColorAtlas::new(),
            images: HashMap::new(),
            px: 0.0,
            cell_w: 0.0,
            cell_h: 0.0,
            baseline: 0.0,
            scale,
            base_pt: 16.0,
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
        let font = match self
            .bytes
            .get(style as usize)
            .and_then(|b| FontRef::from_index(b, 0))
        {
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

    pub fn ascent_at(&mut self, px: f32) -> f32 {
        self.style_metrics(0, px).ascent
    }

    pub fn descent_at(&mut self, px: f32) -> f32 {
        self.style_metrics(0, px).descent
    }

    pub fn text_width(&mut self, text: &str, px: f32) -> f32 {
        text.chars().map(|ch| self.ui_advance(ch, px)).sum()
    }

    /// Rasterise (or fetch) a glyph at `px` physical pixels.
    ///
    /// Resolution order: the requested weight of the primary face (JetBrains
    /// Maple Mono), then Symbols Nerd Font Mono, then SF Mono, then the CJK
    /// face (PingFang SC), and finally the colour emoji face.
    pub fn glyph(&mut self, style: u8, ch: char, px: f32) -> Option<Glyph> {
        let slot = style.min(self.bytes.len().saturating_sub(1) as u8) as usize;
        if let Some(g) = self.glyph_slot(slot, ch, px) {
            if g.w > 0.0 {
                return Some(g);
            }
        }
        if let Some(symbols) = self.symbols_slot {
            if let Some(g) = self.glyph_slot(symbols, ch, px) {
                if g.w > 0.0 {
                    return Some(g);
                }
            }
        }
        if let Some(fallback) = self.fallback_slot {
            if let Some(g) = self.glyph_slot(fallback, ch, px) {
                if g.w > 0.0 {
                    return Some(g);
                }
            }
        }
        if let Some(g) = self.glyph_slot(UI_CJK_SLOT, ch, px) {
            if g.w > 0.0 {
                return Some(g);
            }
        }
        self.emoji_glyph(ch, px)
    }

    fn glyph_slot(&mut self, slot: usize, ch: char, px: f32) -> Option<Glyph> {
        let px = px.round().clamp(4.0, 160.0);
        let face = self.faces.get(slot).copied().unwrap_or(0);
        let font = FontRef::from_index(self.bytes.get(slot)?, face)?;
        let gid = font.charmap().map(ch);
        if gid == 0 {
            return None;
        }
        let key = (slot as u8, gid, px as u16);
        if let Some(g) = self.glyphs.get(&key) {
            return Some(*g);
        }

        let mut builder = self.ctx.builder(font).size(px).hint(true);
        if slot == UI_SLOT && font.attributes().has_weight_variation() {
            // Match the weight of the PingFang Medium CJK companion.
            builder = builder.variations(&[("wght", 520.0_f32)]);
        } else if slot == UI_BOLD_SLOT && font.attributes().has_weight_variation() {
            builder = builder.variations(&[("wght", 680.0_f32)]);
        }

        let mut scaler = builder.build();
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
            color: false,
        };
        self.glyphs.insert(key, g);
        Some(g)
    }

    /// Decode a PNG and pack it into the RGBA atlas. Used for the agent
    /// provider marks shown on tabs and workspace cards.
    pub fn image_glyph(&mut self, name: &str, png: &[u8]) -> Option<Glyph> {
        if let Some(g) = self.images.get(name) {
            return if g.w > 0.0 { Some(*g) } else { None };
        }
        let (w, h, rgba) = decode_png(png)?;
        if w == 0 || h == 0 {
            return None;
        }
        let packed = self.color_atlas.pack(w, h, &rgba)?;
        let g = Glyph {
            uv: packed.uv,
            w: w as f32,
            h: h as f32,
            left: 0.0,
            top: h as f32,
            color: true,
        };
        self.images.insert(name.to_string(), g);
        Some(g)
    }

    /// Colour glyph (emoji) from the emoji face, rendered into the RGBA
    /// atlas. Returns `None` when no emoji font is available.
    pub fn emoji_glyph(&mut self, ch: char, px: f32) -> Option<Glyph> {
        let slot = self.emoji_slot?;
        let px = px.round().clamp(8.0, 160.0);
        let font = FontRef::from_index(self.bytes.get(slot)?, 0)?;
        let gid = font.charmap().map(ch);
        if gid == 0 {
            return None;
        }
        let key = (gid, px as u16);
        if let Some(g) = self.color_glyphs.get(&key) {
            return Some(*g);
        }

        let mut scaler = self.ctx.builder(font).size(px).build();
        let render = Render::new(&[
            Source::ColorBitmap(StrikeWith::BestFit),
            Source::Bitmap(StrikeWith::BestFit),
            Source::Outline,
        ]);
        let image = render.render(&mut scaler, gid)?;
        let w = image.placement.width;
        let h = image.placement.height;
        if w == 0 || h == 0 || image.data.is_empty() {
            self.color_glyphs.insert(key, Glyph::EMPTY);
            return Some(Glyph::EMPTY);
        }

        let rgba: Vec<u8> = match image.content {
            Content::Color => image.data,
            _ if image.data.len() == (w * h * 3) as usize => image
                .data
                .as_chunks::<3>()
                .0
                .iter()
                .flat_map(|p| [p[0], p[1], p[2], 255])
                .collect(),
            _ => image
                .data
                .iter()
                .take((w * h) as usize)
                .flat_map(|&a| [255u8, 255, 255, a])
                .collect(),
        };

        let packed = self.color_atlas.pack(w, h, &rgba)?;
        let g = Glyph {
            uv: packed.uv,
            w: w as f32,
            h: h as f32,
            left: image.placement.left as f32,
            top: image.placement.top as f32,
            color: true,
        };
        self.color_glyphs.insert(key, g);
        Some(g)
    }

    pub fn take_color_uploads(&mut self) -> Vec<ColorUpload> {
        std::mem::take(&mut self.color_atlas.pending)
    }

    /// Glyph from the system UI font, falling back to its CJK companion.
    pub fn ui_glyph(&mut self, ch: char, px: f32) -> Option<Glyph> {
        let px = px.round().clamp(4.0, 160.0);
        self.glyph_slot(UI_SLOT, ch, px)
            .or_else(|| self.glyph_slot(UI_CJK_SLOT, ch, px))
            .or_else(|| self.glyph_slot(0, ch, px))
    }

    /// Glyph from the bold UI face (falls back to CJK/regular).
    pub fn ui_bold_glyph(&mut self, ch: char, px: f32) -> Option<Glyph> {
        let px = px.round().clamp(4.0, 160.0);
        self.glyph_slot(UI_BOLD_SLOT, ch, px)
            .or_else(|| self.glyph_slot(UI_CJK_SLOT, ch, px))
            .or_else(|| self.glyph_slot(UI_SLOT, ch, px))
    }

    pub fn ui_bold_advance(&mut self, ch: char, px: f32) -> f32 {
        let px = px.round().clamp(4.0, 160.0);
        for slot in [UI_BOLD_SLOT, UI_CJK_SLOT, UI_SLOT] {
            let Some(bytes) = self.bytes.get(slot) else {
                continue;
            };
            let face = self.faces.get(slot).copied().unwrap_or(0);
            let Some(font) = FontRef::from_index(bytes, face) else {
                continue;
            };
            let gid = font.charmap().map(ch);
            if gid != 0 {
                let adv = font
                    .glyph_metrics(&[])
                    .scale(px)
                    .advance_width(gid)
                    .max(0.0);
                if adv > 0.0 {
                    return adv;
                }
            }
        }
        px * 0.5
    }

    pub fn text_width_bold(&mut self, text: &str, px: f32) -> f32 {
        text.chars().map(|ch| self.ui_bold_advance(ch, px)).sum()
    }

    pub fn icon(&mut self, ch: char, px: f32) -> Option<Glyph> {
        self.glyph_slot(ICON_SLOT, ch, px)
    }

    /// Advance width of one UI character (proportional system font).
    pub fn ui_advance(&mut self, ch: char, px: f32) -> f32 {
        let px = px.round().clamp(4.0, 160.0);
        for slot in [UI_SLOT, UI_CJK_SLOT, 0] {
            let Some(bytes) = self.bytes.get(slot) else {
                continue;
            };
            let face = self.faces.get(slot).copied().unwrap_or(0);
            let Some(font) = FontRef::from_index(bytes, face) else {
                continue;
            };
            let gid = font.charmap().map(ch);
            if gid != 0 {
                let adv = font
                    .glyph_metrics(&[])
                    .scale(px)
                    .advance_width(gid)
                    .max(0.0);
                if adv > 0.0 {
                    return adv;
                }
            }
        }
        px * 0.5
    }

    pub fn ui_ascent_at(&mut self, px: f32) -> f32 {
        self.style_metrics(UI_SLOT as u8, px).ascent
    }

    pub fn ui_descent_at(&mut self, px: f32) -> f32 {
        self.style_metrics(UI_SLOT as u8, px).descent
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

fn load_path(path: &str, fallback: &str) -> FontData {
    let path = if Path::new(path).exists() {
        path
    } else {
        fallback
    };
    let Ok(file) = std::fs::File::open(path) else {
        return FontData::Owned(std::fs::read(fallback).unwrap());
    };
    // SAFETY: font files are read-only data for the lifetime of the process;
    // we never mutate them through this mapping.
    match unsafe { MmapOptions::new().map(&file) } {
        Ok(map) => FontData::Mapped(map),
        Err(_) => FontData::Owned(std::fs::read(path).unwrap()),
    }
}

fn ui_font_path() -> Option<String> {
    let home = std::env::var("HOME")
        .or_else(|_| std::env::var("USERPROFILE"))
        .unwrap_or_default();
    let mut dirs = vec![
        format!("{home}/Library/Fonts"),
        format!("{home}/.local/share/fonts"),
        format!("{home}/.fonts"),
        "/Library/Fonts".to_string(),
    ];
    #[cfg(target_os = "macos")]
    dirs.push("/System/Library/Fonts".to_string());

    // Prefer JetBrains for UI text; the system UI font is only a fallback.
    for dir in &dirs {
        for name in [
            "JetBrainsMono-Medium.ttf",
            "JetBrainsMono-Regular.ttf",
            "JetBrainsMapleMono-Medium.ttf",
            "JetBrainsMapleMono-Regular.ttf",
        ] {
            let path = format!("{dir}/{name}");
            if Path::new(&path).exists() {
                return Some(path);
            }
        }
    }

    #[cfg(target_os = "macos")]
    {
        return Some("/System/Library/Fonts/SFNS.ttf".into());
    }
    #[cfg(target_os = "windows")]
    {
        return Some("C:/Windows/Fonts/segoeui.ttf".into());
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        for p in [
            "/usr/share/fonts/truetype/noto/NotoSans-Regular.ttf",
            "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf",
        ] {
            if Path::new(p).exists() {
                return Some(p.into());
            }
        }
    }
    #[allow(unreachable_code)]
    None
}

fn symbols_font(home: &str) -> Option<String> {
    for dir in [
        format!("{home}/Library/Fonts"),
        "/Library/Fonts".to_string(),
    ] {
        let path = format!("{dir}/SymbolsNerdFontMono-Regular.ttf");
        if Path::new(&path).exists() {
            return Some(path);
        }
    }
    None
}

fn fallback_mono_font() -> Option<String> {
    #[cfg(target_os = "macos")]
    {
        return Some("/System/Library/Fonts/SFNSMono.ttf".into());
    }
    #[cfg(target_os = "windows")]
    {
        return Some("C:/Windows/Fonts/consola.ttf".into());
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        for p in [
            "/usr/share/fonts/truetype/dejavu/DejaVuSansMono.ttf",
            "/usr/share/fonts/truetype/noto/NotoSansMono-Regular.ttf",
        ] {
            if Path::new(p).exists() {
                return Some(p.into());
            }
        }
    }
    #[allow(unreachable_code)]
    None
}

fn emoji_font() -> Option<String> {
    #[cfg(target_os = "macos")]
    {
        return Some("/System/Library/Fonts/Apple Color Emoji.ttc".into());
    }
    #[cfg(target_os = "windows")]
    {
        return Some("C:/Windows/Fonts/seguiemj.ttf".into());
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        for p in [
            "/usr/share/fonts/truetype/noto/NotoColorEmoji.ttf",
            "/usr/share/fonts/noto/NotoColorEmoji.ttf",
        ] {
            if Path::new(p).exists() {
                return Some(p.into());
            }
        }
    }
    #[allow(unreachable_code)]
    None
}

fn ui_bold_font_path() -> Option<String> {
    let home = std::env::var("HOME")
        .or_else(|_| std::env::var("USERPROFILE"))
        .unwrap_or_default();
    let dirs = [
        format!("{home}/Library/Fonts"),
        format!("{home}/.local/share/fonts"),
        format!("{home}/.fonts"),
        "/Library/Fonts".to_string(),
        "/System/Library/Fonts".to_string(),
    ];
    for dir in &dirs {
        for name in [
            "JetBrainsMono-SemiBold.ttf",
            "JetBrainsMono-Bold.ttf",
            "JetBrainsMapleMono-SemiBold.ttf",
            "JetBrainsMapleMono-Bold.ttf",
        ] {
            let path = format!("{dir}/{name}");
            if Path::new(&path).exists() {
                return Some(path);
            }
        }
    }
    None
}

fn ui_cjk_font() -> Option<(String, usize)> {
    #[cfg(target_os = "macos")]
    {
        // PingFang lives under AssetsV2/<asset id>/<hash>.asset/AssetData/.
        if let Ok(rd) = std::fs::read_dir("/System/Library/AssetsV2") {
            for entry in rd.flatten() {
                let name = entry.file_name().to_string_lossy().to_string();
                if !name.starts_with("com_apple_MobileAsset_Font") {
                    continue;
                }
                let base = entry.path();
                let direct = base.join("AssetData/PingFang.ttc");
                if direct.is_file() {
                    // Index 3 is PingFangSC-Regular in the system collection.
                    return Some((direct.to_string_lossy().into_owned(), 7));
                }
                if let Ok(inner) = std::fs::read_dir(&base) {
                    for sub in inner.flatten() {
                        let p = sub.path().join("AssetData/PingFang.ttc");
                        if p.is_file() {
                            return Some((p.to_string_lossy().into_owned(), 7));
                        }
                    }
                }
            }
        }
        for p in [
            "/System/Library/Fonts/STHeiti Medium.ttc",
            "/System/Library/Fonts/STHeiti Light.ttc",
            "/System/Library/Fonts/Hiragino Sans GB.ttc",
        ] {
            if Path::new(p).exists() {
                return Some((p.into(), 0));
            }
        }
    }
    None
}

fn decode_png(bytes: &[u8]) -> Option<(u32, u32, Vec<u8>)> {
    let mut decoder = png::Decoder::new(bytes);
    decoder.set_transformations(png::Transformations::EXPAND);
    let mut reader = decoder.read_info().ok()?;
    let mut buf = vec![0u8; reader.output_buffer_size()];
    let info = reader.next_frame(&mut buf).ok()?;
    let data = &buf[..info.buffer_size()];
    let rgba = match info.color_type {
        png::ColorType::Rgba => data.to_vec(),
        png::ColorType::Rgb => data
            .as_chunks::<3>()
            .0
            .iter()
            .flat_map(|p| [p[0], p[1], p[2], 255])
            .collect(),
        png::ColorType::Grayscale => data.iter().flat_map(|&v| [v, v, v, 255]).collect(),
        png::ColorType::GrayscaleAlpha => data
            .as_chunks::<2>()
            .0
            .iter()
            .flat_map(|p| [p[0], p[0], p[0], p[1]])
            .collect(),
        _ => return None,
    };
    Some((info.width, info.height, rgba))
}

fn load_fonts() -> LoadedFonts {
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
        let ui_fallback = &regular;
        let ui_bold = ui_bold_font_path()
            .filter(|p| Path::new(p).exists())
            .map(|p| load_path(&p, ui_fallback))
            .unwrap_or_else(|| load_path(ui_fallback, ui_fallback));
        let ui = ui_font_path()
            .filter(|p| Path::new(p).exists())
            .map(|p| load_path(&p, ui_fallback))
            .unwrap_or_else(|| load_path(ui_fallback, ui_fallback));
        let (ui_cjk_path, ui_cjk_face) = ui_cjk_font()
            .map(|(p, i)| (Some(p), i))
            .unwrap_or((None, 0));
        let ui_cjk = ui_cjk_path
            .clone()
            .map(|p| load_path(&p, ui_fallback))
            .unwrap_or_else(|| load_path(ui_fallback, ui_fallback));
        let mut bytes = vec![
            load(&regular),
            load(&bold),
            load(&italic),
            load(&bold_italic),
            // Lucide icon font (see assets/fonts/LUCIDE-LICENSE).
            FontData::Static(include_bytes!("../assets/fonts/lucide.ttf")),
            ui,
            ui_cjk,
            ui_bold,
        ];
        let mut faces = vec![0, 0, 0, 0, 0, 0, ui_cjk_face, 0];

        let mut push_extra = |path: String| -> Option<usize> {
            if !Path::new(&path).exists() {
                return None;
            }
            bytes.push(load_path(&path, &regular));
            faces.push(0);
            Some(bytes.len() - 1)
        };
        let emoji_slot = emoji_font().and_then(&mut push_extra);
        let symbols_slot = symbols_font(&home).and_then(&mut push_extra);
        let fallback_slot = fallback_mono_font().and_then(&mut push_extra);
        return LoadedFonts {
            bytes,
            faces,
            emoji_slot,
            symbols_slot,
            fallback_slot,
        };
    }
    panic!("no usable monospace font found");
}
