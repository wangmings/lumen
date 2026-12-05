//! Central colour + metric theme for the terminal chrome.
//!
//! Colours are authored in sRGB and handed to the GPU untouched; the scene is
//! rendered into a non-sRGB target so the post-process pass does its maths in
//! the same space the eye sees, which is what gives the chrome its punch.

pub type Rgba = [f32; 4];

pub const fn srgb(hex: u32, a: f32) -> Rgba {
    let r = ((hex >> 16) & 0xff) as f32 / 255.0;
    let g = ((hex >> 8) & 0xff) as f32 / 255.0;
    let b = (hex & 0xff) as f32 / 255.0;
    [r, g, b, a]
}

pub struct Theme {
    pub window_bg: Rgba,
    /// Slightly darker surface for panes without keyboard focus, so the
    /// active split keeps the original terminal background.
    pub pane_inactive_bg: Rgba,
    pub tabbar_line: Rgba,
    pub tab_hover: Rgba,
    pub tab_text: Rgba,
    pub fg: Rgba,
    pub cursor: Rgba,
    pub hud_bg: Rgba,
    pub hud_text: Rgba,
    pub selection: Rgba,
    pub scrollbar_thumb_hover: Rgba,
    pub sidebar_bg: Rgba,
    pub sidebar_text: Rgba,
    pub sidebar_item_hover: Rgba,
    pub workspace_selected: Rgba,
    pub panel_input_bg: Rgba,
    /// Opaque popup surface (the in-window menu must not let content show
    /// through, or its hairline border looks soft).
    pub menu_bg: Rgba,
    pub menu_border: Rgba,
    /// Session history popover surface.
    pub history_bg: Rgba,
    pub folder_icon: Rgba,
    pub palette: [Rgba; 16],
}

impl Default for Theme {
    fn default() -> Self {
        Self {
            window_bg: srgb(0x161618, 1.0),
            pane_inactive_bg: srgb(0x121214, 1.0),
            tabbar_line: srgb(0xffffff, 0.098),
            tab_hover: srgb(0x26272c, 1.0),
            tab_text: srgb(0xe6e6ea, 1.0),
            fg: srgb(0xd8d8d8, 1.0),
            cursor: srgb(0x989898, 0.92),
            hud_bg: srgb(0x1d1d22, 0.92),
            hud_text: srgb(0x9a9aa4, 1.0),
            selection: srgb(0x2b3a55, 0.88),
            scrollbar_thumb_hover: srgb(0xffffff, 0.38),
            sidebar_bg: srgb(0x1b1c1f, 1.0),
            sidebar_text: srgb(0xd3d6dc, 1.0),
            sidebar_item_hover: srgb(0x353740, 1.0),
            workspace_selected: srgb(0x353740, 1.0),
            panel_input_bg: srgb(0x26272b, 1.0),
            menu_bg: srgb(0x2c2c2e, 1.0),
            menu_border: srgb(0xffffff, 0.12),
            history_bg: srgb(0x191a1d, 1.0),
            folder_icon: srgb(0x3aa0f5, 1.0),
            palette: [
                srgb(0x1b1b1f, 1.0), // black
                srgb(0xff6188, 1.0), // red
                srgb(0x81fd32, 1.0), // green (matches the prompt accent)
                srgb(0xffd866, 1.0), // yellow
                srgb(0x73b6fc, 1.0), // blue (matches the path accent)
                srgb(0xc599f5, 1.0), // magenta
                srgb(0x78dce8, 1.0), // cyan
                srgb(0xd6d6d6, 1.0), // white
                srgb(0x5b5b66, 1.0), // bright black
                srgb(0xff7a95, 1.0), // bright red
                srgb(0x9dff5c, 1.0), // bright green
                srgb(0xffe08b, 1.0), // bright yellow
                srgb(0x8dc5ff, 1.0), // bright blue
                srgb(0xd7b3ff, 1.0), // bright magenta
                srgb(0x9ce8f2, 1.0), // bright cyan
                srgb(0xffffff, 1.0), // bright white
            ],
        }
    }
}

impl Theme {
    /// Light background variant used by the `Cmd+Shift+L` toggle.
    pub fn light() -> Self {
        Self {
            window_bg: srgb(0xfaf9f6, 1.0),
            pane_inactive_bg: srgb(0xf2f1ec, 1.0),
            tabbar_line: srgb(0x000000, 0.18),
            tab_hover: srgb(0xf3f2ee, 1.0),
            tab_text: srgb(0x2b2b31, 1.0),
            fg: srgb(0x2c2c31, 1.0),
            cursor: srgb(0x3a3a42, 0.85),
            hud_bg: srgb(0xfffff6, 0.95),
            hud_text: srgb(0x55555f, 1.0),
            selection: srgb(0xbcd2f2, 0.9),
            scrollbar_thumb_hover: srgb(0x000000, 0.4),
            sidebar_bg: srgb(0xf1f0ec, 1.0),
            sidebar_text: srgb(0x4a4a52, 1.0),
            sidebar_item_hover: srgb(0xe6e4df, 1.0),
            workspace_selected: srgb(0xe6e4df, 1.0),
            panel_input_bg: srgb(0xe8e6e1, 1.0),
            menu_bg: srgb(0xf5f4f1, 1.0),
            menu_border: srgb(0x000000, 0.12),
            history_bg: srgb(0xf7f6f3, 1.0),
            folder_icon: srgb(0x2f7fdd, 1.0),
            palette: [
                srgb(0x24242a, 1.0), // black
                srgb(0xc02942, 1.0), // red
                srgb(0x2e7d32, 1.0), // green
                srgb(0x9a6b00, 1.0), // yellow
                srgb(0x1f5fbf, 1.0), // blue
                srgb(0x8e44ad, 1.0), // magenta
                srgb(0x0f7b8a, 1.0), // cyan
                srgb(0x55555f, 1.0), // white
                srgb(0x6b6b75, 1.0), // bright black
                srgb(0xe04a60, 1.0), // bright red
                srgb(0x3f9f4a, 1.0), // bright green
                srgb(0xb38600, 1.0), // bright yellow
                srgb(0x3a7fe0, 1.0), // bright blue
                srgb(0xa86fd6, 1.0), // bright magenta
                srgb(0x2a9fae, 1.0), // bright cyan
                srgb(0x1f1f24, 1.0), // bright white (dark text on light bg)
            ],
        }
    }

    /// Resolve a `vt100` colour against the 16-colour palette.
    pub fn indexed(&self, idx: u8) -> Rgba {
        if (idx as usize) < self.palette.len() {
            return self.palette[idx as usize];
        }
        // 6x6x6 colour cube (16..=231).
        if (16..=231).contains(&idx) {
            let i = idx - 16;
            let steps = [0u8, 95, 135, 175, 215, 255];
            let r = steps[(i / 36) as usize] as f32 / 255.0;
            let g = steps[((i % 36) / 6) as usize] as f32 / 255.0;
            let b = steps[(i % 6) as usize] as f32 / 255.0;
            return [r, g, b, 1.0];
        }
        // Grayscale ramp (232..=255).
        let v = 8.0 + (idx as f32 - 232.0) * 10.0;
        let c = (v / 255.0).clamp(0.0, 1.0);
        [c, c, c, 1.0]
    }
}
