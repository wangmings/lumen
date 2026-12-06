//! Session history popover: header, transcript/checkpoint tabs and scrolling.

use std::time::Instant;

use winit::keyboard::{Key, NamedKey};

use crate::transcript::{LoadState, Role};
use crate::{
    agent_from_kind, clip_rects_rect, clip_texts_rect, draw_scroll_thumb, frosted::FrostedGlass,
    push_text, push_text_bold, scrollbar_alpha, scrollbar_grab, scrollbar_offset_for, FontSet,
    Icon, Layout, RectInstance, ScrollDrag, ScrollbarGeom, ScrollbarPaint, TextInstance, Theme,
    VaultRow, SCROLLBAR_HIDE_DELAY,
};

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Tab {
    Transcript,
    Checkpoints,
}

pub enum Action {
    None,
    Close,
}

struct RowLayout {
    role: Role,
    lines: Vec<String>,
    y: f32,
    height: f32,
    line_height: f32,
    px: f32,
    turn_index: usize,
}

pub struct Panel {
    pub row: VaultRow,
    pub request: u64,
    pub tab: Tab,
    pub load: LoadState,
    pub glass: FrostedGlass,
    pub scroll: f32,
    pub scroll_drag: Option<ScrollDrag>,
    pub last_scroll: Option<Instant>,
    pub scrollbar: Option<ScrollbarGeom>,
    pub close_hover: bool,
    pub tab_hover: Option<Tab>,
    pub checkpoint_hover: Option<usize>,
    pub rect: [f32; 4],
    anchor_y: Option<f32>,
    s: f32,
    rows: Vec<RowLayout>,
    content_height: f32,
    checkpoint_content_height: f32,
    layout_width: f32,
    needs_layout: bool,
    viewport_h: f32,
    scrollbar_hover: bool,
    checkpoint_rects: Vec<(usize, [f32; 4])>,
}

const TAB_H: f32 = 26.0;
const CONTENT_TOP: f32 = 94.0;
const ROLE_W: f32 = 58.0;
const PAD_X: f32 = 12.0;
const BODY_GAP: f32 = 10.0;

fn role_color(theme: &Theme, role: Role) -> [f32; 4] {
    match role {
        Role::User => theme.palette[4],
        Role::Assistant => theme.palette[2],
        Role::Tool => theme.palette[3],
        Role::System | Role::Event => theme.hud_text,
    }
}

fn panel_rect(layout: &Layout, anchor_y: Option<f32>) -> [f32; 4] {
    let s = layout.s;
    let margin = 14.0 * s;
    let min_y = layout.breadcrumb_h + crate::TAB_H * s + 6.0 * s;
    let w = (520.0 * s).min((layout.center_w - margin * 2.0).max(1.0));
    let h = (500.0 * s)
        .min((layout.h - min_y - margin).max(1.0))
        .max(1.0);
    let x = layout.center_x + layout.center_w - w - margin;
    let y = anchor_y
        .map(|anchor| anchor - 90.0 * s)
        .unwrap_or(min_y)
        .clamp(min_y, (layout.h - margin - h).max(min_y));
    [x.round(), y.round(), w, h]
}

fn contains(rect: [f32; 4], x: f32, y: f32) -> bool {
    x >= rect[0] && x <= rect[0] + rect[2] && y >= rect[1] && y <= rect[1] + rect[3]
}

fn fit_text(font: &mut FontSet, text: &str, px: f32, max_w: f32) -> String {
    if font.text_width(text, px) <= max_w {
        return text.to_string();
    }
    let mut out = String::new();
    for ch in text.chars() {
        let probe = format!("{out}{ch}…");
        if font.text_width(&probe, px) > max_w {
            break;
        }
        out.push(ch);
    }
    out.push('…');
    out
}

fn push_glyph(
    font: &mut FontSet,
    texts: &mut Vec<TextInstance>,
    ch: char,
    rect: [f32; 4],
    px: f32,
    color: [f32; 4],
) {
    if let Some(glyph) = font.icon(ch, px) {
        if glyph.w > 0.0 {
            let cx = rect[0] + rect[2] * 0.5;
            let cy = rect[1] + rect[3] * 0.5;
            texts.push(TextInstance {
                rect: [
                    (cx - glyph.w * 0.5).round(),
                    (cy - glyph.h * 0.5).round(),
                    glyph.w,
                    glyph.h,
                ],
                uv: glyph.uv,
                color,
            });
        }
    }
}

fn wrap_text(font: &mut FontSet, text: &str, px: f32, max_w: f32) -> Vec<String> {
    let max_w = max_w.max(24.0);
    let mut lines = Vec::new();
    for raw in text.replace('\t', "    ").split('\n') {
        let raw = raw.trim_end_matches('\r');
        if raw.is_empty() {
            lines.push(String::new());
            continue;
        }
        let mut line = String::new();
        let mut width = 0.0;
        for ch in raw.chars() {
            let advance = font.ui_advance(ch, px);
            if width + advance > max_w && !line.is_empty() {
                // Prefer breaking after whitespace; CJK can break anywhere.
                if let Some(index) = line.rfind(' ') {
                    let rest = line.split_off(index + 1);
                    lines.push(line.trim_end().to_string());
                    line = rest;
                    width = line.chars().map(|c| font.ui_advance(c, px)).sum();
                } else {
                    lines.push(std::mem::take(&mut line));
                    width = 0.0;
                }
            }
            if ch == ' ' && line.is_empty() {
                continue;
            }
            line.push(ch);
            width += advance;
        }
        if !line.is_empty() {
            lines.push(line);
        }
    }
    if lines.is_empty() {
        lines.push(String::new());
    }
    lines
}

impl Panel {
    pub fn new(row: VaultRow, request: u64, anchor_y: Option<f32>) -> Self {
        Self {
            row,
            request,
            anchor_y,
            tab: Tab::Transcript,
            load: LoadState::Loading,
            glass: FrostedGlass::default(),
            scroll: 0.0,
            scroll_drag: None,
            last_scroll: None,
            scrollbar: None,
            close_hover: false,
            tab_hover: None,
            checkpoint_hover: None,
            rect: [0.0; 4],
            s: 1.0,
            rows: Vec::new(),
            content_height: 0.0,
            checkpoint_content_height: 0.0,
            layout_width: 0.0,
            needs_layout: true,
            viewport_h: 1.0,
            scrollbar_hover: false,
            checkpoint_rects: Vec::new(),
        }
    }

    pub fn set_load(&mut self, load: LoadState) {
        self.load = load;
        self.scroll = 0.0;
        self.needs_layout = true;
    }

    pub fn contains_point(&self, x: f32, y: f32) -> bool {
        contains(self.rect, x, y)
    }

    fn close_rect(&self) -> [f32; 4] {
        let s = self.s;
        [
            self.rect[0] + self.rect[2] - 36.0 * s,
            self.rect[1] + 12.0 * s,
            22.0 * s,
            22.0 * s,
        ]
    }

    fn tab_rects(&self) -> [(Tab, [f32; 4]); 2] {
        let s = self.s;
        let bar = [
            self.rect[0] + 12.0 * s,
            self.rect[1] + 56.0 * s,
            self.rect[2] - 24.0 * s,
            TAB_H * s,
        ];
        let half = bar[2] * 0.5;
        [
            (Tab::Transcript, [bar[0], bar[1], half, bar[3]]),
            (Tab::Checkpoints, [bar[0] + half, bar[1], half, bar[3]]),
        ]
    }

    fn content_rect(&self) -> [f32; 4] {
        let s = self.s;
        let top = self.rect[1] + CONTENT_TOP * s;
        let bottom = self.rect[1] + self.rect[3] - 10.0 * s;
        [
            self.rect[0] + s,
            top,
            self.rect[2] - 2.0 * s,
            (bottom - top).max(1.0),
        ]
    }

    fn text_width(&self) -> f32 {
        let s = self.s;
        (self.content_rect()[2] - PAD_X * 2.0 * s - ROLE_W * s - BODY_GAP * s - 8.0 * s).max(40.0)
    }

    fn ensure_layout(&mut self, font: &mut FontSet, s: f32) {
        let width = self.text_width();
        if !self.needs_layout && (self.layout_width - width).abs() < 0.5 {
            return;
        }
        self.needs_layout = false;
        self.layout_width = width;
        self.rows.clear();
        self.content_height = 0.0;
        let LoadState::Ready(turns) = &self.load else {
            return;
        };
        let body_px = (12.5 * s).round();
        let small_px = (11.5 * s).round();
        let pad_y = 9.0 * s;
        for (turn_index, turn) in turns.iter().enumerate() {
            let px = if matches!(turn.role, Role::Tool | Role::System | Role::Event) {
                small_px
            } else {
                body_px
            };
            let line_height = (px + 6.0 * s).max(16.0 * s);
            let lines = wrap_text(font, &turn.text, px, width);
            let height = lines.len() as f32 * line_height + pad_y * 2.0;
            let y = self.content_height;
            self.content_height += height;
            self.rows.push(RowLayout {
                role: turn.role,
                lines,
                y,
                height,
                line_height,
                px,
                turn_index,
            });
        }
    }

    fn max_scroll(&self) -> f32 {
        let total = if self.tab == Tab::Transcript {
            self.content_height
        } else {
            self.checkpoint_content_height
        };
        (total - self.viewport_h).max(0.0)
    }

    fn clamp_scroll(&mut self) {
        self.scroll = self.scroll.clamp(0.0, self.max_scroll());
    }

    pub fn hover(&mut self, x: f32, y: f32) -> bool {
        let before = (
            self.close_hover,
            self.tab_hover,
            self.checkpoint_hover,
            self.scrollbar_hover,
        );
        self.close_hover = contains(self.close_rect(), x, y);
        self.tab_hover = self
            .tab_rects()
            .into_iter()
            .find(|(_, rect)| contains(*rect, x, y))
            .map(|(tab, _)| tab);
        self.checkpoint_hover = self
            .checkpoint_rects
            .iter()
            .find(|(_, rect)| contains(*rect, x, y))
            .map(|(turn, _)| *turn);
        self.scrollbar_hover = self.scrollbar.is_some_and(|geom| {
            scrollbar_grab(&geom, self.rect[0] + self.rect[2], x, y, self.s).is_some()
        });
        before
            != (
                self.close_hover,
                self.tab_hover,
                self.checkpoint_hover,
                self.scrollbar_hover,
            )
    }

    pub fn click(&mut self, x: f32, y: f32) -> Action {
        if !contains(self.rect, x, y) {
            return Action::Close;
        }
        if contains(self.close_rect(), x, y) {
            return Action::Close;
        }
        if let Some((tab, _)) = self
            .tab_rects()
            .into_iter()
            .find(|(_, rect)| contains(*rect, x, y))
        {
            if self.tab != tab {
                self.tab = tab;
                self.scroll = 0.0;
            }
            return Action::None;
        }
        if !self.begin_scrollbar_drag(x, y) && self.tab == Tab::Checkpoints {
            if let Some((turn, _)) = self
                .checkpoint_rects
                .iter()
                .find(|(_, rect)| contains(*rect, x, y))
            {
                self.tab = Tab::Transcript;
                if let Some(row) = self.rows.iter().find(|row| row.turn_index == *turn) {
                    self.scroll = row.y;
                }
            }
        }
        Action::None
    }

    pub fn begin_scrollbar_drag(&mut self, x: f32, y: f32) -> bool {
        let Some(geom) = self.scrollbar else {
            return false;
        };
        let right = self.rect[0] + self.rect[2];
        let Some((grab, on_thumb)) = scrollbar_grab(&geom, right, x, y, self.s) else {
            return false;
        };
        self.scroll_drag = Some(ScrollDrag { grab });
        self.last_scroll = Some(Instant::now());
        if !on_thumb {
            self.scroll = scrollbar_offset_for(&geom, y, grab);
        }
        true
    }

    pub fn drag_scroll(&mut self, y: f32) -> bool {
        let Some(drag) = self.scroll_drag else {
            return false;
        };
        let Some(geom) = self.scrollbar else {
            return false;
        };
        self.scroll = scrollbar_offset_for(&geom, y, drag.grab);
        self.last_scroll = Some(Instant::now());
        true
    }

    pub fn wheel(&mut self, delta: f32) -> bool {
        let step = 48.0 * self.s;
        self.scroll = (self.scroll - delta * step).clamp(0.0, self.max_scroll());
        self.last_scroll = Some(Instant::now());
        true
    }

    pub fn key(&mut self, key: &Key) -> bool {
        let page = (self.viewport_h * 0.85).max(40.0);
        let line = 40.0 * self.s;
        match key {
            Key::Named(NamedKey::ArrowUp) => self.scroll -= line,
            Key::Named(NamedKey::ArrowDown) => self.scroll += line,
            Key::Named(NamedKey::PageUp) => self.scroll -= page,
            Key::Named(NamedKey::PageDown) => self.scroll += page,
            Key::Named(NamedKey::Home) => self.scroll = 0.0,
            Key::Named(NamedKey::End) => self.scroll = self.max_scroll(),
            _ => {}
        }
        self.scroll = self.scroll.clamp(0.0, self.max_scroll());
        self.last_scroll = Some(Instant::now());
        true
    }

    pub fn draw(
        &mut self,
        font: &mut FontSet,
        theme: &Theme,
        layout: &Layout,
        rects: &mut Vec<RectInstance>,
        color_texts: &mut Vec<TextInstance>,
        texts: &mut Vec<TextInstance>,
    ) {
        let s = layout.s;
        self.s = s;
        self.rect = panel_rect(layout, self.anchor_y);
        let rect = self.rect;
        // The dark material sits between the menu surface and the window
        // background; measured against the reference popover it lands at
        // roughly #232426 over a black terminal.
        let tint = if theme.window_bg[0] < 0.5 {
            [
                theme.menu_bg[0] * 0.68 + theme.window_bg[0] * 0.32,
                theme.menu_bg[1] * 0.68 + theme.window_bg[1] * 0.32,
                theme.menu_bg[2] * 0.68 + theme.window_bg[2] * 0.32,
            ]
        } else {
            [theme.menu_bg[0], theme.menu_bg[1], theme.menu_bg[2]]
        };
        rects.push(RectInstance {
            rect,
            color: [tint[0], tint[1], tint[2], self.glass.opacity],
            // params.w marks this rect for the frosted-glass pass:
            // x = corner radius, y = border width, z = tint opacity.
            params: [
                self.glass.corner_radius * s,
                self.glass.border_width * s,
                self.glass.tint_opacity,
                1.0,
            ],
            border_color: [
                theme.menu_border[0],
                theme.menu_border[1],
                theme.menu_border[2],
                self.glass.border_opacity,
            ],
        });
        // Shadow rings are pushed after the surface so the renderer can treat
        // the first overlay rect as the glass layer.
        self.draw_shadow(rects);
        self.draw_arrow(theme, rects);

        self.draw_header(font, theme, rects, color_texts, texts);
        self.draw_tabs(font, theme, rects, texts);

        let content = self.content_rect();
        self.viewport_h = content[3];
        self.ensure_layout(font, s);
        self.clamp_scroll();
        match self.tab {
            Tab::Transcript => self.draw_transcript(font, theme, rects, texts),
            Tab::Checkpoints => self.draw_checkpoints(font, theme, rects, texts),
        }
        self.draw_resize_handle(theme, rects);
    }

    fn draw_header(
        &self,
        font: &mut FontSet,
        theme: &Theme,
        rects: &mut Vec<RectInstance>,
        color_texts: &mut Vec<TextInstance>,
        texts: &mut Vec<TextInstance>,
    ) {
        let s = self.s;
        let rect = self.rect;
        let ink = theme.sidebar_text;
        let dim = theme.hud_text;
        let icon_rect = [rect[0] + 14.0 * s, rect[1] + 14.0 * s, 22.0 * s, 22.0 * s];
        if let Some(agent) = agent_from_kind(&self.row.kind) {
            if let Some(glyph) = font.image_glyph(agent.key(), agent.png()) {
                let scale = (icon_rect[2] / glyph.w).min(icon_rect[3] / glyph.h);
                let width = glyph.w * scale;
                let height = glyph.h * scale;
                color_texts.push(TextInstance {
                    rect: [
                        icon_rect[0] + (icon_rect[2] - width) * 0.5,
                        icon_rect[1] + (icon_rect[3] - height) * 0.5,
                        width,
                        height,
                    ],
                    uv: glyph.uv,
                    color: [1.0; 4],
                });
            }
        } else {
            push_glyph(
                font,
                texts,
                Icon::TerminalPlain.ch(),
                icon_rect,
                (17.0 * s).round(),
                ink,
            );
        }

        let title_px = (13.5 * s).round();
        let title_x = rect[0] + 46.0 * s;
        let title_w = (rect[2] - 46.0 * s - 48.0 * s).max(20.0);
        let title = fit_text(font, &self.row.title, title_px, title_w);
        let title_base = rect[1] + 22.0 * s;
        push_text_bold(
            font,
            texts,
            &title,
            title_x.round(),
            title_base.round(),
            title_px,
            ink,
        );

        let sub_px = (11.0 * s).round();
        let sub = fit_text(font, &pretty_path(&self.row.project), sub_px, title_w);
        let sub_base = rect[1] + 40.0 * s;
        push_text(
            font,
            texts,
            0,
            &sub,
            title_x.round(),
            sub_base.round(),
            sub_px,
            dim,
        );

        let close = self.close_rect();
        if self.close_hover {
            rects.push(RectInstance {
                rect: close,
                color: [
                    theme.sidebar_item_hover[0],
                    theme.sidebar_item_hover[1],
                    theme.sidebar_item_hover[2],
                    theme.sidebar_item_hover[3],
                ],
                params: [5.0 * s, 0.0, 0.0, 0.0],
                border_color: [0.0; 4],
            });
        }
        push_glyph(
            font,
            texts,
            Icon::X.ch(),
            close,
            (13.0 * s).round(),
            if self.close_hover { ink } else { dim },
        );
    }

    fn draw_tabs(
        &self,
        font: &mut FontSet,
        theme: &Theme,
        rects: &mut Vec<RectInstance>,
        texts: &mut Vec<TextInstance>,
    ) {
        let s = self.s;
        let ink = theme.sidebar_text;
        let dim = theme.hud_text;
        let bar = [
            self.rect[0] + 12.0 * s,
            self.rect[1] + 56.0 * s,
            self.rect[2] - 24.0 * s,
            TAB_H * s,
        ];
        let light = theme.window_bg[0] > 0.5;
        let wash = |alpha: f32| {
            if light {
                [0.0, 0.0, 0.0, alpha]
            } else {
                [1.0, 1.0, 1.0, alpha]
            }
        };
        // macOS popovers use a dark track with a lighter selected segment.
        rects.push(RectInstance {
            rect: bar,
            color: wash(if light { 0.05 } else { 0.06 }),
            params: [7.0 * s, 0.0, 0.0, 0.0],
            border_color: [0.0; 4],
        });
        for (tab, rect) in self.tab_rects() {
            let active = self.tab == tab;
            if active {
                rects.push(RectInstance {
                    rect: [
                        rect[0] + 2.0 * s,
                        rect[1] + 2.0 * s,
                        rect[2] - 4.0 * s,
                        rect[3] - 4.0 * s,
                    ],
                    color: wash(if light { 0.10 } else { 0.52 }),
                    params: [6.0 * s, 0.0, 0.0, 0.0],
                    border_color: [0.0; 4],
                });
            } else if self.tab_hover == Some(tab) {
                let hover = wash(if light { 0.07 } else { 0.10 });
                rects.push(RectInstance {
                    rect: [
                        rect[0] + 2.0 * s,
                        rect[1] + 2.0 * s,
                        rect[2] - 4.0 * s,
                        rect[3] - 4.0 * s,
                    ],
                    color: hover,
                    params: [6.0 * s, 0.0, 0.0, 0.0],
                    border_color: [0.0; 4],
                });
            }
            let label = match tab {
                Tab::Transcript => "转录",
                Tab::Checkpoints => "检查点",
            };
            let px = (12.0 * s).round();
            let width = font.text_width(label, px);
            let x = rect[0] + (rect[2] - width) * 0.5;
            let base = rect[1] + (rect[3] + font.ui_ascent_at(px) - font.ui_descent_at(px)) * 0.5;
            // A light selected segment needs dark text to stay readable.
            let label_color = if active {
                if light {
                    ink
                } else {
                    [0.10, 0.10, 0.11, 1.0]
                }
            } else {
                dim
            };
            push_text(
                font,
                texts,
                0,
                label,
                x.round(),
                base.round(),
                px,
                label_color,
            );
        }
    }

    fn draw_transcript(
        &mut self,
        font: &mut FontSet,
        theme: &Theme,
        rects: &mut Vec<RectInstance>,
        texts: &mut Vec<TextInstance>,
    ) {
        let s = self.s;
        let content = self.content_rect();
        let status = match &self.load {
            LoadState::Loading => Some("正在读取会话记录…"),
            LoadState::Missing => Some("没有找到会话记录文件"),
            LoadState::Failed(_) => Some("无法读取会话记录"),
            LoadState::Ready(turns) if turns.is_empty() => Some("没有可显示的对话内容"),
            _ => None,
        };
        if let Some(status) = status {
            let px = (12.0 * s).round();
            let base = content[1] + 24.0 * s;
            push_text(
                font,
                texts,
                0,
                status,
                (content[0] + 16.0 * s).round(),
                base.round(),
                px,
                theme.hud_text,
            );
            self.scrollbar = None;
            return;
        }

        let rect_start = rects.len();
        let text_start = texts.len();
        let left = content[0];
        let right = content[0] + content[2];
        let top = content[1];
        let bottom = content[1] + content[3];
        let body_x = left + PAD_X * s + ROLE_W * s + BODY_GAP * s;
        let role_x = left + PAD_X * s;
        let scroll = self.scroll;

        for row in &self.rows {
            let y = top - scroll + row.y;
            if y + row.height < top || y > bottom {
                continue;
            }
            let color = role_color(theme, row.role);
            // Only the user turn carries a full-width wash in the reference
            // popover; assistant and tool turns rely on their accent bar.
            let light = theme.window_bg[0] > 0.5;
            let mut background = color;
            background[3] = if row.role == Role::User {
                if light {
                    0.10
                } else {
                    0.32
                }
            } else {
                0.0
            };
            if !light && row.role == Role::User {
                // A desaturated navy: the raw palette blue is far more
                // saturated than the band in the reference popover.
                for channel in background.iter_mut().take(3) {
                    *channel *= 0.30;
                }
                let luma = (background[0] + background[1] + background[2]) / 3.0;
                for channel in background.iter_mut().take(3) {
                    *channel = *channel * 0.55 + luma * 0.45;
                }
            }
            rects.push(RectInstance {
                rect: [left, y, content[2], row.height],
                color: background,
                params: [0.0; 4],
                border_color: [0.0; 4],
            });
            let mut bar = color;
            bar[3] = 0.46;
            rects.push(RectInstance {
                rect: [left, y, 2.0 * s, row.height],
                color: bar,
                params: [0.0; 4],
                border_color: [0.0; 4],
            });

            let label_px = (10.5 * s).round();
            let label = row.role.label();
            let label_w = font.text_width_bold(label, label_px);
            let label_base = y
                + 9.0 * s
                + row.line_height * 0.5
                + (font.ui_ascent_at(label_px) - font.ui_descent_at(label_px)) * 0.5;
            push_text_bold(
                font,
                texts,
                label,
                (role_x + ROLE_W * s - label_w).round(),
                label_base.round(),
                label_px,
                color,
            );

            let ascent = font.ui_ascent_at(row.px);
            for (index, line) in row.lines.iter().enumerate() {
                let base = y + 9.0 * s + ascent + index as f32 * row.line_height;
                push_text(
                    font,
                    texts,
                    0,
                    line,
                    body_x.round(),
                    base.round(),
                    row.px,
                    [
                        theme.sidebar_text[0],
                        theme.sidebar_text[1],
                        theme.sidebar_text[2],
                        0.92,
                    ],
                );
            }
        }

        clip_rects_rect(rects, rect_start, left, top, right, bottom);
        clip_texts_rect(texts, text_start, left, top, right, bottom);

        let alpha = scrollbar_alpha(
            self.scroll_drag.is_some(),
            self.last_scroll.map(|time| time + SCROLLBAR_HIDE_DELAY),
        );
        let total = self.content_height;
        self.scrollbar = if alpha > 0.0 && total > content[3] {
            draw_scroll_thumb(
                rects,
                theme,
                ScrollbarPaint {
                    right: right - 2.0 * s,
                    track_y: top,
                    track_h: content[3],
                    total,
                    visible: content[3],
                    offset: self.scroll,
                    opacity: alpha,
                    s,
                },
            )
        } else {
            None
        };
    }

    fn draw_checkpoints(
        &mut self,
        font: &mut FontSet,
        theme: &Theme,
        rects: &mut Vec<RectInstance>,
        texts: &mut Vec<TextInstance>,
    ) {
        let s = self.s;
        let content = self.content_rect();
        let checkpoints: Vec<(usize, &str)> = self
            .rows
            .iter()
            .filter(|row| row.role == Role::User)
            .map(|row| {
                (
                    row.turn_index,
                    row.lines.first().map(String::as_str).unwrap_or(""),
                )
            })
            .collect();
        if checkpoints.is_empty() {
            let px = (12.0 * s).round();
            push_text(
                font,
                texts,
                0,
                "暂无检查点",
                (content[0] + 16.0 * s).round(),
                (content[1] + 24.0 * s).round(),
                px,
                theme.hud_text,
            );
            self.scrollbar = None;
            self.checkpoint_rects.clear();
            return;
        }

        let row_h = 48.0 * s;
        let total = checkpoints.len() as f32 * row_h + 8.0 * s;
        self.checkpoint_content_height = total;
        self.scroll = self.scroll.clamp(0.0, (total - content[3]).max(0.0));
        let left = content[0];
        let right = content[0] + content[2];
        let top = content[1];
        let bottom = content[1] + content[3];
        let rect_start = rects.len();
        let text_start = texts.len();
        let mut new_rects = Vec::with_capacity(checkpoints.len());

        for (index, (turn, line)) in checkpoints.iter().enumerate() {
            let y = top - self.scroll + index as f32 * row_h;
            let rect = [left, y, content[2], row_h];
            new_rects.push((*turn, rect));
            if y + row_h < top || y > bottom {
                continue;
            }
            if self.checkpoint_hover == Some(*turn) {
                rects.push(RectInstance {
                    rect,
                    color: theme.sidebar_item_hover,
                    params: [6.0 * s, 0.0, 0.0, 0.0],
                    border_color: [0.0; 4],
                });
            }
            let badge = 20.0 * s;
            let badge_x = left + 14.0 * s;
            let badge_y = y + (row_h - badge) * 0.5;
            rects.push(RectInstance {
                rect: [badge_x, badge_y, badge, badge],
                color: theme.panel_input_bg,
                params: [badge * 0.5, 0.0, 0.0, 0.0],
                border_color: [0.0; 4],
            });
            let number = (index + 1).to_string();
            let num_px = (10.0 * s).round();
            let num_w = font.text_width_bold(&number, num_px);
            let num_base =
                badge_y + (badge + font.ui_ascent_at(num_px) - font.ui_descent_at(num_px)) * 0.5;
            push_text_bold(
                font,
                texts,
                &number,
                (badge_x + (badge - num_w) * 0.5).round(),
                num_base.round(),
                num_px,
                theme.sidebar_text,
            );
            let px = (12.0 * s).round();
            let label = fit_text(font, line, px, content[2] - 70.0 * s);
            let base = y + 20.0 * s;
            push_text(
                font,
                texts,
                0,
                &label,
                (left + 46.0 * s).round(),
                base.round(),
                px,
                theme.sidebar_text,
            );
            let sub = "点击查看该轮对话";
            let sub_px = (10.5 * s).round();
            push_text(
                font,
                texts,
                0,
                sub,
                (left + 46.0 * s).round(),
                (y + 36.0 * s).round(),
                sub_px,
                theme.hud_text,
            );
        }

        clip_rects_rect(rects, rect_start, left, top, right, bottom);
        clip_texts_rect(texts, text_start, left, top, right, bottom);
        self.checkpoint_rects = new_rects;

        let alpha = scrollbar_alpha(
            self.scroll_drag.is_some(),
            self.last_scroll.map(|time| time + SCROLLBAR_HIDE_DELAY),
        );
        self.scrollbar = if alpha > 0.0 && total > content[3] {
            draw_scroll_thumb(
                rects,
                theme,
                ScrollbarPaint {
                    right: right - 2.0 * s,
                    track_y: top,
                    track_h: content[3],
                    total,
                    visible: content[3],
                    offset: self.scroll,
                    opacity: alpha,
                    s,
                },
            )
        } else {
            None
        };
    }

    fn draw_shadow(&self, rects: &mut Vec<RectInstance>) {
        let s = self.s;
        let alpha = self.glass.shadow_opacity;
        if alpha <= 0.0 {
            return;
        }
        // Stacked 1px rings approximate a soft drop shadow without a second
        // render pass. Rings are drawn outside the panel, so the opaque glass
        // fill still covers the interior cleanly.
        let steps = 22;
        for i in 1..=steps {
            let t = i as f32 / steps as f32;
            let spread = i as f32 * s;
            let ring_alpha = alpha * (1.0 - t).powi(2) * 0.5;
            let shadow = [0.0, 0.0, 0.0, ring_alpha];
            rects.push(RectInstance {
                rect: [
                    self.rect[0] - spread,
                    self.rect[1] - spread,
                    self.rect[2] + spread * 2.0,
                    self.rect[3] + spread * 2.0,
                ],
                color: [0.0; 4],
                params: [(self.glass.corner_radius + i as f32) * s, s, 1.0, 0.0],
                border_color: shadow,
            });
        }
    }

    fn draw_arrow(&self, theme: &Theme, rects: &mut Vec<RectInstance>) {
        let Some(anchor) = self.anchor_y else {
            return;
        };
        let s = self.s;
        let x = self.rect[0] + self.rect[2];
        let y = anchor.clamp(
            self.rect[1] + 18.0 * s,
            self.rect[1] + self.rect[3] - 18.0 * s,
        );
        push_triangle(rects, x, y, 9.0 * s, 16.0 * s, theme.tabbar_line);
        // The notch paints the same surface colour as the glass panel, since a
        // backdrop sample cannot be extended past the panel's edge.
        push_triangle(rects, x + s, y, 7.0 * s, 11.0 * s, theme.menu_bg);
    }

    fn draw_resize_handle(&self, theme: &Theme, rects: &mut Vec<RectInstance>) {
        let s = self.s;
        let x = self.rect[0] + self.rect[2] - 24.0 * s;
        let y = self.rect[1] + self.rect[3] - 16.0 * s;
        let mut color = theme.hud_text;
        color[3] *= 0.55;
        for i in 0..3 {
            rects.push(RectInstance {
                rect: [x, y + i as f32 * 3.0 * s, 10.0 * s, (1.0 * s).max(1.0)],
                color,
                params: [0.0; 4],
                border_color: [0.0; 4],
            });
        }
    }
}

fn push_triangle(
    rects: &mut Vec<RectInstance>,
    x: f32,
    center_y: f32,
    depth: f32,
    height: f32,
    color: [f32; 4],
) {
    let steps = ((height / 2.0).round() as i32).max(4);
    let step_h = height / steps as f32;
    for i in 0..steps {
        let t = (i as f32 + 0.5) / steps as f32;
        let width = (1.0 - (2.0 * t - 1.0).abs()) * depth;
        let y = center_y - height * 0.5 + i as f32 * step_h;
        rects.push(RectInstance {
            rect: [x, y, width.max(1.0), step_h + 0.5],
            color,
            params: [0.0; 4],
            border_color: [0.0; 4],
        });
    }
}

fn pretty_path(path: &str) -> String {
    let Some(home) = std::env::var_os("HOME") else {
        return path.to_string();
    };
    let home = home.to_string_lossy();
    if let Some(rest) = path.strip_prefix(home.as_ref()) {
        if rest.is_empty() {
            "~".to_string()
        } else {
            format!("~{rest}")
        }
    } else {
        path.to_string()
    }
}
