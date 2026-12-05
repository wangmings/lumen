//! In-window popup menus for platforms without a native menu.
//!
//! The layout rules follow winc's `view/popup_menu.rs`: measure with the real
//! UI font, reserve the check column only when a row can be checked, keep the
//! panel opaque with a 1px border (crisp edges, no translucent halo), flip
//! above the anchor when there is no room below, and clamp to the window.

use crate::menu::{Command, Row};
use crate::render::{RectInstance, TextInstance};
use crate::{push_text, FontSet, Icon, Theme};

/// One row's height in logical points.
const ROW_H: f32 = 24.0;
const HEADER_H: f32 = 20.0;
const SEP_H: f32 = 9.0;
/// Vertical padding above the first and below the last row.
const PAD: f32 = 5.0;
/// Horizontal padding.
const PAD_X: f32 = 10.0;
/// Width of the checkmark column when the menu has checkable rows.
const CHECK_W: f32 = 22.0;
/// Minimum gap between a label and its shortcut.
const KEY_GAP: f32 = 24.0;
/// Keep this far away from the window edges.
const MARGIN: f32 = 8.0;
const RADIUS: f32 = 7.0;

pub struct PopupMenu {
    rows: Vec<Row>,
    /// Physical-pixel anchor. Top-left of the menu, or its top-right when
    /// `right_aligned`.
    anchor: [f32; 2],
    right_aligned: bool,
    /// Minimum width in logical points.
    min_width: f32,
    hover: Option<usize>,
    rect: [f32; 4],
    row_rects: Vec<[f32; 4]>,
}

fn contains(rect: [f32; 4], x: f32, y: f32) -> bool {
    x >= rect[0] && x <= rect[0] + rect[2] && y >= rect[1] && y <= rect[1] + rect[3]
}

fn row_height(row: &Row, s: f32) -> f32 {
    match row {
        Row::Header(_) => HEADER_H * s,
        Row::Separator => SEP_H * s,
        Row::Item { .. } => ROW_H * s,
    }
}

impl PopupMenu {
    // Only the non-macOS path opens a drawn menu; macOS uses `NSMenu`.
    #[cfg_attr(target_os = "macos", allow(dead_code))]
    pub fn new(rows: Vec<Row>, anchor: [f32; 2], right_aligned: bool, min_width: f32) -> Self {
        Self {
            rows,
            anchor,
            right_aligned,
            min_width,
            hover: None,
            rect: [0.0; 4],
            row_rects: Vec::new(),
        }
    }

    /// Whether (`x`, `y`) is inside the menu panel (after the first draw).
    pub fn contains(&self, x: f32, y: f32) -> bool {
        contains(self.rect, x, y)
    }

    /// Index of the row under (`x`, `y`), including headers and separators.
    pub fn hit(&self, x: f32, y: f32) -> Option<usize> {
        if !contains(self.rect, x, y) {
            return None;
        }
        self.row_rects.iter().position(|rect| contains(*rect, x, y))
    }

    /// Update the hover row; returns whether it changed.
    pub fn hover_at(&mut self, x: f32, y: f32) -> bool {
        let hover = self.hit(x, y);
        if hover != self.hover {
            self.hover = hover;
            true
        } else {
            false
        }
    }

    /// Move the hover to the next/previous selectable row.
    pub fn step(&mut self, forward: bool) {
        let n = self.rows.len();
        if n == 0 {
            return;
        }
        let mut cursor = self.hover;
        for _ in 0..n {
            cursor = match (cursor, forward) {
                (Some(i), true) => Some((i + 1) % n),
                (Some(i), false) => Some((i + n - 1) % n),
                (None, true) => Some(0),
                (None, false) => Some(n - 1),
            };
            let i = cursor.unwrap_or(0);
            if self.selectable(i) {
                self.hover = Some(i);
                return;
            }
        }
    }

    pub fn selectable(&self, index: usize) -> bool {
        matches!(self.rows.get(index), Some(Row::Item { enabled: true, .. }))
    }

    /// Command of a row; `None` for headers, separators and disabled items.
    pub fn command_at(&self, index: usize) -> Option<Command> {
        match self.rows.get(index) {
            Some(Row::Item {
                enabled: true,
                command,
                ..
            }) => Some(*command),
            _ => None,
        }
    }

    pub fn command_of_hover(&self) -> Option<Command> {
        self.hover.and_then(|index| self.command_at(index))
    }

    /// Measure, place and draw the menu into the overlay batches.
    #[allow(clippy::too_many_arguments)]
    pub fn draw(
        &mut self,
        font: &mut FontSet,
        theme: &Theme,
        s: f32,
        window: [f32; 2],
        rects: &mut Vec<RectInstance>,
        texts: &mut Vec<TextInstance>,
    ) {
        let label_px = (13.0 * s).round();
        let small_px = (11.0 * s).round();
        let pad = PAD * s;
        let pad_x = PAD_X * s;
        let check_w = if self.rows.iter().any(|row| {
            matches!(
                row,
                Row::Item {
                    checked: Some(_),
                    ..
                }
            )
        }) {
            CHECK_W * s
        } else {
            0.0
        };

        let mut text_w: f32 = 0.0;
        let mut content_h = pad * 2.0;
        for row in &self.rows {
            content_h += row_height(row, s);
            match row {
                Row::Header(title) => {
                    text_w = text_w.max(font.text_width(title, small_px));
                }
                Row::Item {
                    label, shortcut, ..
                } => {
                    let mut w = font.text_width(label, label_px);
                    if let Some(key) = shortcut {
                        w += KEY_GAP * s + font.text_width(key, small_px);
                    }
                    text_w = text_w.max(w);
                }
                Row::Separator => {}
            }
        }

        let margin = MARGIN * s;
        let max_w = (window[0] - margin * 2.0).max(1.0);
        let max_h = (window[1] - margin * 2.0).max(1.0);
        let w = (text_w + check_w + pad_x * 2.0)
            .max(self.min_width * s)
            .min(max_w)
            .max(1.0);
        let h = content_h.min(max_h).max(1.0);

        let mut x = if self.right_aligned {
            self.anchor[0] - w
        } else {
            self.anchor[0]
        };
        let mut y = self.anchor[1];
        if y + h > window[1] - margin {
            // Flip above the anchor with a small gap.
            y = self.anchor[1] - h - 4.0 * s;
        }
        x = x.clamp(margin, (window[0] - margin - w).max(margin));
        y = y.clamp(margin, (window[1] - margin - h).max(margin));

        self.rect = [x.round(), y.round(), w, h];
        self.row_rects.clear();
        let mut top = self.rect[1] + pad;
        for row in &self.rows {
            let rh = row_height(row, s);
            self.row_rects.push([self.rect[0], top, w, rh]);
            top += rh;
        }

        // Opaque panel with a hairline border: no translucent backdrop, so the
        // edges stay crisp (the issue with the earlier drawn menu).
        rects.push(RectInstance {
            rect: self.rect,
            color: theme.menu_bg,
            params: [RADIUS * s, 1.0 * s, 0.0, 0.0],
            border_color: theme.menu_border,
        });

        let hover_fill = if theme.window_bg[0] > 0.5 {
            [0.0, 0.0, 0.0, 0.08]
        } else {
            [1.0, 1.0, 1.0, 0.08]
        };
        let ink = theme.sidebar_text;
        let dim = theme.hud_text;
        let label_x = self.rect[0] + pad_x + check_w;

        let panel_bottom = self.rect[1] + self.rect[3];
        for (index, row) in self.rows.iter().enumerate() {
            let rect = self.row_rects[index];
            if rect[1] >= panel_bottom {
                break;
            }
            match row {
                Row::Header(title) => {
                    let ascent = font.ui_ascent_at(small_px);
                    let descent = font.ui_descent_at(small_px);
                    let base = rect[1] + (rect[3] + ascent - descent) * 0.5;
                    push_text(
                        font,
                        texts,
                        0,
                        title,
                        (self.rect[0] + pad_x).round(),
                        base.round(),
                        small_px,
                        dim,
                    );
                }
                Row::Separator => {
                    let line_y = (rect[1] + rect[3] * 0.5).round();
                    rects.push(RectInstance {
                        rect: [
                            rect[0] + pad_x,
                            line_y,
                            (rect[2] - pad_x * 2.0).max(1.0),
                            (0.5 * s).max(1.0),
                        ],
                        color: theme.tabbar_line,
                        params: [0.0; 4],
                        border_color: [0.0; 4],
                    });
                }
                Row::Item {
                    label,
                    shortcut,
                    enabled,
                    checked,
                    ..
                } => {
                    if self.hover == Some(index) && *enabled {
                        rects.push(RectInstance {
                            rect: [
                                rect[0] + 3.0 * s,
                                rect[1] + s,
                                (rect[2] - 6.0 * s).max(1.0),
                                (rect[3] - 2.0 * s).max(1.0),
                            ],
                            color: hover_fill,
                            params: [5.0 * s, 0.0, 0.0, 0.0],
                            border_color: [0.0; 4],
                        });
                    }
                    if *checked == Some(true) {
                        let icon_px = (12.0 * s).round();
                        if let Some(g) = font.icon(Icon::Check.ch(), icon_px) {
                            if g.w > 0.0 {
                                let cx = self.rect[0] + pad_x + (check_w - g.w) * 0.5;
                                let cy = rect[1] + rect[3] * 0.5;
                                texts.push(TextInstance {
                                    rect: [cx.round(), (cy - g.h * 0.5).round(), g.w, g.h],
                                    uv: g.uv,
                                    color: text_color_if(*enabled, ink, dim),
                                });
                            }
                        }
                    }
                    let color = text_color_if(*enabled, ink, dim);
                    let ascent = font.ui_ascent_at(label_px);
                    let descent = font.ui_descent_at(label_px);
                    let base = rect[1] + (rect[3] + ascent - descent) * 0.5;
                    push_text(
                        font,
                        texts,
                        0,
                        label,
                        label_x.round(),
                        base.round(),
                        label_px,
                        color,
                    );
                    if let Some(key) = shortcut {
                        let key_w = font.text_width(key, small_px);
                        let key_ascent = font.ui_ascent_at(small_px);
                        let key_descent = font.ui_descent_at(small_px);
                        let key_base = rect[1] + (rect[3] + key_ascent - key_descent) * 0.5;
                        push_text(
                            font,
                            texts,
                            0,
                            key,
                            (rect[0] + rect[2] - pad_x - key_w).round(),
                            key_base.round(),
                            small_px,
                            dim,
                        );
                    }
                }
            }
        }
    }
}

fn text_color_if(enabled: bool, ink: [f32; 4], dim: [f32; 4]) -> [f32; 4] {
    if enabled {
        ink
    } else {
        dim
    }
}
