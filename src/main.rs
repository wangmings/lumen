//! Lumen — a wgpu terminal with a colour-graded post pass.
#![cfg_attr(target_os = "windows", windows_subsystem = "windows")]

mod font;
mod input;
mod render;
mod session;
mod terminal;
mod theme;

use std::sync::Arc;
use std::time::{Duration, Instant};

use winit::application::ApplicationHandler;
use winit::dpi::{LogicalSize, PhysicalPosition, PhysicalSize};
use winit::event::{ElementState, Ime, MouseButton, MouseScrollDelta, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop, EventLoopProxy};
use winit::keyboard::{Key, KeyCode, ModifiersState, NamedKey, PhysicalKey};
use winit::window::{Window, WindowId};

use font::FontSet;
use render::{PostParams, RectInstance, Renderer, TextInstance};
use session::Session;
use terminal::{CellColor, CursorStyle, Snapshot};
use theme::{srgb, Theme};

const TITLE_H: f32 = 0.0;
const TAB_H: f32 = 26.0;

pub enum Msg {
    Data(u64, Vec<u8>),
    Exited(u64),
}

struct Tab {
    id: u64,
    session: Session,
}

#[derive(Clone, Copy)]
struct Selection {
    start: (u16, u16),
    end: (u16, u16),
}

#[derive(Clone, Copy)]
struct ScrollbarGeom {
    track_y: f32,
    track_h: f32,
    thumb_y: f32,
    thumb_h: f32,
    total: f32,
    visible: f32,
}

#[derive(Clone, Copy)]
struct ScrollDrag {
    grab: f32,
}

struct Lumen {
    proxy: EventLoopProxy<Msg>,
    window: Option<Arc<Window>>,
    renderer: Option<Renderer>,
    font: FontSet,
    theme: Theme,
    light_theme: bool,
    tabs: Vec<Tab>,
    active: usize,
    next_id: u64,
    scale: f32,
    font_pt: f32,
    grid: (u16, u16),
    mods: ModifiersState,
    focused: bool,
    cursor_on: bool,
    blink_at: Instant,
    post: PostParams,
    hud: Option<(String, Instant)>,
    mouse: PhysicalPosition<f64>,
    plus_hover: bool,
    tab_hover: usize,
    close_hover: usize,
    selection: Option<Selection>,
    press_cell: Option<(u16, u16)>,
    sel_tab: usize,
    scrollbar: Option<ScrollbarGeom>,
    scrollbar_hover: bool,
    scroll_drag: Option<ScrollDrag>,
    pty_redraw_deadline: Option<Instant>,
    pty_redraw_cap: Option<Instant>,
    click_move_until: Option<Instant>,
    preedit: String,
    ime_area: Option<(u16, u16, u16, u16)>,
}

impl Lumen {
    fn new(proxy: EventLoopProxy<Msg>) -> Self {
        Self {
            proxy,
            window: None,
            renderer: None,
            font: FontSet::new(2.0),
            theme: Theme::default(),
            light_theme: false,
            tabs: Vec::new(),
            active: 0,
            next_id: 1,
            scale: 1.0,
            font_pt: 19.0,
            grid: (24, 80),
            mods: ModifiersState::empty(),
            focused: true,
            cursor_on: true,
            blink_at: Instant::now() + Duration::from_millis(530),
            post: PostParams::default(),
            hud: None,
            mouse: PhysicalPosition::new(0.0, 0.0),
            plus_hover: false,
            tab_hover: usize::MAX,
            close_hover: usize::MAX,
            selection: None,
            press_cell: None,
            sel_tab: 0,
            scrollbar: None,
            scrollbar_hover: false,
            scroll_drag: None,
            pty_redraw_deadline: None,
            pty_redraw_cap: None,
            click_move_until: None,
            preedit: String::new(),
            ime_area: None,
        }
    }

    fn layout(&self) -> Layout {
        let (w, h) = self
            .window
            .as_ref()
            .map(|w| {
                let s = w.inner_size();
                (s.width as f32, s.height as f32)
            })
            .unwrap_or((1920.0, 1200.0));
        let s = self.scale;
        let title_h = TITLE_H * s;
        let tab_h = TAB_H * s;
        let content_top = title_h + tab_h;
        let pad = 6.0 * s;
        let pad_l = 8.0 * s;
        let pad_t = pad;

        // Fit an integer number of cells inside the fixed insets, then stretch
        // the cell pitch so the margins stay exact (left 8, other sides 6).
        let avail_w = (w - pad_l - pad).max(1.0);
        let cols = ((avail_w / self.font.cell_w).floor() as i64).max(10) as u16;
        let cell_w = avail_w / cols as f32;

        let avail_h = (h - content_top - pad * 2.0).max(1.0);
        let rows = ((avail_h / self.font.cell_h).floor() as i64).max(4) as u16;
        let cell_h = avail_h / rows as f32;
        Layout {
            w,
            h,
            s,
            title_h,
            tab_h,
            content_top,
            pad_l,
            pad_t,
            cell_w,
            cell_h,
            cols,
            rows,
        }
    }

    fn sync_grid(&mut self, el: &ActiveEventLoop) {
        let layout = self.layout();
        if (layout.rows, layout.cols) != self.grid {
            self.grid = (layout.rows, layout.cols);
            let cw = layout.cell_w.max(1.0) as u32;
            let ch = layout.cell_h.max(1.0) as u32;
            for tab in &mut self.tabs {
                tab.session.resize(layout.rows, layout.cols, cw, ch);
            }
            if let Some(w) = &self.window {
                w.request_redraw();
            }
        }
        let _ = el;
    }

    fn new_tab(&mut self, el: &ActiveEventLoop) {
        self.sync_grid(el);
        let (rows, cols) = self.grid;
        let id = self.next_id;
        self.next_id += 1;
        let layout = self.layout();
        let cw = layout.cell_w.max(1.0) as u32;
        let ch = layout.cell_h.max(1.0) as u32;
        match Session::open(id, rows, cols, cw, ch, self.proxy.clone()) {
            Ok(session) => {
                self.tabs.push(Tab { id, session });
                self.active = self.tabs.len() - 1;
                if let Some(w) = &self.window {
                    w.set_title(
                        &self
                            .tabs
                            .last()
                            .map(|t| t.session.title.clone())
                            .unwrap_or_default(),
                    );
                    w.request_redraw();
                }
            }
            Err(e) => eprintln!("failed to spawn shell: {e}"),
        }
    }

    /// Exit after handing the input context back to the system. winit
    /// 0.30.13 can abort if `insertText` arrives while the window is being
    /// torn down with an active composition (upstream #4626).
    fn request_exit(&mut self, el: &ActiveEventLoop) {
        if let Some(w) = &self.window {
            w.set_ime_allowed(false);
        }
        self.preedit.clear();
        el.exit();
    }

    fn close_active(&mut self, el: &ActiveEventLoop) {
        if self.tabs.is_empty() {
            return;
        }
        let idx = self.active.min(self.tabs.len() - 1);
        self.tabs.remove(idx);
        self.selection = None;
        self.press_cell = None;
        if self.tabs.is_empty() {
            self.request_exit(el);
        } else {
            self.active = idx.min(self.tabs.len() - 1);
            self.sync_title();
            if let Some(w) = &self.window {
                w.request_redraw();
            }
        }
    }

    fn select_tab(&mut self, idx: usize) {
        if idx < self.tabs.len() && idx != self.active {
            self.active = idx;
            self.selection = None;
            self.press_cell = None;
            self.sync_title();
            if let Some(w) = &self.window {
                w.request_redraw();
            }
        }
    }

    fn sync_title(&self) {
        if let (Some(w), Some(tab)) = (&self.window, self.tabs.get(self.active)) {
            w.set_title(&tab.session.title);
        }
    }

    fn reset_scroll(&mut self) {
        if let Some(tab) = self.tabs.get_mut(self.active) {
            tab.session.scroll_bottom();
        }
    }

    fn zoom_font(&mut self, delta: f32) {
        let size = (self.font_pt + delta).clamp(9.0, 48.0);
        if (size - self.font_pt).abs() < f32::EPSILON {
            return;
        }
        self.font_pt = size;
        self.font.base_pt = size;
        self.font.set_scale(self.scale);
        self.selection = None;
        self.press_cell = None;
        self.hud = Some((
            format!("font {:.0} pt", size),
            Instant::now() + Duration::from_millis(1200),
        ));
        if let Some(w) = &self.window {
            w.request_redraw();
        }
    }

    fn toggle_theme(&mut self) {
        self.light_theme = !self.light_theme;
        let (theme, window_theme, label) = if self.light_theme {
            (
                Theme::light(),
                winit::window::Theme::Light,
                "light background",
            )
        } else {
            (
                Theme::default(),
                winit::window::Theme::Dark,
                "dark background",
            )
        };
        self.theme = theme;
        self.hud = Some((
            label.to_string(),
            Instant::now() + Duration::from_millis(1200),
        ));
        if let Some(w) = &self.window {
            w.set_theme(Some(window_theme));
            w.request_redraw();
        }
    }

    fn show_hud(&mut self) {
        let p = &self.post;
        self.hud = Some((
            format!(
                "gamma {:.2}    contrast {:.2}    saturation {:.2}    brightness {:.2}",
                p.gamma, p.contrast, p.saturation, p.brightness
            ),
            Instant::now() + Duration::from_millis(1800),
        ));
    }

    fn wake_cursor(&mut self) {
        let was_off = !self.cursor_on;
        self.cursor_on = true;
        self.blink_at = Instant::now() + Duration::from_millis(530);
        if was_off {
            if let Some(w) = &self.window {
                w.request_redraw();
            }
        }
    }

    fn handle_key(&mut self, el: &ActiveEventLoop, event: &winit::event::KeyEvent) {
        self.wake_cursor();
        let mods = self.mods;
        let named = match &event.logical_key {
            Key::Named(n) => Some(*n),
            _ => None,
        };

        if mods.super_key() {
            // Colour-grade controls use physical keys so Option's character
            // remapping (e.g. Option+] = ") can't break them.
            if mods.alt_key() {
                if let PhysicalKey::Code(code) = event.physical_key {
                    let handled = match code {
                        KeyCode::ArrowUp => {
                            self.post.brightness = (self.post.brightness + 0.02).clamp(0.5, 2.0);
                            true
                        }
                        KeyCode::ArrowDown => {
                            self.post.brightness = (self.post.brightness - 0.02).clamp(0.5, 2.0);
                            true
                        }
                        KeyCode::ArrowRight => {
                            self.post.saturation = (self.post.saturation + 0.05).clamp(0.0, 2.0);
                            true
                        }
                        KeyCode::ArrowLeft => {
                            self.post.saturation = (self.post.saturation - 0.05).clamp(0.0, 2.0);
                            true
                        }
                        KeyCode::BracketRight => {
                            self.post.gamma = (self.post.gamma + 0.02).clamp(0.4, 2.4);
                            true
                        }
                        KeyCode::BracketLeft => {
                            self.post.gamma = (self.post.gamma - 0.02).clamp(0.4, 2.4);
                            true
                        }
                        KeyCode::Period => {
                            self.post.contrast = (self.post.contrast + 0.02).clamp(0.5, 2.0);
                            true
                        }
                        KeyCode::Comma => {
                            self.post.contrast = (self.post.contrast - 0.02).clamp(0.5, 2.0);
                            true
                        }
                        KeyCode::Digit0 => {
                            self.post = PostParams::default();
                            true
                        }
                        _ => false,
                    };
                    if handled {
                        self.show_hud();
                        return;
                    }
                }
            }

            // Font zoom: Cmd+= / Cmd+- (Shift for "+" works too).
            if let PhysicalKey::Code(code) = event.physical_key {
                match code {
                    KeyCode::Equal | KeyCode::NumpadAdd => {
                        self.zoom_font(1.0);
                        return;
                    }
                    KeyCode::Minus | KeyCode::NumpadSubtract => {
                        self.zoom_font(-1.0);
                        return;
                    }
                    _ => {}
                }
            }

            // ---- application chords -------------------------------------
            if mods.shift_key() {
                if let PhysicalKey::Code(code) = event.physical_key {
                    if !self.tabs.is_empty() {
                        let n = self.tabs.len();
                        if code == KeyCode::BracketRight {
                            self.select_tab((self.active + 1) % n);
                            return;
                        } else if code == KeyCode::BracketLeft {
                            self.select_tab((self.active + n - 1) % n);
                            return;
                        }
                    }
                }
            }
            if let Some(NamedKey::Tab) = named {
                if mods.shift_key() && !self.tabs.is_empty() {
                    let n = self.tabs.len();
                    self.select_tab((self.active + n - 1) % n);
                }
                return;
            }
            match event.logical_key.to_text() {
                Some("t") | Some("T") => {
                    self.new_tab(el);
                    return;
                }
                Some("l") | Some("L") => {
                    self.toggle_theme();
                    return;
                }
                Some("w") | Some("W") => {
                    self.close_active(el);
                    return;
                }
                Some("q") | Some("Q") => {
                    self.request_exit(el);
                    return;
                }
                Some("c") | Some("C") => {
                    self.copy_selection();
                    return;
                }
                Some("v") | Some("V") => {
                    if let Ok(mut cb) = arboard::Clipboard::new() {
                        if let Ok(text) = cb.get_text() {
                            let bracketed = self
                                .tabs
                                .get(self.active)
                                .map(|t| t.session.bracketed_paste())
                                .unwrap_or(false);
                            let payload = input::paste_payload(&text, bracketed);
                            self.reset_scroll();
                            if let Some(tab) = self.tabs.get_mut(self.active) {
                                tab.session.write(&payload);
                            }
                        }
                    }
                    return;
                }
                Some(s) if s.len() == 1 && s.as_bytes()[0].is_ascii_digit() => {
                    let d = s.as_bytes()[0] - b'0';
                    if d >= 1 && (d as usize) <= self.tabs.len() {
                        self.select_tab(d as usize - 1);
                    }
                    return;
                }
                _ => {}
            }
            return;
        }

        // ---- terminal input ---------------------------------------------
        let app_cursor = self
            .tabs
            .get(self.active)
            .map(|t| t.session.app_cursor())
            .unwrap_or(false);
        if let Some(bytes) = input::encode(event, mods, app_cursor) {
            self.selection = None;
            self.reset_scroll();
            if let Some(tab) = self.tabs.get_mut(self.active) {
                tab.session.write(&bytes);
            }
        }
    }

    fn draw(&mut self) {
        let Some(window) = self.window.clone() else {
            return;
        };
        if self.renderer.is_none() {
            return;
        }
        let sf = window.scale_factor() as f32;
        if (sf - self.scale).abs() > 0.001 {
            self.scale = sf;
            self.font.set_scale(sf);
        }
        let size = window.inner_size();
        if size.width == 0 || size.height == 0 {
            return;
        }
        let needs_resize = self
            .renderer
            .as_ref()
            .map(|r| r.width() != size.width || r.height() != size.height)
            .unwrap_or(false);
        if needs_resize {
            if let Some(r) = self.renderer.as_mut() {
                r.resize(size.width, size.height);
            }
        }
        let layout = self.layout();
        if (layout.rows, layout.cols) != self.grid {
            self.grid = (layout.rows, layout.cols);
            let cw = layout.cell_w.max(1.0) as u32;
            let ch = layout.cell_h.max(1.0) as u32;
            for tab in &mut self.tabs {
                tab.session.resize(layout.rows, layout.cols, cw, ch);
            }
        }

        let ascent = self.font.ascent_at(self.font.px);
        let descent = self.font.descent_at(self.font.px);
        let baseline_offset = ((layout.cell_h - (ascent + descent)) * 0.5 + ascent).round();

        let s = layout.s;
        let mut rects: Vec<RectInstance> = Vec::with_capacity(256);
        let mut texts: Vec<TextInstance> = Vec::with_capacity(512);

        let solid = |r: [f32; 4], c: [f32; 4]| RectInstance {
            rect: r,
            color: c,
            params: [0.0; 4],
            border_color: [0.0; 4],
        };
        let round = |r: [f32; 4], c: [f32; 4], radius: f32| RectInstance {
            rect: r,
            color: c,
            params: [radius, 0.0, 0.0, 0.0],
            border_color: [0.0; 4],
        };
        // Axis-aligned fill with hard edges; used when many rects tile a
        // region (selection) so antialiased edges don't leave seams.
        let exact = |r: [f32; 4], c: [f32; 4]| RectInstance {
            rect: r,
            color: c,
            params: [0.0, 0.0, 1.0, 0.0],
            border_color: [0.0; 4],
        };

        // ---- chrome ----------------------------------------------------
        rects.push(solid([0.0, 0.0, layout.w, layout.tab_h], self.theme.tabbar));
        rects.push(solid(
            [0.0, layout.content_top - s, layout.w, s],
            self.theme.tabbar_line,
        ));

        // ---- tab strip -------------------------------------------------
        let tab_px = (14.5 * s).round();
        let pill_h = layout.tab_h;
        let pill_y = layout.title_h;
        let mut x = 8.0 * s;
        let mut hit_tabs: Vec<(usize, f32, f32)> = Vec::new();
        let mut close_rects: Vec<(usize, f32, f32)> = Vec::new();
        let mut tab_boundaries: Vec<f32> = Vec::new();
        for (i, tab) in self.tabs.iter().enumerate() {
            let label = format!("{}: {}", i + 1, tab.session.title);
            let label_w = self.font.text_width(&label, tab_px);
            let tab_w = (label_w + 38.0 * s).max(80.0 * s);
            let is_active = i == self.active;
            let hovered = i == self.tab_hover;
            if is_active || hovered {
                let bg = if is_active {
                    self.theme.tab_active
                } else {
                    self.theme.tab_hover
                };
                let radius = 6.0 * s;
                // Top corners rounded, bottom corners square: the tab sits
                // flush on the terminal area below it.
                rects.push(round([x, pill_y, tab_w, pill_h], bg, radius));
                rects.push(solid([x, pill_y + pill_h - radius, tab_w, radius], bg));
            }
            // Keep the label colour identical across active/inactive tabs;
            // the pill background alone indicates the active tab.
            let color = self.theme.tab_text;
            let tx = x + 10.0 * s;
            let base = pill_y
                + (pill_h + self.font.ascent_at(tab_px) - self.font.descent_at(tab_px)) * 0.5;
            push_text(
                &mut self.font,
                &mut texts,
                0,
                &label,
                tx.round(),
                base.round(),
                tab_px,
                color,
            );
            // close affordance
            let cx = x + tab_w - 16.0 * s;
            let cy = pill_y + pill_h * 0.5;
            let glyph_px = (15.0 * s).round();
            let gm = self.font.glyph(0, '✕', glyph_px);
            if let Some(g) = gm {
                if g.w > 0.0 {
                    texts.push(TextInstance {
                        rect: [(cx - g.w * 0.5).round(), (cy - g.h * 0.5).round(), g.w, g.h],
                        uv: g.uv,
                        color: if self.close_hover == i {
                            [1.0, 1.0, 1.0, 1.0]
                        } else {
                            color
                        },
                    });
                }
            }
            hit_tabs.push((i, x, x + tab_w));
            close_rects.push((i, cx - 9.0 * s, cx + 9.0 * s));
            if i + 1 < self.tabs.len() {
                tab_boundaries.push(x + tab_w);
            }
            x += tab_w;
        }

        // Faint separators at tab boundaries: a short, centred line that
        // sits just left of the next tab so it never cuts into the active
        // tab's background.
        let div_h = pill_h * 0.6;
        let div_y = pill_y + (pill_h - div_h) * 0.5;
        let div_w = (0.6 * s).max(1.0);
        for bx in tab_boundaries {
            rects.push(solid(
                [bx - div_w - 0.5 * s, div_y, div_w, div_h],
                self.theme.tab_divider,
            ));
        }

        // Separators are drawn after the tabs so they sit between labels, but
        // the selected tab's surface must win: repaint it last so no divider
        // colour is visible on top of it.
        if let Some(&(_, ax0, ax1)) = hit_tabs.iter().find(|(i, _, _)| *i == self.active) {
            let radius = 6.0 * s;
            rects.push(round(
                [ax0, pill_y, ax1 - ax0, pill_h],
                self.theme.tab_active,
                radius,
            ));
            rects.push(solid(
                [ax0, pill_y + pill_h - radius, ax1 - ax0, radius],
                self.theme.tab_active,
            ));
        }

        // plus button
        let plus_size = 16.0 * s;
        let plus_y = layout.title_h + (layout.tab_h - plus_size) * 0.5;
        let plus_x = x + 6.0 * s;
        let plus_rect = [plus_x, plus_y, plus_size, plus_size];
        let plus_bg = if self.plus_hover {
            srgb(0x3d4040, 1.0)
        } else {
            self.theme.plus_bg
        };
        rects.push(RectInstance {
            rect: plus_rect,
            color: plus_bg,
            params: [4.0 * s, 1.0 * s, 0.0, 0.0],
            border_color: self.theme.plus_border,
        });
        let plus_px = (12.0 * s).round();
        let (pw, pbase) = self.ui_text_center("+", plus_px, plus_y, plus_size);
        push_text(
            &mut self.font,
            &mut texts,
            0,
            "+",
            (plus_x + (plus_size - pw) * 0.5).round(),
            pbase,
            plus_px,
            self.theme.plus_text,
        );

        // ---- terminal grid --------------------------------------------
        let mut cursor_cell: Option<(u16, u16, CursorStyle, bool)> = None;
        let mut sb_geom: Option<ScrollbarGeom> = None;
        let sel_range = self
            .selection
            .filter(|_| self.sel_tab == self.active)
            .map(|s| {
                if s.start <= s.end {
                    (s.start, s.end)
                } else {
                    (s.end, s.start)
                }
            });
        if let Some(tab) = self.tabs.get_mut(self.active) {
            let snap = tab.session.terminal.snapshot();
            let rows = snap.rows.min(layout.rows);
            let cols = snap.cols.min(layout.cols);
            for row in 0..rows {
                for col in 0..cols {
                    let cell = &snap.cells[(row * snap.cols + col) as usize];
                    let has_bg = cell.bg != CellColor::Default || cell.inverse();
                    let selected_here =
                        sel_range.is_some_and(|(a, b)| cell_in_selection(row, col, a, b));
                    if cell.text.is_empty()
                        && !has_bg
                        && !cell.underline()
                        && !cell.strike()
                        && !selected_here
                    {
                        continue;
                    }
                    let mut fg = resolve_color(&self.theme, cell.fg, self.theme.fg);
                    let mut bg = resolve_color(&self.theme, cell.bg, self.theme.window_bg);
                    let mut bold = cell.bold();
                    if cell.inverse() {
                        std::mem::swap(&mut fg, &mut bg);
                        bold = false;
                    }
                    let x = layout.pad_l + col as f32 * layout.cell_w;
                    let y = layout.content_top + layout.pad_t + row as f32 * layout.cell_h;
                    if has_bg {
                        // Colour runs set by programs (diff, vim, ls) are
                        // adjacent cells; use hard edges and cover the full
                        // width of wide glyphs so they don't show seams.
                        let wide = cell.text.chars().next().is_some_and(is_wide_char);
                        rects.push(exact(
                            [
                                x,
                                y,
                                layout.cell_w * if wide { 2.0 } else { 1.0 },
                                layout.cell_h,
                            ],
                            bg,
                        ));
                    }
                    if let Some((a, b)) = sel_range {
                        if let Some((run_start, run_end)) = selection_run(row, a, b, cols) {
                            // Draw one merged rect per row at the run start
                            // instead of one rect per cell; per-cell alpha
                            // blending left a grid of seams.
                            if col == run_start {
                                let (mut s_col, mut e_col) = (run_start, run_end);
                                if s_col > 0 && cell_is_wide_tail(snap, row, s_col) {
                                    s_col -= 1;
                                }
                                if cell_is_wide(snap, row, e_col) && e_col + 1 < cols {
                                    e_col += 1;
                                }
                                let rx = layout.pad_l + s_col as f32 * layout.cell_w;
                                let rw = (e_col - s_col + 1) as f32 * layout.cell_w;
                                rects.push(exact([rx, y, rw, layout.cell_h], self.theme.selection));
                            }
                        }
                    }
                    if cell.faint() {
                        fg[0] *= 0.7;
                        fg[1] *= 0.7;
                        fg[2] *= 0.7;
                    }
                    if bold {
                        if let CellColor::Palette(i) = cell.fg {
                            if i < 8 {
                                fg = self.theme.indexed(i + 8);
                            }
                        }
                    }
                    let style = match (bold, cell.italic()) {
                        (true, true) => 3,
                        (true, false) => 1,
                        (false, true) => 2,
                        _ => 0,
                    };
                    let baseline = y + baseline_offset;
                    if !cell.text.is_empty() && !cell.invisible() {
                        if let Some(ch) = cell.text.chars().next() {
                            if ch != ' ' {
                                if let Some(g) = self.font.glyph(style, ch, self.font.px) {
                                    if g.w > 0.0 {
                                        texts.push(TextInstance {
                                            rect: [
                                                (x + g.left).round(),
                                                (baseline - g.top).round(),
                                                g.w,
                                                g.h,
                                            ],
                                            uv: g.uv,
                                            color: fg,
                                        });
                                    }
                                }
                            }
                        }
                    }
                    if cell.underline() {
                        rects.push(solid(
                            [
                                x,
                                (baseline + 2.0 * s).round(),
                                layout.cell_w,
                                (1.2 * s).max(1.0),
                            ],
                            fg,
                        ));
                    }
                    if cell.strike() {
                        rects.push(solid(
                            [
                                x,
                                (baseline - self.font.px * 0.3).round(),
                                layout.cell_w,
                                (1.2 * s).max(1.0),
                            ],
                            fg,
                        ));
                    }
                }
            }
            if let Some((cx, cy)) = snap.cursor {
                // A wide (CJK/emoji) glyph occupies two cells; the block
                // cursor must cover both. If the cursor is on the trailing
                // cell, start it one cell earlier.
                let tail = snap.cursor_wide_tail;
                let col = if tail { cx.saturating_sub(1) } else { cx };
                let wide = tail
                    || snap
                        .cells
                        .get(cy as usize * snap.cols as usize + col as usize)
                        .and_then(|c| c.text.chars().next())
                        .is_some_and(is_wide_char);
                cursor_cell = Some((col, cy, snap.cursor_style, wide));
            }

            // Scrollbar: only when the grid holds more rows than the viewport.
            let total = snap.scroll.total as f32;
            let visible = snap.scroll.len as f32;
            if total > visible && visible > 0.0 {
                let track_y = layout.content_top + layout.pad_t;
                let track_h = layout.rows as f32 * layout.cell_h;
                let thumb_h = (track_h * visible / total).clamp(18.0 * s, track_h);
                let max_offset = (total - visible).max(1.0);
                let frac = (snap.scroll.offset as f32 / max_offset).clamp(0.0, 1.0);
                let thumb_y = track_y + (track_h - thumb_h) * frac;

                // Keep the right edge fixed and grow leftwards on hover/drag.
                let interactive = self.scrollbar_hover || self.scroll_drag.is_some();
                let bar_w = if interactive { 12.0 * s } else { 7.0 * s };
                let bar_x = layout.w - 3.0 * s - bar_w;
                let thumb_color = if interactive {
                    self.theme.scrollbar_thumb_hover
                } else {
                    self.theme.scrollbar_thumb
                };
                rects.push(round(
                    [bar_x, track_y, bar_w, track_h],
                    self.theme.scrollbar_track,
                    bar_w * 0.5,
                ));
                rects.push(round(
                    [bar_x, thumb_y, bar_w, thumb_h],
                    thumb_color,
                    bar_w * 0.5,
                ));
                sb_geom = Some(ScrollbarGeom {
                    track_y,
                    track_h,
                    thumb_y,
                    thumb_h,
                    total,
                    visible,
                });
            }
        }
        self.scrollbar = sb_geom;
        if self.scrollbar.is_none() {
            self.scrollbar_hover = false;
            self.scroll_drag = None;
        }
        if let (true, Some((col, row, style, wide))) = (self.cursor_on && self.focused, cursor_cell)
        {
            let x = layout.pad_l + col as f32 * layout.cell_w;
            let y = layout.content_top + layout.pad_t + row as f32 * layout.cell_h;
            let cover_w = layout.cell_w * if wide { 2.0 } else { 1.0 };
            let color = self.theme.cursor;
            match style {
                CursorStyle::Bar => rects.push(round(
                    [x, y, (2.0 * s).max(1.0), layout.cell_h],
                    color,
                    1.0 * s,
                )),
                CursorStyle::Underline => rects.push(round(
                    [x, y + layout.cell_h - 2.0 * s, cover_w, (2.0 * s).max(1.0)],
                    color,
                    1.0 * s,
                )),
                CursorStyle::Hollow => rects.push(RectInstance {
                    rect: [x, y, cover_w, layout.cell_h],
                    color: [0.0, 0.0, 0.0, 0.0],
                    params: [1.5 * s, (1.5 * s).max(1.0), 0.0, 0.0],
                    border_color: color,
                }),
                CursorStyle::Block => {
                    rects.push(round([x, y, cover_w, layout.cell_h], color, 1.5 * s))
                }
            }
        }

        // Keep the IME candidate window anchored to the terminal cursor and
        // draw the composition text inline while it is being composed.
        if let Some((col, row, _, _)) = cursor_cell {
            let area = (
                col,
                row,
                layout.cell_w.round() as u16,
                layout.cell_h.round() as u16,
            );
            if self.ime_area != Some(area) {
                self.ime_area = Some(area);
                if let Some(w) = &self.window {
                    let x = layout.pad_l + col as f32 * layout.cell_w;
                    let y = layout.content_top + layout.pad_t + row as f32 * layout.cell_h;
                    w.set_ime_cursor_area(
                        PhysicalPosition::new(x.round() as f64, y.round() as f64),
                        PhysicalSize::new(layout.cell_w.max(1.0), layout.cell_h.max(1.0)),
                    );
                }
            }
            if !self.preedit.is_empty() {
                let start_x = layout.pad_l + col as f32 * layout.cell_w;
                let y = layout.content_top + layout.pad_t + row as f32 * layout.cell_h;
                let baseline = y + baseline_offset;
                let mut x = start_x;
                for ch in self.preedit.chars() {
                    if ch != ' ' {
                        if let Some(g) = self.font.glyph(0, ch, self.font.px) {
                            if g.w > 0.0 {
                                texts.push(TextInstance {
                                    rect: [
                                        (x + g.left).round(),
                                        (baseline - g.top).round(),
                                        g.w,
                                        g.h,
                                    ],
                                    uv: g.uv,
                                    color: self.theme.fg,
                                });
                            }
                        }
                    }
                    x += layout.cell_w * if is_wide_char(ch) { 2.0 } else { 1.0 };
                }
                if x > start_x {
                    rects.push(solid(
                        [
                            start_x,
                            (y + layout.cell_h - 2.0 * s).round(),
                            x - start_x,
                            (1.5 * s).max(1.0),
                        ],
                        self.theme.fg,
                    ));
                }
            }
        }

        // ---- HUD ------------------------------------------------------
        if let Some((t, until)) = &self.hud {
            if *until > Instant::now() {
                let hud_px = (12.5 * s).round();
                let tw = self.font.text_width(t, hud_px);
                let pad = 12.0 * s;
                let hw = tw + pad * 2.0;
                let hh = 28.0 * s;
                let hx = layout.w - hw - 18.0 * s;
                let hy = layout.h - hh - 16.0 * s;
                rects.push(round([hx, hy, hw, hh], self.theme.hud_bg, 8.0 * s));
                let base =
                    hy + (hh + self.font.ascent_at(hud_px) - self.font.descent_at(hud_px)) * 0.5;
                push_text(
                    &mut self.font,
                    &mut texts,
                    0,
                    t,
                    (hx + pad).round(),
                    base.round(),
                    hud_px,
                    self.theme.hud_text,
                );
            }
        }

        let uploads = self.font.take_uploads();
        if let Some(r) = self.renderer.as_mut() {
            r.upload_glyphs(uploads);
            r.render(self.theme.window_bg, &rects, &texts, self.post);
        }
        self.hover_hit(layout, &close_rects, plus_rect);
    }

    fn hover_hit(&mut self, layout: Layout, close_rects: &[(usize, f32, f32)], plus: [f32; 4]) {
        let mx = self.mouse.x as f32;
        let my = self.mouse.y as f32;
        let mut plus_hover = false;
        if mx >= plus[0] && mx <= plus[0] + plus[2] && my >= plus[1] && my <= plus[1] + plus[3] {
            plus_hover = true;
        }
        let mut tab_hover = usize::MAX;
        let mut close_hover = usize::MAX;
        let tab_px = (14.5 * layout.s).round();
        let mut x = 8.0 * layout.s;
        for (i, tab) in self.tabs.iter().enumerate() {
            let label = format!("{}: {}", i + 1, tab.session.title);
            let label_w = self.font.text_width(&label, tab_px);
            let tab_w = (label_w + 38.0 * layout.s).max(80.0 * layout.s);
            let pill_h = layout.tab_h;
            let y0 = layout.title_h;
            if my >= y0 && my <= y0 + pill_h && mx >= x && mx <= x + tab_w {
                tab_hover = i;
            }
            x += tab_w;
        }
        for &(i, x0, x1) in close_rects {
            if mx >= x0 && mx <= x1 && my >= layout.title_h && my <= layout.content_top {
                close_hover = i;
            }
        }
        if plus_hover != self.plus_hover
            || tab_hover != self.tab_hover
            || close_hover != self.close_hover
        {
            self.plus_hover = plus_hover;
            self.tab_hover = tab_hover;
            self.close_hover = close_hover;
            if let Some(w) = &self.window {
                w.request_redraw();
            }
        }
    }

    fn scrollbar_contains(&self, layout: &Layout, x: f32, y: f32) -> bool {
        self.scrollbar
            .map(|g| {
                x >= layout.w - 16.0 * layout.s
                    && x <= layout.w
                    && y >= g.track_y
                    && y <= g.track_y + g.track_h
            })
            .unwrap_or(false)
    }

    fn try_begin_scrollbar_drag(&mut self, layout: &Layout, x: f32, y: f32) -> bool {
        if !self.scrollbar_contains(layout, x, y) {
            return false;
        }
        let Some(g) = self.scrollbar else {
            return false;
        };
        let on_thumb = y >= g.thumb_y && y <= g.thumb_y + g.thumb_h;
        let grab = if on_thumb {
            y - g.thumb_y
        } else {
            g.thumb_h * 0.5
        };
        self.selection = None;
        self.press_cell = None;
        self.scrollbar_hover = true;
        self.scroll_drag = Some(ScrollDrag { grab });
        if !on_thumb {
            self.apply_scrollbar_y(y, grab);
        }
        if let Some(w) = &self.window {
            w.focus_window();
            w.request_redraw();
        }
        true
    }

    fn apply_scrollbar_y(&mut self, y: f32, grab: f32) {
        let Some(g) = self.scrollbar else {
            return;
        };
        let max_offset = (g.total - g.visible).max(0.0);
        if max_offset <= 0.0 {
            return;
        }
        let travel = (g.track_h - g.thumb_h).max(1.0);
        let top = (y - g.track_y - grab).clamp(0.0, travel);
        let row = (top / travel * max_offset).round() as u64;
        if let Some(tab) = self.tabs.get_mut(self.active) {
            tab.session.scroll_to(row);
        }
        if let Some(w) = &self.window {
            w.request_redraw();
        }
    }

    fn cell_at(&self, layout: &Layout, x: f32, y: f32) -> Option<(u16, u16)> {
        if self.tabs.is_empty() {
            return None;
        }
        if x < layout.pad_l || y < layout.content_top + layout.pad_t {
            return None;
        }
        let col = ((x - layout.pad_l) / layout.cell_w).floor();
        let row = ((y - layout.content_top - layout.pad_t) / layout.cell_h).floor();
        if col < 0.0 || row < 0.0 {
            return None;
        }
        let (rows, cols) = self.grid;
        if row >= rows as f32 || col >= cols as f32 {
            return None;
        }
        Some((row as u16, col as u16))
    }

    /// Move the shell's line-editor cursor to the clicked cell. This mirrors
    /// Ghostty's "cursor-click-to-move": only active at a semantic prompt
    /// (OSC 133), never while a full-screen program or mouse-tracking app owns
    /// the screen, and it moves with arrow keys so the shell decides the edit.
    fn try_click_move(&mut self, cell: (u16, u16)) {
        let Some(tab) = self.tabs.get_mut(self.active) else {
            return;
        };
        let input_start = tab.session.terminal.input_start();
        let (left, count) = {
            let snap = tab.session.terminal.snapshot();
            if !snap.cursor_at_prompt || snap.mouse_tracking || !snap.scroll.active {
                return;
            }
            let Some((ccol, crow)) = snap.cursor else {
                return;
            };
            let cursor = (crow, ccol);

            // The input line may soft-wrap across several screen rows using
            // the cell (row, col) where the shell reported input start.
            let target = match input_start {
                // A start row below the cursor means the recorded origin is
                // stale (resize/scroll), so only same-row moves are safe.
                Some((scol, srow)) if srow <= crow => {
                    if cell.0 < srow || (cell.0 == srow && cell.1 < scol) {
                        (srow, scol)
                    } else {
                        cell
                    }
                }
                // Without a usable semantic prompt origin only same-row moves
                // are safe.
                _ => {
                    if cell.0 != crow {
                        return;
                    }
                    cell
                }
            };
            if target == cursor {
                return;
            }
            if target < cursor {
                (true, count_input_cells(snap, target, cursor, false))
            } else {
                (false, count_input_cells(snap, cursor, target, true))
            }
        };
        if count == 0 {
            return;
        }
        let app_cursor = tab.session.app_cursor();
        let seq: &[u8] = match (left, app_cursor) {
            (true, true) => b"\x1bOD",
            (true, false) => b"\x1b[D",
            (false, true) => b"\x1bOC",
            (false, false) => b"\x1b[C",
        };
        let mut bytes = Vec::with_capacity(count as usize * seq.len());
        for _ in 0..count {
            bytes.extend_from_slice(seq);
        }
        // The shell redraws once per arrow key. Hold frames until its output
        // settles so the cursor jumps straight to the target instead of
        // stepping across every intermediate cell.
        self.click_move_until = Some(Instant::now() + Duration::from_millis(400));
        self.pty_redraw_deadline = None;
        self.pty_redraw_cap = None;
        tab.session.write(&bytes);
        if let Some(w) = &self.window {
            w.request_redraw();
        }
    }

    fn copy_selection(&mut self) {
        let Some(sel) = self.selection else {
            return;
        };
        if self.sel_tab != self.active || self.tabs.is_empty() {
            return;
        }
        let (a, b) = if sel.start <= sel.end {
            (sel.start, sel.end)
        } else {
            (sel.end, sel.start)
        };
        let text = {
            let snap = self.tabs[self.active].session.terminal.snapshot();
            let cols = snap.cols;
            let rows = snap.rows;
            let mut out = String::new();
            for r in a.0..=b.0.min(rows.saturating_sub(1)) {
                let c0 = if r == a.0 { a.1 } else { 0 };
                let c1 = if r == b.0 {
                    b.1.min(cols.saturating_sub(1))
                } else {
                    cols.saturating_sub(1)
                };
                let mut line = String::new();
                for c in c0..=c1.min(cols.saturating_sub(1)) {
                    let cell = &snap.cells[(r as usize) * (cols as usize) + c as usize];
                    line.push_str(&cell.text);
                }
                out.push_str(line.trim_end());
                if r != b.0 {
                    out.push('\n');
                }
            }
            out
        };
        if !text.is_empty() {
            if let Ok(mut cb) = arboard::Clipboard::new() {
                let _ = cb.set_text(text);
            }
        }
    }

    fn ui_text_center(&mut self, text: &str, px: f32, top: f32, height: f32) -> (f32, f32) {
        let w = self.font.text_width(text, px);
        let base = top + (height + self.font.ascent_at(px) - self.font.descent_at(px)) * 0.5;
        (w, base.round())
    }

    fn on_click(&mut self, el: &ActiveEventLoop) {
        let layout = self.layout();
        let mx = self.mouse.x as f32;
        let my = self.mouse.y as f32;

        if self.try_begin_scrollbar_drag(&layout, mx, my) {
            return;
        }

        if my < layout.title_h {
            #[cfg(target_os = "macos")]
            {
                if let Some(w) = &self.window {
                    let _ = w.drag_window();
                }
            }
            return;
        }
        if my < layout.content_top {
            let tab_px = (14.5 * layout.s).round();
            let mut x = 8.0 * layout.s;
            let mut action: Option<(u8, usize)> = None;
            for (i, tab) in self.tabs.iter().enumerate() {
                let label = format!("{}: {}", i + 1, tab.session.title);
                let label_w = self.font.text_width(&label, tab_px);
                let tab_w = (label_w + 38.0 * layout.s).max(80.0 * layout.s);
                let close_cx = x + tab_w - 16.0 * layout.s;
                if mx >= x && mx <= x + tab_w {
                    if (mx - close_cx).abs() <= 9.0 * layout.s {
                        action = Some((1, i));
                    } else {
                        action = Some((0, i));
                    }
                    break;
                }
                x += tab_w;
            }
            let plus_size = 16.0 * layout.s;
            let plus_y = layout.title_h + (layout.tab_h - plus_size) * 0.5;
            let plus_x = x + 6.0 * layout.s;
            if action.is_none()
                && mx >= plus_x
                && mx <= plus_x + plus_size
                && my >= plus_y
                && my <= plus_y + plus_size
            {
                self.new_tab(el);
                return;
            }
            match action {
                Some((1, i)) => {
                    self.active = i;
                    self.close_active(el);
                }
                Some((0, i)) => self.select_tab(i),
                _ => {}
            }
            return;
        }
        if let Some(cell) = self.cell_at(&layout, mx, my) {
            // Arm a potential drag; the selection is only materialised once the
            // mouse actually moves to a different cell. A simple click must not
            // flash the selection highlight.
            self.selection = None;
            self.press_cell = Some(cell);
            self.sel_tab = self.active;
        } else {
            self.selection = None;
            self.press_cell = None;
        }
        if let Some(w) = &self.window {
            w.focus_window();
            w.request_redraw();
        }
    }

    fn on_wheel(&mut self, delta: MouseScrollDelta) {
        let cell_h = self.layout().cell_h;
        let lines = match delta {
            MouseScrollDelta::LineDelta(_, y) => y,
            MouseScrollDelta::PixelDelta(p) => (p.y as f32) / cell_h,
        };
        let step = (lines * 2.0).round() as i32;
        if step == 0 {
            return;
        }
        self.selection = None;
        if let Some(tab) = self.tabs.get_mut(self.active) {
            tab.session.scroll_lines(step);
            if let Some(w) = &self.window {
                w.request_redraw();
            }
        }
    }
}

struct Layout {
    w: f32,
    h: f32,
    s: f32,
    title_h: f32,
    tab_h: f32,
    content_top: f32,
    pad_l: f32,
    pad_t: f32,
    cell_w: f32,
    cell_h: f32,
    cols: u16,
    rows: u16,
}

/// Horizontal span of selected cells in `row`, or None when the row is not
/// selected at all.
fn selection_run(
    row: u16,
    (sr, sc): (u16, u16),
    (er, ec): (u16, u16),
    cols: u16,
) -> Option<(u16, u16)> {
    if cols == 0 || row < sr || row > er {
        return None;
    }
    let last = cols - 1;
    let (a, b) = if sr == er {
        (sc, ec)
    } else if row == sr {
        (sc, last)
    } else if row == er {
        (0, ec)
    } else {
        (0, last)
    };
    let a = a.min(last);
    let b = b.min(last);
    (a <= b).then_some((a, b))
}

fn cell_is_wide(snap: &Snapshot, row: u16, col: u16) -> bool {
    snap.cells
        .get(row as usize * snap.cols as usize + col as usize)
        .and_then(|c| c.text.chars().next())
        .is_some_and(is_wide_char)
}

fn cell_is_wide_tail(snap: &Snapshot, row: u16, col: u16) -> bool {
    snap.cells
        .get(row as usize * snap.cols as usize + col as usize)
        .is_some_and(|c| c.text.is_empty())
        && col > 0
        && cell_is_wide(snap, row, col - 1)
}

fn cell_in_selection(row: u16, col: u16, (sr, sc): (u16, u16), (er, ec): (u16, u16)) -> bool {
    if row < sr || row > er {
        return false;
    }
    if sr == er {
        col >= sc && col <= ec
    } else if row == sr {
        col >= sc
    } else if row == er {
        col <= ec
    } else {
        true
    }
}

fn resolve_color(theme: &Theme, c: CellColor, default: [f32; 4]) -> [f32; 4] {
    match c {
        CellColor::Default => default,
        CellColor::Palette(i) => theme.indexed(i),
        CellColor::Rgb(r, g, b) => [r as f32 / 255.0, g as f32 / 255.0, b as f32 / 255.0, 1.0],
    }
}

#[allow(clippy::too_many_arguments)]
fn push_text(
    font: &mut FontSet,
    texts: &mut Vec<TextInstance>,
    style: u8,
    text: &str,
    x: f32,
    baseline: f32,
    px: f32,
    color: [f32; 4],
) {
    let mut gx = x;
    let adv = font.advance_at(px).round().max(1.0);
    for ch in text.chars() {
        if ch == ' ' {
            gx += adv;
            continue;
        }
        if let Some(g) = font.glyph(style, ch, px) {
            if g.w > 0.0 {
                texts.push(TextInstance {
                    rect: [(gx + g.left).round(), (baseline - g.top).round(), g.w, g.h],
                    uv: g.uv,
                    color,
                });
            }
        }
        gx += adv;
    }
}

impl ApplicationHandler<Msg> for Lumen {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if self.window.is_some() {
            return;
        }
        let attrs = Window::default_attributes()
            .with_title("zsh")
            .with_inner_size(LogicalSize::new(1080.0, 720.0))
            .with_min_inner_size(LogicalSize::new(560.0, 360.0))
            .with_resizable(true);

        let window = match event_loop.create_window(attrs) {
            Ok(w) => Arc::new(w),
            Err(e) => {
                eprintln!("failed to create window: {e}");
                event_loop.exit();
                return;
            }
        };
        window.set_theme(Some(winit::window::Theme::Dark));
        // Required for CJK/IME input: without this winit never receives
        // preedit or commit events from the system input method.
        window.set_ime_allowed(true);
        self.scale = window.scale_factor() as f32;
        self.font.set_scale(self.scale);
        self.renderer = Some(Renderer::new(window.clone()));
        self.window = Some(window.clone());
        window.focus_window();
        self.sync_grid(event_loop);
        self.new_tab(event_loop);
        window.request_redraw();
    }

    fn window_event(&mut self, event_loop: &ActiveEventLoop, _id: WindowId, event: WindowEvent) {
        match event {
            WindowEvent::CloseRequested => self.request_exit(event_loop),
            WindowEvent::Resized(size) => {
                self.selection = None;
                self.press_cell = None;
                self.scroll_drag = None;
                self.scrollbar_hover = false;
                if let Some(r) = &mut self.renderer {
                    r.resize(size.width.max(1), size.height.max(1));
                }
                self.sync_grid(event_loop);
                if let Some(w) = &self.window {
                    w.request_redraw();
                }
            }
            WindowEvent::ScaleFactorChanged { scale_factor, .. } => {
                self.scale = scale_factor as f32;
                self.font.set_scale(self.scale);
                self.sync_grid(event_loop);
                if let Some(w) = &self.window {
                    w.request_redraw();
                }
            }
            WindowEvent::ModifiersChanged(m) => {
                self.mods = m.state();
            }
            WindowEvent::Focused(f) => {
                self.focused = f;
                self.press_cell = None;
                self.scroll_drag = None;
                self.scrollbar_hover = false;
                self.cursor_on = true;
                self.blink_at = Instant::now() + Duration::from_millis(530);
                if let Some(w) = &self.window {
                    w.request_redraw();
                }
            }
            WindowEvent::CursorMoved { position, .. } => {
                self.mouse = position;
                let layout = self.layout();
                if let Some(drag) = self.scroll_drag {
                    self.scrollbar_hover = true;
                    self.apply_scrollbar_y(position.y as f32, drag.grab);
                    return;
                }
                let sb_hover =
                    self.scrollbar_contains(&layout, position.x as f32, position.y as f32);
                if sb_hover != self.scrollbar_hover {
                    self.scrollbar_hover = sb_hover;
                    if let Some(w) = &self.window {
                        w.request_redraw();
                    }
                }
                if let Some(start) = self.press_cell {
                    if let Some(cell) = self.cell_at(&layout, position.x as f32, position.y as f32)
                    {
                        let mut changed = false;
                        match &mut self.selection {
                            Some(sel) => {
                                if sel.end != cell {
                                    sel.end = cell;
                                    changed = true;
                                }
                            }
                            None => {
                                if cell != start {
                                    self.selection = Some(Selection { start, end: cell });
                                    changed = true;
                                }
                            }
                        }
                        if changed {
                            if let Some(w) = &self.window {
                                w.request_redraw();
                            }
                        }
                    }
                }
                let mut close_rects = Vec::new();
                let tab_px = (14.5 * layout.s).round();
                let mut x = 8.0 * layout.s;
                for (i, tab) in self.tabs.iter().enumerate() {
                    let label = format!("{}: {}", i + 1, tab.session.title);
                    let label_w = self.font.text_width(&label, tab_px);
                    let tab_w = (label_w + 38.0 * layout.s).max(80.0 * layout.s);
                    let cx = x + tab_w - 16.0 * layout.s;
                    close_rects.push((i, cx - 9.0 * layout.s, cx + 9.0 * layout.s));
                    x += tab_w;
                }
                let plus_size = 16.0 * layout.s;
                let plus_y = layout.title_h + (layout.tab_h - plus_size) * 0.5;
                let plus_x = x + 6.0 * layout.s;
                let plus = [plus_x, plus_y, plus_size, plus_size];
                self.hover_hit(layout, &close_rects, plus);
            }
            WindowEvent::MouseInput {
                state: ElementState::Pressed,
                button: MouseButton::Left,
                ..
            } => {
                self.on_click(event_loop);
            }
            WindowEvent::MouseInput {
                state: ElementState::Released,
                button: MouseButton::Left,
                ..
            } => {
                if self.scroll_drag.take().is_some() {
                    if let Some(w) = &self.window {
                        w.request_redraw();
                    }
                    return;
                }
                let pressed = self.press_cell.take();
                if self.selection.is_none() {
                    if let Some(cell) = pressed {
                        self.try_click_move(cell);
                    }
                }
                if let Some(w) = &self.window {
                    w.request_redraw();
                }
            }
            WindowEvent::MouseWheel { delta, .. } => {
                self.on_wheel(delta);
            }
            WindowEvent::KeyboardInput { event, .. } => {
                if event.state == ElementState::Pressed {
                    self.handle_key(event_loop, &event);
                }
            }
            WindowEvent::Ime(ime) => match ime {
                Ime::Commit(text) => {
                    if !text.is_empty() {
                        self.preedit.clear();
                        self.wake_cursor();
                        self.selection = None;
                        self.reset_scroll();
                        if let Some(tab) = self.tabs.get_mut(self.active) {
                            tab.session.write(text.as_bytes());
                        }
                    }
                }
                Ime::Preedit(text, _) => {
                    if self.preedit != text {
                        self.preedit = text;
                        if let Some(w) = &self.window {
                            w.request_redraw();
                        }
                    }
                }
                Ime::Disabled if !self.preedit.is_empty() => {
                    self.preedit.clear();
                    if let Some(w) = &self.window {
                        w.request_redraw();
                    }
                }
                _ => {}
            },
            WindowEvent::RedrawRequested => {
                self.draw();
            }
            _ => {}
        }
    }

    fn user_event(&mut self, event_loop: &ActiveEventLoop, event: Msg) {
        match event {
            Msg::Data(id, bytes) => {
                if let Some(tab) = self.tabs.iter_mut().find(|t| t.id == id) {
                    tab.session.process(&bytes);
                }
                // Shell line editors may redraw a wrapped command using
                // several short PTY writes. Debounce on the last write so the
                // intermediate cursor positions are not shown as flicker.
                // Click-to-move redraws once per arrow key, so it waits for a
                // longer quiet period (capped so output is never stalled).
                let now = Instant::now();
                let quiet = if self.click_move_until.is_some_and(|t| t > now) {
                    Duration::from_millis(60)
                } else {
                    Duration::from_millis(8)
                };
                self.pty_redraw_deadline = Some(now + quiet);
                if self.pty_redraw_cap.is_none() {
                    self.pty_redraw_cap = Some(now + Duration::from_millis(250));
                }
            }
            Msg::Exited(id) => {
                if let Some(idx) = self.tabs.iter().position(|t| t.id == id) {
                    self.tabs.remove(idx);
                    if idx == self.active {
                        if !self.tabs.is_empty() {
                            self.active = idx.min(self.tabs.len() - 1);
                        }
                    } else if idx < self.active {
                        self.active -= 1;
                    }
                    if self.tabs.is_empty() {
                        self.request_exit(event_loop);
                    }
                    if let Some(w) = &self.window {
                        w.request_redraw();
                    }
                }
            }
        }
    }

    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        let now = Instant::now();
        let mut next = now + Duration::from_millis(530);
        if let Some(deadline) = self.pty_redraw_deadline {
            let due = self
                .pty_redraw_cap
                .map_or(deadline, |cap| deadline.min(cap));
            if now >= due {
                self.pty_redraw_deadline = None;
                self.pty_redraw_cap = None;
                if let Some(w) = &self.window {
                    w.request_redraw();
                }
            } else {
                next = next.min(due);
            }
        }
        if now >= self.blink_at {
            self.cursor_on = !self.cursor_on;
            self.blink_at = now + Duration::from_millis(530);
            if let Some(w) = &self.window {
                w.request_redraw();
            }
        }
        next = next.min(self.blink_at);
        if let Some((_, until)) = &self.hud {
            if *until > now && *until < next {
                next = *until;
            }
        }
        event_loop.set_control_flow(ControlFlow::WaitUntil(next));
    }
}

/// Characters that occupy two terminal cells, used while advancing the IME
/// composition preview (the grid itself positions cells directly).
fn is_wide_char(ch: char) -> bool {
    matches!(ch as u32,
        0x1100..=0x115F
        | 0x2E80..=0xA4CF
        | 0xAC00..=0xD7A3
        | 0xF900..=0xFAFF
        | 0xFE30..=0xFE4F
        | 0xFF00..=0xFF60
        | 0xFFE0..=0xFFE6
        | 0x1F300..=0x1F64F
        | 0x1F900..=0x1F9FF
        | 0x20000..=0x3FFFD)
}

/// Count the typed cells along the shell input line from `from` to `to` in
/// row-major order. `from` is included when `inclusive_end` is false and
/// excluded otherwise; the reverse applies to `to`. Empty cells (padding,
/// wide-character tails) do not move the shell cursor.
fn count_input_cells(
    snap: &Snapshot,
    from: (u16, u16),
    to: (u16, u16),
    inclusive_end: bool,
) -> u32 {
    if to < from {
        return 0;
    }
    let cols = snap.cols as usize;
    let last_col = snap.cols.saturating_sub(1) as i32;
    let mut count = 0u32;
    let mut row = from.0;
    loop {
        let c0 = if row == from.0 { from.1 as i32 } else { 0 };
        let c1 = if row == to.0 {
            if inclusive_end {
                to.1 as i32
            } else {
                to.1 as i32 - 1
            }
        } else {
            last_col
        };
        let mut col = c0.max(0);
        while col <= c1.min(last_col) {
            let idx = row as usize * cols + col as usize;
            if idx < snap.cells.len() && !snap.cells[idx].text.is_empty() {
                count += 1;
            }
            col += 1;
        }
        if row == to.0 {
            break;
        }
        row += 1;
    }
    count
}

fn main() {
    let event_loop = EventLoop::<Msg>::with_user_event()
        .build()
        .expect("event loop");
    let proxy = event_loop.create_proxy();
    let mut app = Lumen::new(proxy);
    event_loop.run_app(&mut app).expect("run app");
}
