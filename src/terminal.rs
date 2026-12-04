//! Terminal core.
//!
//! On macOS this wraps the official `libghostty-vt` C library (the standalone
//! VT engine extracted from Ghostty). The renderer only ever sees the
//! backend-neutral `Snapshot` below, which keeps the wgpu layer portable and
//! makes it possible to plug in another VT core later.

use std::ffi::c_void;
use std::mem::{size_of, MaybeUninit};
use std::os::raw::c_int;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};

pub const FLAG_BOLD: u16 = 1 << 0;
pub const FLAG_ITALIC: u16 = 1 << 1;
pub const FLAG_FAINT: u16 = 1 << 2;
pub const FLAG_INVERSE: u16 = 1 << 4;
pub const FLAG_INVISIBLE: u16 = 1 << 5;
pub const FLAG_STRIKE: u16 = 1 << 6;
pub const FLAG_UNDERLINE_MASK: u16 = 0x7 << 8;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum CellColor {
    #[default]
    Default,
    Palette(u8),
    Rgb(u8, u8, u8),
}

#[derive(Clone, Debug, Default)]
pub struct CellView {
    pub text: String,
    pub fg: CellColor,
    pub bg: CellColor,
    pub flags: u16,
}

impl CellView {
    pub fn underline(&self) -> bool {
        self.flags & FLAG_UNDERLINE_MASK != 0
    }
    pub fn bold(&self) -> bool {
        self.flags & FLAG_BOLD != 0
    }
    pub fn italic(&self) -> bool {
        self.flags & FLAG_ITALIC != 0
    }
    pub fn faint(&self) -> bool {
        self.flags & FLAG_FAINT != 0
    }
    pub fn inverse(&self) -> bool {
        self.flags & FLAG_INVERSE != 0
    }
    pub fn invisible(&self) -> bool {
        self.flags & FLAG_INVISIBLE != 0
    }
    pub fn strike(&self) -> bool {
        self.flags & FLAG_STRIKE != 0
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum CursorStyle {
    #[default]
    Block,
    Bar,
    Underline,
    Hollow,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct ScrollInfo {
    pub offset: u64,
    pub total: u64,
    pub len: u64,
    pub active: bool,
}

/// Mouse reporting modes requested by the application (DECSET 1000/1002/1003
/// plus the 1005/1006/1015 encodings).
#[derive(Clone, Copy, Debug, Default)]
pub struct MouseModes {
    pub tracking: bool,
    pub button_motion: bool,
    pub any_motion: bool,
    pub sgr: bool,
    pub utf8: bool,
    pub urxvt: bool,
}

#[derive(Clone, Debug, Default)]
pub struct Snapshot {
    pub cols: u16,
    pub rows: u16,
    pub cells: Vec<CellView>,
    pub cursor: Option<(u16, u16)>,
    /// True when the cursor sits on the trailing cell of a wide glyph.
    pub cursor_wide_tail: bool,
    pub cursor_style: CursorStyle,
    pub cursor_at_prompt: bool,
    pub mouse_tracking: bool,
    pub scroll: ScrollInfo,
}

/// Where the current shell input line starts on screen, reported by the
/// semantic-prompt integration. Stored in atomics because the VT library
/// invokes the callback through a raw userdata pointer.
#[derive(Default)]
struct PromptState {
    valid: AtomicBool,
    pos: AtomicU32,
}

impl PromptState {
    fn set(&self, col: u16, row: u16) {
        self.pos
            .store(((row as u32) << 16) | col as u32, Ordering::Relaxed);
        self.valid.store(true, Ordering::Relaxed);
    }

    fn clear(&self) {
        self.valid.store(false, Ordering::Relaxed);
    }

    fn get(&self) -> Option<(u16, u16)> {
        if !self.valid.load(Ordering::Relaxed) {
            return None;
        }
        let v = self.pos.load(Ordering::Relaxed);
        Some(((v & 0xffff) as u16, (v >> 16) as u16))
    }
}

extern "C" fn on_semantic_prompt(
    term: *mut c_void,
    userdata: *mut c_void,
    event: *const ffi::SemanticPrompt,
) {
    if term.is_null() || userdata.is_null() || event.is_null() {
        return;
    }
    let state = unsafe { &*(userdata as *const PromptState) };
    let kind = unsafe { (*event).kind };
    if kind != ffi::SEMANTIC_INPUT_START {
        state.clear();
        return;
    }
    let mut x: u16 = 0;
    let mut y: u16 = 0;
    unsafe {
        let ok_x =
            ffi::ghostty_terminal_get(term, ffi::DATA_CURSOR_X, &mut x as *mut u16 as *mut c_void)
                == ffi::SUCCESS;
        let ok_y =
            ffi::ghostty_terminal_get(term, ffi::DATA_CURSOR_Y, &mut y as *mut u16 as *mut c_void)
                == ffi::SUCCESS;
        if ok_x && ok_y {
            state.set(x, y);
        } else {
            state.clear();
        }
    }
}

pub struct Terminal {
    term: *mut c_void,
    render: *mut c_void,
    row_iter: *mut c_void,
    cells_iter: *mut c_void,
    snap: Snapshot,
    prompt: Box<PromptState>,
    dirty: bool,
    rows: u16,
    cols: u16,
    fallback_title: String,
}

impl Terminal {
    pub fn new(cols: u16, rows: u16, cell_w: u32, cell_h: u32, title: String) -> Option<Self> {
        let cols = cols.max(2);
        let rows = rows.max(2);
        unsafe {
            let mut term = std::ptr::null_mut();
            if ffi::ghostty_terminal_new(std::ptr::null(), &mut term, cols, rows) != ffi::SUCCESS {
                return None;
            }
            let mut render = std::ptr::null_mut();
            if ffi::ghostty_render_state_new(std::ptr::null(), &mut render) != ffi::SUCCESS {
                ffi::ghostty_terminal_free(term);
                return None;
            }
            let mut row_iter = std::ptr::null_mut();
            if ffi::ghostty_render_state_row_iterator_new(std::ptr::null(), &mut row_iter)
                != ffi::SUCCESS
            {
                ffi::ghostty_render_state_free(render);
                ffi::ghostty_terminal_free(term);
                return None;
            }
            let mut cells_iter = std::ptr::null_mut();
            if ffi::ghostty_render_state_row_cells_new(std::ptr::null(), &mut cells_iter)
                != ffi::SUCCESS
            {
                ffi::ghostty_render_state_row_iterator_free(row_iter);
                ffi::ghostty_render_state_free(render);
                ffi::ghostty_terminal_free(term);
                return None;
            }

            // A generous line limit; byte limit stays at the library default.
            let max_lines: usize = 20_000;
            ffi::ghostty_terminal_set(
                term,
                ffi::OPT_SCROLLBACK_MAX_LINES,
                &max_lines as *const usize as *const c_void,
            );
            ffi::ghostty_terminal_resize(term, cols, rows, cell_w.max(1), cell_h.max(1));

            let prompt = Box::new(PromptState::default());
            let userdata = &*prompt as *const PromptState as *mut c_void;
            ffi::ghostty_terminal_set(term, ffi::OPT_USERDATA, userdata);
            // The C API takes the callback pointer itself (see the
            // `(const void*)on_bell` example in terminal.h), not the address
            // of a function-pointer variable.
            let callback = on_semantic_prompt as ffi::SemanticPromptFn as *const c_void;
            ffi::ghostty_terminal_set(term, ffi::OPT_SEMANTIC_PROMPT, callback);

            let mut s = Self {
                term,
                render,
                row_iter,
                cells_iter,
                prompt,
                snap: Snapshot {
                    cols,
                    rows,
                    ..Default::default()
                },
                dirty: true,
                rows,
                cols,
                fallback_title: title,
            };
            s.refresh();
            Some(s)
        }
    }

    pub fn feed(&mut self, bytes: &[u8]) {
        unsafe {
            ffi::ghostty_terminal_vt_write(self.term, bytes.as_ptr(), bytes.len());
        }
        self.dirty = true;
    }

    pub fn resize(&mut self, cols: u16, rows: u16, cell_w: u32, cell_h: u32) {
        let cols = cols.max(2);
        let rows = rows.max(2);
        if (cols, rows) == (self.cols, self.rows) {
            return;
        }
        self.cols = cols;
        self.rows = rows;
        unsafe {
            ffi::ghostty_terminal_resize(self.term, cols, rows, cell_w.max(1), cell_h.max(1));
        }
        self.dirty = true;
    }

    pub fn scroll_lines(&mut self, lines: i32) {
        if lines == 0 {
            return;
        }
        unsafe {
            let behavior = ffi::ScrollViewport {
                tag: ffi::SCROLL_DELTA,
                value: ffi::ScrollValue {
                    delta: -(lines as isize),
                },
            };
            ffi::ghostty_terminal_scroll_viewport(self.term, behavior);
        }
        self.dirty = true;
    }

    pub fn scroll_to(&mut self, row: u64) {
        unsafe {
            let behavior = ffi::ScrollViewport {
                tag: ffi::SCROLL_ROW,
                value: ffi::ScrollValue { row: row as usize },
            };
            ffi::ghostty_terminal_scroll_viewport(self.term, behavior);
        }
        self.dirty = true;
    }

    pub fn scroll_bottom(&mut self) {
        unsafe {
            let behavior = ffi::ScrollViewport {
                tag: ffi::SCROLL_BOTTOM,
                value: ffi::ScrollValue { delta: 0 },
            };
            ffi::ghostty_terminal_scroll_viewport(self.term, behavior);
        }
        self.dirty = true;
    }

    /// Title explicitly set by the application via OSC 0/2, if any.
    pub fn explicit_title(&self) -> Option<String> {
        unsafe {
            let mut s = ffi::GhosttyString {
                ptr: std::ptr::null(),
                len: 0,
            };
            if ffi::ghostty_terminal_get(
                self.term,
                ffi::DATA_TITLE,
                &mut s as *mut _ as *mut c_void,
            ) == ffi::SUCCESS
                && s.len > 0
                && !s.ptr.is_null()
            {
                let bytes = std::slice::from_raw_parts(s.ptr, s.len);
                if let Ok(t) = std::str::from_utf8(bytes) {
                    return Some(t.to_string());
                }
            }
            None
        }
    }

    pub fn title(&self) -> String {
        self.explicit_title()
            .unwrap_or_else(|| self.fallback_title.clone())
    }

    /// Raw current working directory reported by the shell (OSC 7 / OSC 9 /
    /// OSC 1337), stored verbatim by the VT core.
    pub fn pwd(&self) -> Option<String> {
        unsafe {
            let mut s = ffi::GhosttyString {
                ptr: std::ptr::null(),
                len: 0,
            };
            if ffi::ghostty_terminal_get(self.term, ffi::DATA_PWD, &mut s as *mut _ as *mut c_void)
                == ffi::SUCCESS
                && s.len > 0
                && !s.ptr.is_null()
            {
                let bytes = std::slice::from_raw_parts(s.ptr, s.len);
                return Some(String::from_utf8_lossy(bytes).into_owned());
            }
            None
        }
    }

    pub fn mouse_modes(&self) -> MouseModes {
        let normal = self.mode(1000);
        let button = self.mode(1002);
        let any = self.mode(1003);
        MouseModes {
            tracking: normal || button || any,
            button_motion: button,
            any_motion: any,
            sgr: self.mode(1006),
            utf8: self.mode(1005),
            urxvt: self.mode(1015),
        }
    }

    pub fn app_cursor(&self) -> bool {
        self.mode(ffi::MODE_CURSOR_KEYS)
    }

    pub fn bracketed_paste(&self) -> bool {
        self.mode(ffi::MODE_BRACKETED_PASTE)
    }

    fn mode(&self, mode: u16) -> bool {
        unsafe {
            let mut cfg = ffi::ModeConfig { mode, value: false };
            if ffi::ghostty_terminal_get(
                self.term,
                ffi::DATA_MODE,
                &mut cfg as *mut _ as *mut c_void,
            ) == ffi::SUCCESS
            {
                cfg.value
            } else {
                false
            }
        }
    }

    pub fn snapshot(&mut self) -> &Snapshot {
        if self.dirty {
            self.refresh();
            self.dirty = false;
        }
        &self.snap
    }

    /// Screen position (column, row) where the current shell input starts.
    pub fn input_start(&self) -> Option<(u16, u16)> {
        self.prompt.get()
    }

    fn refresh(&mut self) {
        unsafe {
            if ffi::ghostty_render_state_update(self.render, self.term) != ffi::SUCCESS {
                return;
            }

            let mut cols: u16 = self.cols;
            let mut rows: u16 = self.rows;
            ffi::ghostty_render_state_get(
                self.render,
                ffi::RS_COLS,
                &mut cols as *mut u16 as *mut c_void,
            );
            ffi::ghostty_render_state_get(
                self.render,
                ffi::RS_ROWS,
                &mut rows as *mut u16 as *mut c_void,
            );
            self.cols = cols.max(1);
            self.rows = rows.max(1);

            let mut cursor = ffi::RenderStateCursor {
                size: size_of::<ffi::RenderStateCursor>(),
                ..Default::default()
            };
            ffi::ghostty_render_state_get(
                self.render,
                ffi::RS_CURSOR,
                &mut cursor as *mut _ as *mut c_void,
            );
            self.snap.cursor = if cursor.visible && cursor.viewport_has_value {
                Some((cursor.viewport_x, cursor.viewport_y))
            } else {
                None
            };
            self.snap.cursor_wide_tail = cursor.wide_tail;
            let mut at_prompt = false;
            if ffi::ghostty_terminal_get(
                self.term,
                ffi::DATA_CURSOR_AT_PROMPT,
                &mut at_prompt as *mut bool as *mut c_void,
            ) == ffi::SUCCESS
            {
                self.snap.cursor_at_prompt = at_prompt;
            }
            let mut mouse_tracking = false;
            if ffi::ghostty_terminal_get(
                self.term,
                ffi::DATA_MOUSE_TRACKING,
                &mut mouse_tracking as *mut bool as *mut c_void,
            ) == ffi::SUCCESS
            {
                self.snap.mouse_tracking = mouse_tracking;
            }
            self.snap.cursor_style = match cursor.visual_style {
                ffi::CURSOR_BAR => CursorStyle::Bar,
                ffi::CURSOR_UNDERLINE => CursorStyle::Underline,
                ffi::CURSOR_HOLLOW => CursorStyle::Hollow,
                _ => CursorStyle::Block,
            };

            let mut scrollbar = ffi::Scrollbar::default();
            if ffi::ghostty_terminal_get(
                self.term,
                ffi::DATA_SCROLLBAR,
                &mut scrollbar as *mut _ as *mut c_void,
            ) == ffi::SUCCESS
            {
                self.snap.scroll.offset = scrollbar.offset;
                self.snap.scroll.total = scrollbar.total;
                self.snap.scroll.len = scrollbar.len;
            }
            let mut active = false;
            if ffi::ghostty_terminal_get(
                self.term,
                ffi::DATA_VIEWPORT_ACTIVE,
                &mut active as *mut bool as *mut c_void,
            ) == ffi::SUCCESS
            {
                self.snap.scroll.active = active;
            }

            self.snap.cols = cols;
            self.snap.rows = rows;
            let total = self.snap.cols as usize * self.snap.rows as usize;
            self.snap.cells.clear();
            self.snap.cells.resize_with(total, CellView::default);

            let mut iter_handle = self.row_iter;
            ffi::ghostty_render_state_get(
                self.render,
                ffi::RS_ROW_ITERATOR,
                &mut iter_handle as *mut _ as *mut c_void,
            );
            self.row_iter = iter_handle;

            let mut row: usize = 0;
            while ffi::ghostty_render_state_row_iterator_next(self.row_iter) {
                if row >= self.snap.rows as usize {
                    break;
                }
                let mut cells_handle = self.cells_iter;
                if ffi::ghostty_render_state_row_get(
                    self.row_iter,
                    ffi::ROW_CELLS,
                    &mut cells_handle as *mut _ as *mut c_void,
                ) != ffi::SUCCESS
                {
                    row += 1;
                    continue;
                }
                self.cells_iter = cells_handle;

                let mut col: usize = 0;
                while ffi::ghostty_render_state_row_cells_next(self.cells_iter) {
                    if col >= self.snap.cols as usize {
                        break;
                    }
                    let cell = &mut self.snap.cells[row * self.snap.cols as usize + col];

                    let mut buf = [0u8; 128];
                    let mut g = ffi::GhosttyBuffer {
                        ptr: buf.as_mut_ptr(),
                        cap: buf.len(),
                        len: 0,
                    };
                    let mut r = ffi::ghostty_render_state_row_cells_get(
                        self.cells_iter,
                        ffi::CELL_GRAPHEMES,
                        &mut g as *mut _ as *mut c_void,
                    );
                    let text = if r == ffi::SUCCESS {
                        std::str::from_utf8(&buf[..g.len])
                            .ok()
                            .map(|s| s.to_string())
                    } else if r == ffi::OUT_OF_SPACE && g.len > 0 {
                        let mut v = vec![0u8; g.len];
                        let mut g2 = ffi::GhosttyBuffer {
                            ptr: v.as_mut_ptr(),
                            cap: v.len(),
                            len: 0,
                        };
                        r = ffi::ghostty_render_state_row_cells_get(
                            self.cells_iter,
                            ffi::CELL_GRAPHEMES,
                            &mut g2 as *mut _ as *mut c_void,
                        );
                        if r == ffi::SUCCESS {
                            std::str::from_utf8(&v[..g2.len])
                                .ok()
                                .map(|s| s.to_string())
                        } else {
                            None
                        }
                    } else {
                        None
                    };

                    let mut style = MaybeUninit::<ffi::Style>::uninit();
                    if ffi::ghostty_render_state_row_cells_get(
                        self.cells_iter,
                        ffi::CELL_STYLE,
                        style.as_mut_ptr() as *mut c_void,
                    ) == ffi::SUCCESS
                    {
                        let style = style.assume_init();
                        cell.fg = color_of(style.fg_color);
                        cell.bg = color_of(style.bg_color);
                        cell.flags = style.flags;
                    }
                    if let Some(t) = text {
                        cell.text = t;
                    }
                    col += 1;
                }
                row += 1;
            }

            ffi::ghostty_render_state_clean(self.render);
        }
    }
}

impl Drop for Terminal {
    fn drop(&mut self) {
        unsafe {
            if !self.cells_iter.is_null() {
                ffi::ghostty_render_state_row_cells_free(self.cells_iter);
            }
            if !self.row_iter.is_null() {
                ffi::ghostty_render_state_row_iterator_free(self.row_iter);
            }
            if !self.render.is_null() {
                ffi::ghostty_render_state_free(self.render);
            }
            if !self.term.is_null() {
                ffi::ghostty_terminal_free(self.term);
            }
        }
    }
}

fn color_of(c: ffi::StyleColor) -> CellColor {
    unsafe {
        match c.tag {
            ffi::STYLE_COLOR_PALETTE => CellColor::Palette(c.value.palette),
            ffi::STYLE_COLOR_RGB => {
                let rgb = c.value.rgb;
                CellColor::Rgb(rgb.r, rgb.g, rgb.b)
            }
            _ => CellColor::Default,
        }
    }
}

#[allow(dead_code)]
mod ffi {
    use super::*;

    pub const SUCCESS: c_int = 0;
    pub const OUT_OF_SPACE: c_int = -3;

    pub const DATA_CURSOR_X: c_int = 3;
    pub const DATA_CURSOR_Y: c_int = 4;
    pub const DATA_TITLE: c_int = 12;
    pub const DATA_PWD: c_int = 13;
    pub const DATA_MOUSE_TRACKING: c_int = 11;
    pub const DATA_SCROLLBAR: c_int = 9;
    pub const DATA_VIEWPORT_ACTIVE: c_int = 32;
    pub const DATA_MODE: c_int = 37;
    pub const DATA_CURSOR_AT_PROMPT: c_int = 39;

    pub const OPT_USERDATA: c_int = 1;
    pub const OPT_SCROLLBACK_MAX_LINES: c_int = 29;
    pub const OPT_SEMANTIC_PROMPT: c_int = 43;

    pub const SEMANTIC_INPUT_START: c_int = 2;

    /// `GhosttyTerminalSemanticPrompt` (48 bytes on 64-bit).
    #[repr(C)]
    pub struct SemanticPrompt {
        pub kind: c_int,
        pub prompt_kind: c_int,
        pub has_exit_code: bool,
        pub exit_code: i32,
        pub command: GhosttyString,
        pub error: GhosttyString,
    }

    pub type SemanticPromptFn = extern "C" fn(*mut c_void, *mut c_void, *const SemanticPrompt);

    // The C header freezes this layout at 48 bytes on 64-bit targets.
    const _: () = assert!(size_of::<SemanticPrompt>() == 48);

    pub const RS_COLS: c_int = 1;
    pub const RS_ROWS: c_int = 2;
    pub const RS_ROW_ITERATOR: c_int = 4;
    pub const RS_CURSOR: c_int = 18;

    pub const ROW_CELLS: c_int = 3;
    pub const CELL_STYLE: c_int = 2;
    pub const CELL_GRAPHEMES: c_int = 9;

    pub const SCROLL_BOTTOM: c_int = 1;
    pub const SCROLL_DELTA: c_int = 2;
    pub const SCROLL_ROW: c_int = 3;

    pub const MODE_CURSOR_KEYS: u16 = 1;
    pub const MODE_BRACKETED_PASTE: u16 = 2004;

    pub const STYLE_COLOR_PALETTE: u8 = 1;
    pub const STYLE_COLOR_RGB: u8 = 2;

    pub const CURSOR_BAR: c_int = 0;
    pub const CURSOR_UNDERLINE: c_int = 2;
    pub const CURSOR_HOLLOW: c_int = 3;

    #[repr(C)]
    #[derive(Clone, Copy, Default)]
    pub struct Rgb {
        pub r: u8,
        pub g: u8,
        pub b: u8,
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    pub union StyleColorValue {
        pub palette: u8,
        pub rgb: Rgb,
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    pub struct StyleColor {
        pub tag: u8,
        pub value: StyleColorValue,
    }

    #[repr(C)]
    pub struct Style {
        pub fg_color: StyleColor,
        pub bg_color: StyleColor,
        pub underline_color: StyleColor,
        pub flags: u16,
        pub reserved: u16,
    }

    #[repr(C)]
    #[derive(Default)]
    pub struct RenderStateCursor {
        pub size: usize,
        pub viewport_has_value: bool,
        pub viewport_x: u16,
        pub viewport_y: u16,
        pub wide_tail: bool,
        pub visible: bool,
        pub blinking: bool,
        pub password_input: bool,
        pub visual_style: c_int,
    }

    #[repr(C)]
    #[derive(Default)]
    pub struct Scrollbar {
        pub total: u64,
        pub offset: u64,
        pub len: u64,
    }

    #[repr(C)]
    pub struct GhosttyString {
        pub ptr: *const u8,
        pub len: usize,
    }

    #[repr(C)]
    pub struct GhosttyBuffer {
        pub ptr: *mut u8,
        pub cap: usize,
        pub len: usize,
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    pub union ScrollValue {
        pub delta: isize,
        pub row: usize,
        pub delta_prompt: isize,
        pub padding: [u64; 2],
    }

    #[repr(C)]
    pub struct ScrollViewport {
        pub tag: c_int,
        pub value: ScrollValue,
    }

    #[repr(C)]
    pub struct ModeConfig {
        pub mode: u16,
        pub value: bool,
    }

    extern "C" {
        pub fn ghostty_terminal_new(
            allocator: *const c_void,
            out: *mut *mut c_void,
            cols: u16,
            rows: u16,
        ) -> c_int;
        pub fn ghostty_terminal_free(terminal: *mut c_void);
        pub fn ghostty_terminal_vt_write(terminal: *mut c_void, data: *const u8, len: usize);
        pub fn ghostty_terminal_resize(
            terminal: *mut c_void,
            cols: u16,
            rows: u16,
            cell_width_px: u32,
            cell_height_px: u32,
        ) -> c_int;
        pub fn ghostty_terminal_get(terminal: *mut c_void, data: c_int, out: *mut c_void) -> c_int;
        pub fn ghostty_terminal_set(
            terminal: *mut c_void,
            option: c_int,
            value: *const c_void,
        ) -> c_int;
        pub fn ghostty_terminal_scroll_viewport(
            terminal: *mut c_void,
            behavior: ScrollViewport,
        ) -> c_int;

        pub fn ghostty_render_state_new(allocator: *const c_void, out: *mut *mut c_void) -> c_int;
        pub fn ghostty_render_state_free(state: *mut c_void);
        pub fn ghostty_render_state_update(state: *mut c_void, terminal: *mut c_void) -> c_int;
        pub fn ghostty_render_state_get(state: *mut c_void, data: c_int, out: *mut c_void)
            -> c_int;
        pub fn ghostty_render_state_clean(state: *mut c_void) -> c_int;

        pub fn ghostty_render_state_row_iterator_new(
            allocator: *const c_void,
            out: *mut *mut c_void,
        ) -> c_int;
        pub fn ghostty_render_state_row_iterator_free(iter: *mut c_void);
        pub fn ghostty_render_state_row_iterator_next(iter: *mut c_void) -> bool;
        pub fn ghostty_render_state_row_get(
            iter: *mut c_void,
            data: c_int,
            out: *mut c_void,
        ) -> c_int;

        pub fn ghostty_render_state_row_cells_new(
            allocator: *const c_void,
            out: *mut *mut c_void,
        ) -> c_int;
        pub fn ghostty_render_state_row_cells_free(cells: *mut c_void);
        pub fn ghostty_render_state_row_cells_next(cells: *mut c_void) -> bool;
        pub fn ghostty_render_state_row_cells_get(
            cells: *mut c_void,
            data: c_int,
            out: *mut c_void,
        ) -> c_int;
    }
}
