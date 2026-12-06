//! Live tuning window for the frosted-glass material (Cmd+,).
//!
//! Every field of [`FrostedGlass`] gets a labelled slider. Dragging a slider
//! updates the material immediately, so the history popover can be compared
//! against a reference screenshot without rebuilding.

use std::sync::Arc;

use winit::window::Window;

use crate::frosted::FrostedGlass;
use crate::render::Renderer;
use crate::{push_text, FontSet, RectInstance, TextInstance, Theme};

/// One tunable field: how to read it, write it and how to show it.
struct Row {
    label: &'static str,
    min: f32,
    max: f32,
    step: f32,
    decimals: usize,
    get: fn(&FrostedGlass) -> f32,
    set: fn(&mut FrostedGlass, f32),
}

const ROWS: &[Row] = &[
    Row {
        label: "模糊半径",
        min: 0.0,
        max: 80.0,
        step: 0.5,
        decimals: 1,
        get: |g| g.blur_radius,
        set: |g, v| g.blur_radius = v,
    },
    Row {
        label: "不透明度",
        min: 0.0,
        max: 1.0,
        step: 0.01,
        decimals: 2,
        get: |g| g.opacity,
        set: |g, v| g.opacity = v,
    },
    Row {
        label: "饱和度",
        min: 0.0,
        max: 2.0,
        step: 0.01,
        decimals: 2,
        get: |g| g.saturation,
        set: |g, v| g.saturation = v,
    },
    Row {
        label: "亮度",
        min: 0.5,
        max: 2.0,
        step: 0.01,
        decimals: 2,
        get: |g| g.brightness,
        set: |g, v| g.brightness = v,
    },
    Row {
        label: "对比度",
        min: 0.5,
        max: 2.0,
        step: 0.01,
        decimals: 2,
        get: |g| g.contrast,
        set: |g, v| g.contrast = v,
    },
    Row {
        label: "色调强度",
        min: 0.0,
        max: 1.0,
        step: 0.01,
        decimals: 2,
        get: |g| g.tint_opacity,
        set: |g, v| g.tint_opacity = v,
    },
    Row {
        label: "光晕强度",
        min: 0.0,
        max: 2.0,
        step: 0.01,
        decimals: 2,
        get: |g| g.glow,
        set: |g, v| g.glow = v,
    },
    Row {
        label: "圆角半径",
        min: 0.0,
        max: 30.0,
        step: 0.5,
        decimals: 1,
        get: |g| g.corner_radius,
        set: |g, v| g.corner_radius = v,
    },
    Row {
        label: "边框透明度",
        min: 0.0,
        max: 1.0,
        step: 0.01,
        decimals: 2,
        get: |g| g.border_opacity,
        set: |g, v| g.border_opacity = v,
    },
    Row {
        label: "边框宽度",
        min: 0.0,
        max: 4.0,
        step: 0.1,
        decimals: 1,
        get: |g| g.border_width,
        set: |g, v| g.border_width = v,
    },
    Row {
        label: "边缘高光",
        min: 0.0,
        max: 0.6,
        step: 0.01,
        decimals: 2,
        get: |g| g.highlight_opacity,
        set: |g, v| g.highlight_opacity = v,
    },
    Row {
        label: "外部阴影",
        min: 0.0,
        max: 0.6,
        step: 0.01,
        decimals: 2,
        get: |g| g.shadow_opacity,
        set: |g, v| g.shadow_opacity = v,
    },
];

const PAD: f32 = 16.0;
const TITLE_H: f32 = 46.0;
const ROW_H: f32 = 44.0;
const TRACK_H: f32 = 4.0;

pub struct SettingsWindow {
    pub window: Arc<Window>,
    pub renderer: Renderer,
    params: FrostedGlass,
    drag: Option<usize>,
    hover: Option<usize>,
    cursor: (f32, f32),
    tracks: Vec<[f32; 4]>,
    reset: [f32; 4],
    reset_hover: bool,
    status: Option<(String, std::time::Instant)>,
    /// Set when the material changed; the preview only repaints then.
    dirty: bool,
    /// While set, keep producing frames so the first paint lands after the
    /// window is actually mapped.
    pump_until: Option<std::time::Instant>,
}

impl SettingsWindow {
    pub fn new(window: Arc<Window>, renderer: Renderer, params: FrostedGlass) -> Self {
        Self {
            window,
            renderer,
            params,
            drag: None,
            hover: None,
            cursor: (0.0, 0.0),
            tracks: Vec::new(),
            reset: [0.0; 4],
            reset_hover: false,
            status: None,
            dirty: false,
            pump_until: None,
        }
    }

    /// Ask for frames for a short while after the window is shown.
    pub fn start_pump(&mut self, duration: std::time::Duration) {
        self.pump_until = Some(std::time::Instant::now() + duration);
    }

    pub fn wants_pump(&mut self) -> bool {
        match self.pump_until {
            Some(until) => {
                if std::time::Instant::now() >= until {
                    self.pump_until = None;
                    false
                } else {
                    true
                }
            }
            None => false,
        }
    }

    pub fn params(&self) -> FrostedGlass {
        self.params
    }

    /// Whether the material changed since the last call.
    pub fn take_dirty(&mut self) -> bool {
        std::mem::take(&mut self.dirty)
    }

    fn value_of(&self, index: usize) -> f32 {
        (ROWS[index].get)(&self.params)
    }

    fn set_value(&mut self, index: usize, value: f32) {
        let row = &ROWS[index];
        let clamped = value.clamp(row.min, row.max);
        let stepped = (clamped / row.step).round() * row.step;
        (row.set)(&mut self.params, stepped.clamp(row.min, row.max));
        self.dirty = true;
        self.window.request_redraw();
    }

    pub fn set_cursor(&mut self, x: f32, y: f32) {
        self.cursor = (x, y);
    }

    /// Pointer press at the current cursor position (logical pixels).
    pub fn press(&mut self) {
        let (x, y) = self.cursor;
        if point_in(self.reset, x, y) {
            self.params = FrostedGlass::default();
            self.dirty = true;
            let now = std::time::Instant::now();
            self.status = Some(("已恢复默认参数".to_string(), now));
            self.window.request_redraw();
            return;
        }
        for (index, track) in self.tracks.iter().enumerate() {
            if x >= track[0] - 6.0
                && x <= track[0] + track[2] + 6.0
                && y >= track[1] - 12.0
                && y <= track[1] + TRACK_H + 12.0
            {
                self.drag = Some(index);
                self.apply_track(index, x);
                return;
            }
        }
    }

    pub fn drag_to_cursor(&mut self) {
        let (x, _) = self.cursor;
        if let Some(index) = self.drag {
            self.apply_track(index, x);
        }
    }

    pub fn release(&mut self) {
        self.drag = None;
    }

    pub fn hover_at_cursor(&mut self) {
        let (x, y) = self.cursor;
        let hover = self.tracks.iter().position(|track| {
            x >= track[0] - 6.0
                && x <= track[0] + track[2] + 6.0
                && y >= track[1] - 12.0
                && y <= track[1] + TRACK_H + 12.0
        });
        let reset_hover = point_in(self.reset, x, y);
        if hover != self.hover || reset_hover != self.reset_hover {
            self.hover = hover;
            self.reset_hover = reset_hover;
            self.window.request_redraw();
        }
    }

    fn apply_track(&mut self, index: usize, x: f32) {
        let track = self.tracks[index];
        let t = ((x - track[0]) / track[2].max(1.0)).clamp(0.0, 1.0);
        let row = &ROWS[index];
        self.set_value(index, row.min + (row.max - row.min) * t);
    }

    pub fn draw(&mut self, font: &mut FontSet, theme: &Theme, scale: f32) {
        let size = self.window.inner_size();
        eprintln!(
            "[glass] draw size={}x{} scale={} renderer={}x{} visible={:?}",
            size.width,
            size.height,
            scale,
            self.renderer.width(),
            self.renderer.height(),
            self.window.is_visible()
        );
        if size.width == 0 || size.height == 0 {
            return;
        }
        let w = size.width as f32 / scale;
        let h = size.height as f32 / scale;
        let mut rects: Vec<RectInstance> = Vec::new();
        let mut texts: Vec<TextInstance> = Vec::new();
        let light = theme.window_bg[0] > 0.5;
        let ink = theme.sidebar_text;
        let dim = theme.hud_text;
        let accent = theme.palette[4];
        let s = scale;

        let track_x = PAD * s;
        let track_w = (w - PAD * 2.0) * s;

        // Title
        let title_px = (15.0 * s).round();
        push_text(
            font,
            &mut texts,
            0,
            "毛玻璃参数",
            (PAD * s).round(),
            ((PAD + 12.0) * s).round(),
            title_px,
            ink,
        );
        let hint_px = (11.0 * s).round();
        let hint = "拖动滑块实时预览 · Cmd+, 关闭";
        let hint_w = font.text_width(hint, hint_px);
        push_text(
            font,
            &mut texts,
            0,
            hint,
            (w * s - PAD * s - hint_w).round(),
            ((PAD + 12.0) * s).round(),
            hint_px,
            dim,
        );

        let mut tracks = Vec::with_capacity(ROWS.len());
        for (index, row) in ROWS.iter().enumerate() {
            let top = (TITLE_H + PAD + index as f32 * ROW_H) * s;
            let value = self.value_of(index);
            let track_y = top + 22.0 * s;

            let label_px = (12.5 * s).round();
            push_text(
                font,
                &mut texts,
                0,
                row.label,
                (PAD * s).round(),
                (top + 12.0 * s).round(),
                label_px,
                ink,
            );
            let value_text = format!("{value:.*}", row.decimals);
            let value_w = font.text_width(&value_text, label_px);
            push_text(
                font,
                &mut texts,
                0,
                &value_text,
                (w * s - PAD * s - value_w).round(),
                (top + 12.0 * s).round(),
                label_px,
                dim,
            );

            // Track
            rects.push(RectInstance {
                rect: [track_x, track_y.round(), track_w, TRACK_H * s],
                color: if light {
                    [0.0, 0.0, 0.0, 0.12]
                } else {
                    [1.0, 1.0, 1.0, 0.12]
                },
                params: [(TRACK_H * 0.5 * s), 0.0, 0.0, 0.0],
                border_color: [0.0; 4],
            });
            let t = ((value - row.min) / (row.max - row.min)).clamp(0.0, 1.0);
            let fill_w = track_w * t;
            if fill_w > 0.5 {
                rects.push(RectInstance {
                    rect: [track_x, track_y.round(), fill_w, TRACK_H * s],
                    color: [accent[0], accent[1], accent[2], 0.9],
                    params: [(TRACK_H * 0.5 * s), 0.0, 0.0, 0.0],
                    border_color: [0.0; 4],
                });
            }
            let handle_x = track_x + fill_w;
            let handle = 6.0 * s;
            let active = self.drag == Some(index) || self.hover == Some(index);
            rects.push(RectInstance {
                rect: [
                    handle_x - handle,
                    (track_y + TRACK_H * 0.5 * s) - handle,
                    handle * 2.0,
                    handle * 2.0,
                ],
                color: if active {
                    [1.0, 1.0, 1.0, 1.0]
                } else {
                    [0.92, 0.93, 0.95, 1.0]
                },
                params: [handle, 1.0 * s, 0.0, 0.0],
                border_color: [0.0, 0.0, 0.0, 0.18],
            });

            tracks.push([track_x, track_y, track_w, TRACK_H * s]);
        }

        // Reset button
        let button_y = (TITLE_H + PAD + ROWS.len() as f32 * ROW_H + 8.0) * s;
        let button_w = 120.0 * s;
        let button_h = 28.0 * s;
        let button = [PAD * s, button_y, button_w, button_h];
        rects.push(RectInstance {
            rect: button,
            color: if self.reset_hover {
                [1.0, 1.0, 1.0, if light { 0.16 } else { 0.14 }]
            } else {
                [1.0, 1.0, 1.0, if light { 0.10 } else { 0.08 }]
            },
            params: [6.0 * s, 1.0 * s, 0.0, 0.0],
            border_color: [1.0, 1.0, 1.0, 0.14],
        });
        let label_px = (12.0 * s).round();
        let label = "恢复默认";
        let label_w = font.text_width(label, label_px);
        push_text(
            font,
            &mut texts,
            0,
            label,
            (button[0] + (button[2] - label_w) * 0.5).round(),
            (button[1] + button[3] * 0.5 + 4.0 * s).round(),
            label_px,
            ink,
        );
        self.reset = button;
        self.tracks = tracks;

        if let Some((message, at)) = &self.status {
            if at.elapsed().as_secs_f32() < 2.5 {
                let px = (11.5 * s).round();
                let text_w = font.text_width(message, px);
                push_text(
                    font,
                    &mut texts,
                    0,
                    message,
                    (button[0] + button_w + 12.0 * s).round(),
                    (button[1] + button_h * 0.5 + 4.0 * s).round(),
                    px,
                    dim,
                );
                let _ = text_w;
                self.window.request_redraw();
            }
        }

        self.renderer.render(
            theme.sidebar_bg,
            &rects,
            &texts,
            &[],
            &[],
            &[],
            &[],
            crate::render::PostParams::default(),
        );
        let _ = h;
    }
}

fn point_in(rect: [f32; 4], x: f32, y: f32) -> bool {
    x >= rect[0] && x <= rect[0] + rect[2] && y >= rect[1] && y <= rect[1] + rect[3]
}
