//! In-window popup menus for platforms without a native menu.
//!
//! The layout rules follow winc's `view/popup_menu.rs`: measure with the real
//! UI font, reserve the check column only when a row can be checked, keep the
//! panel opaque with a 1px border (crisp edges, no translucent halo), flip
//! above the anchor when there is no room below, and clamp to the window.
//!
//! Submenus open beside the hovered row and flip to the left when they do not
//! fit on the right.

use crate::menu::{self, Command, Row};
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
/// Width of the colour swatch column when the menu has swatches.
const SWATCH_W: f32 = 16.0;
/// Minimum gap between a label and its shortcut.
const KEY_GAP: f32 = 24.0;
/// Keep this far away from the window edges.
const MARGIN: f32 = 8.0;
const RADIUS: f32 = 7.0;

struct Level {
    rows: Vec<Row>,
    /// Row index in the parent level that opened this submenu.
    parent_row: Option<usize>,
    rect: [f32; 4],
    row_rects: Vec<[f32; 4]>,
    hover: Option<usize>,
}

impl Level {
    fn new(rows: Vec<Row>, parent_row: Option<usize>) -> Self {
        Self {
            rows,
            parent_row,
            rect: [0.0; 4],
            row_rects: Vec::new(),
            hover: None,
        }
    }
}

pub struct PopupMenu {
    levels: Vec<Level>,
    /// Physical-pixel anchor. Top-left of the menu, or its top-right when
    /// `right_aligned`.
    anchor: [f32; 2],
    right_aligned: bool,
    /// Minimum width in logical points.
    min_width: f32,
}

fn contains(rect: [f32; 4], x: f32, y: f32) -> bool {
    x >= rect[0] && x <= rect[0] + rect[2] && y >= rect[1] && y <= rect[1] + rect[3]
}

fn row_height(row: &Row, s: f32) -> f32 {
    match row {
        Row::Header(_) => HEADER_H * s,
        Row::Separator => SEP_H * s,
        Row::Item { .. } | Row::Submenu { .. } => ROW_H * s,
    }
}

fn swatch_width(rows: &[Row], s: f32) -> f32 {
    if rows.iter().any(|row| {
        matches!(
            row,
            Row::Item {
                swatch: Some(_),
                ..
            }
        )
    }) {
        SWATCH_W * s
    } else {
        0.0
    }
}

fn check_width(rows: &[Row], s: f32) -> f32 {
    if rows.iter().any(|row| {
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
    }
}

fn measure(font: &mut FontSet, rows: &[Row], s: f32, label_px: f32, small_px: f32) -> (f32, f32) {
    let pad = PAD * s;
    let pad_x = PAD_X * s;
    let mut text_w: f32 = 0.0;
    let mut h = pad * 2.0;
    for row in rows {
        h += row_height(row, s);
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
            Row::Submenu { label, .. } => {
                text_w = text_w.max(font.text_width(label, label_px) + KEY_GAP * s);
            }
            Row::Separator => {}
        }
    }
    (
        text_w + check_width(rows, s) + swatch_width(rows, s) + pad_x * 2.0,
        h,
    )
}

impl PopupMenu {
    // Only the non-macOS path opens a drawn menu; macOS uses `NSMenu`.
    #[cfg_attr(target_os = "macos", allow(dead_code))]
    pub fn new(rows: Vec<Row>, anchor: [f32; 2], right_aligned: bool, min_width: f32) -> Self {
        Self {
            levels: vec![Level::new(rows, None)],
            anchor,
            right_aligned,
            min_width,
        }
    }

    /// Whether (`x`, `y`) is inside any open menu panel.
    pub fn contains(&self, x: f32, y: f32) -> bool {
        self.levels.iter().any(|level| contains(level.rect, x, y))
    }

    /// The level and row under (`x`, `y`), searching the topmost panel first.
    pub fn hit(&self, x: f32, y: f32) -> Option<(usize, Option<usize>)> {
        self.levels
            .iter()
            .enumerate()
            .rev()
            .find_map(|(level, panel)| {
                if !contains(panel.rect, x, y) {
                    return None;
                }
                let row = panel
                    .row_rects
                    .iter()
                    .position(|rect| contains(*rect, x, y));
                Some((level, row))
            })
    }

    /// Update the hover row and open/close submenus as needed.
    pub fn hover_at(&mut self, x: f32, y: f32) -> bool {
        let hit = self.hit(x, y);
        let mut changed = false;
        match hit {
            Some((level, row)) => {
                if self.levels[level].hover != row {
                    self.levels[level].hover = row;
                    changed = true;
                }
                let opens = row.and_then(|r| match self.levels[level].rows.get(r) {
                    Some(Row::Submenu { rows, .. }) => Some(rows.clone()),
                    _ => None,
                });
                match opens {
                    Some(rows) => {
                        let already = self.levels.get(level + 1).and_then(|l| l.parent_row) == row;
                        if !already {
                            self.levels.truncate(level + 1);
                            self.levels.push(Level::new(rows, row));
                            changed = true;
                        } else if self.levels.len() > level + 2 {
                            self.levels.truncate(level + 2);
                            changed = true;
                        }
                    }
                    None => {
                        if self.levels.len() > level + 1 {
                            self.levels.truncate(level + 1);
                            changed = true;
                        }
                    }
                }
            }
            None => {
                for level in &mut self.levels {
                    if level.hover.is_some() {
                        level.hover = None;
                        changed = true;
                    }
                }
            }
        }
        changed
    }

    /// Move the hover in the deepest panel to the next/previous selectable row.
    pub fn step(&mut self, forward: bool) {
        let Some(level) = self.levels.last_mut() else {
            return;
        };
        let n = level.rows.len();
        if n == 0 {
            return;
        }
        let mut cursor = level.hover;
        for _ in 0..n {
            cursor = match (cursor, forward) {
                (Some(i), true) => Some((i + 1) % n),
                (Some(i), false) => Some((i + n - 1) % n),
                (None, true) => Some(0),
                (None, false) => Some(n - 1),
            };
            let i = cursor.unwrap_or(0);
            if selectable_row(&level.rows, i) {
                level.hover = Some(i);
                return;
            }
        }
    }

    /// Command of a row; `None` for headers, separators and disabled items.
    pub fn command_at(&self, level: usize, row: usize) -> Option<Command> {
        match self.levels.get(level).and_then(|l| l.rows.get(row)) {
            Some(Row::Item {
                enabled: true,
                command,
                ..
            }) => Some(*command),
            _ => None,
        }
    }

    pub fn command_of_hover(&self) -> Option<Command> {
        let level = self.levels.len().checked_sub(1)?;
        let row = self.levels[level].hover?;
        self.command_at(level, row)
    }

    pub fn hover_is_submenu(&self) -> bool {
        let Some(level) = self.levels.len().checked_sub(1) else {
            return false;
        };
        let Some(row) = self.levels[level].hover else {
            return false;
        };
        matches!(self.levels[level].rows.get(row), Some(Row::Submenu { .. }))
    }

    /// Open the submenu on `row`; returns whether one was opened.
    pub fn open_submenu(&mut self, level: usize, row: usize) -> bool {
        let rows = match self.levels.get(level).and_then(|l| l.rows.get(row)) {
            Some(Row::Submenu { rows, .. }) => rows.clone(),
            _ => return false,
        };
        self.levels.truncate(level + 1);
        self.levels.push(Level::new(rows, Some(row)));
        true
    }

    pub fn open_hover_submenu(&mut self) -> bool {
        let Some(level) = self.levels.len().checked_sub(1) else {
            return false;
        };
        let Some(row) = self.levels[level].hover else {
            return false;
        };
        self.open_submenu(level, row)
    }

    /// Close the deepest submenu; returns false when only the root remains.
    pub fn pop_level(&mut self) -> bool {
        if self.levels.len() > 1 {
            self.levels.pop();
            true
        } else {
            false
        }
    }

    /// Measure, place and draw every open panel into the overlay batches.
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
        let margin = MARGIN * s;
        let max_w = (window[0] - margin * 2.0).max(1.0);
        let max_h = (window[1] - margin * 2.0).max(1.0);

        for l in 0..self.levels.len() {
            let (content_w, content_h) = measure(font, &self.levels[l].rows, s, label_px, small_px);
            let w = content_w
                .max(if l == 0 { self.min_width * s } else { 0.0 })
                .min(max_w)
                .max(1.0);
            let h = content_h.min(max_h).max(1.0);

            let (x, y) = if l == 0 {
                let mut y = self.anchor[1];
                if y + h > window[1] - margin {
                    y = self.anchor[1] - h - 4.0 * s;
                }
                let x = if self.right_aligned {
                    self.anchor[0] - w
                } else {
                    self.anchor[0]
                };
                (x, y)
            } else {
                let (parent_rect, row_rect) = {
                    let parent = &self.levels[l - 1];
                    let row = parent.parent_row.unwrap_or(0);
                    (
                        parent.rect,
                        parent.row_rects.get(row).copied().unwrap_or(parent.rect),
                    )
                };
                let right = parent_rect[0] + parent_rect[2] - 2.0 * s;
                let x = if right + w <= window[0] - margin {
                    right
                } else {
                    parent_rect[0] - w + 2.0 * s
                };
                (x, row_rect[1] - PAD * s)
            };

            let x = x.clamp(margin, (window[0] - margin - w).max(margin));
            let y = y.clamp(margin, (window[1] - margin - h).max(margin));

            let rect = [x.round(), y.round(), w, h];
            let mut top = rect[1] + PAD * s;
            let mut row_rects = Vec::with_capacity(self.levels[l].rows.len());
            for row in &self.levels[l].rows {
                let rh = row_height(row, s);
                row_rects.push([rect[0], top, w, rh]);
                top += rh;
            }
            let level = &mut self.levels[l];
            level.rect = rect;
            level.row_rects = row_rects;
        }

        for level in &self.levels {
            draw_level(font, theme, s, level, label_px, small_px, rects, texts);
        }
    }
}

fn selectable_row(rows: &[Row], index: usize) -> bool {
    matches!(
        rows.get(index),
        Some(Row::Item { enabled: true, .. }) | Some(Row::Submenu { .. })
    )
}

#[allow(clippy::too_many_arguments)]
fn draw_level(
    font: &mut FontSet,
    theme: &Theme,
    s: f32,
    level: &Level,
    label_px: f32,
    small_px: f32,
    rects: &mut Vec<RectInstance>,
    texts: &mut Vec<TextInstance>,
) {
    let pad_x = PAD_X * s;
    let check_w = check_width(&level.rows, s);
    let swatch_w = swatch_width(&level.rows, s);

    // Opaque panel with a hairline border: no translucent backdrop, so the
    // edges stay crisp (the issue with the earlier drawn menu).
    rects.push(RectInstance {
        rect: level.rect,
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
    let label_x = level.rect[0] + pad_x + check_w + swatch_w;
    let panel_bottom = level.rect[1] + level.rect[3];

    for (index, row) in level.rows.iter().enumerate() {
        let rect = level.row_rects[index];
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
                    (level.rect[0] + pad_x).round(),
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
                selected,
                swatch,
                ..
            } => {
                let hovered = level.hover == Some(index) && *enabled;
                if hovered {
                    push_hover(rects, rect, hover_fill, s);
                }
                if let Some(hex) = swatch {
                    let dark = theme.window_bg[0] <= 0.5;
                    let cx = level.rect[0] + pad_x + check_w + swatch_w * 0.5;
                    let cy = rect[1] + rect[3] * 0.5;
                    if *selected {
                        let ring = (13.0 * s).max(1.0);
                        rects.push(RectInstance {
                            rect: [
                                (cx - ring * 0.5).round(),
                                (cy - ring * 0.5).round(),
                                ring,
                                ring,
                            ],
                            color: [0.0; 4],
                            params: [ring * 0.5, (1.5 * s).max(1.0), 0.0, 0.0],
                            border_color: ink,
                        });
                    }
                    let dot = (if *selected { 7.5 } else { 9.0 } * s).max(1.0);
                    rects.push(RectInstance {
                        rect: [(cx - dot * 0.5).round(), (cy - dot * 0.5).round(), dot, dot],
                        color: menu::display_color(*hex, dark),
                        params: [dot * 0.5, 0.0, 0.0, 0.0],
                        border_color: [0.0; 4],
                    });
                }
                if *checked == Some(true) {
                    let icon_px = (12.0 * s).round();
                    if let Some(g) = font.icon(Icon::Check.ch(), icon_px) {
                        if g.w > 0.0 {
                            let cx = level.rect[0] + pad_x + (check_w - g.w) * 0.5;
                            let cy = rect[1] + rect[3] * 0.5;
                            texts.push(TextInstance {
                                rect: [cx.round(), (cy - g.h * 0.5).round(), g.w, g.h],
                                uv: g.uv,
                                color: if *enabled { ink } else { dim },
                            });
                        }
                    }
                }
                let color = if *enabled { ink } else { dim };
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
            Row::Submenu { label, .. } => {
                let hovered = level.hover == Some(index);
                if hovered {
                    push_hover(rects, rect, hover_fill, s);
                }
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
                    ink,
                );
                let icon_px = (12.0 * s).round();
                if let Some(g) = font.icon(Icon::ChevronRight.ch(), icon_px) {
                    if g.w > 0.0 {
                        let cx = rect[0] + rect[2] - pad_x - g.w;
                        let cy = rect[1] + rect[3] * 0.5;
                        texts.push(TextInstance {
                            rect: [cx.round(), (cy - g.h * 0.5).round(), g.w, g.h],
                            uv: g.uv,
                            color: dim,
                        });
                    }
                }
            }
        }
    }
}

fn push_hover(rects: &mut Vec<RectInstance>, rect: [f32; 4], color: [f32; 4], s: f32) {
    rects.push(RectInstance {
        rect: [
            rect[0] + 3.0 * s,
            rect[1] + s,
            (rect[2] - 6.0 * s).max(1.0),
            (rect[3] - 2.0 * s).max(1.0),
        ],
        color,
        params: [5.0 * s, 0.0, 0.0, 0.0],
        border_color: [0.0; 4],
    });
}
