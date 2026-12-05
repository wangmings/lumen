//! Shared description of the application's popup menus.
//!
//! The macOS backend turns these rows into an `NSMenu`; other platforms use
//! [`crate::popup_menu`] to draw the same rows inside the window. Building the
//! menu once keeps both paths in sync.

use crate::MenuAction;

/// Menu item ids, used by the native backend to route activations back.
pub const ID_COPY: &str = "lumen.term.copy";
pub const ID_PASTE: &str = "lumen.term.paste";
pub const ID_SPLIT_ROW: &str = "lumen.term.split-row";
pub const ID_SPLIT_COLUMN: &str = "lumen.term.split-column";
pub const ID_AUTOFILL: &str = "lumen.term.autofill";
pub const ID_VIEW_DEFAULT: &str = "lumen.view.default";
pub const ID_VIEW_COMPACT: &str = "lumen.view.compact";
pub const ID_WORKSPACE_PREFIX: &str = "lumen.workspace.";
pub const ID_WORKSPACE_NEW: &str = "lumen.workspace.new";

/// What selecting a row does.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Command {
    Terminal(MenuAction),
    /// Switch the session panel between the default and compact layouts.
    View(bool),
    RenameWorkspace(usize),
    CloseWorkspace(usize),
    NewWorkspace,
    /// Set (or clear, with `None`) the workspace colour by palette index.
    SetWorkspaceColor(usize, Option<usize>),
}

/// One row of a popup menu.
#[derive(Clone)]
pub enum Row {
    /// A dim, non-selectable section title.
    Header(&'static str),
    Item {
        id: String,
        label: String,
        /// Display-only text; the native backend adds its own accelerator.
        shortcut: Option<&'static str>,
        enabled: bool,
        /// `Some` makes the row checkable; the value is its current state.
        checked: Option<bool>,
        /// Ring the swatch to mark the current palette choice, without the
        /// check column (which would widen the menu).
        selected: bool,
        /// Optional colour swatch (0xRRGGBB) shown before the label.
        swatch: Option<u32>,
        command: Command,
    },
    Submenu {
        label: String,
        rows: Vec<Row>,
    },
    Separator,
}

fn shortcut(mac: &'static str, other: &'static str) -> Option<&'static str> {
    Some(if cfg!(target_os = "macos") {
        mac
    } else {
        other
    })
}

fn item(
    id: String,
    label: impl Into<String>,
    shortcut: Option<&'static str>,
    command: Command,
) -> Row {
    Row::Item {
        id,
        label: label.into(),
        shortcut,
        enabled: true,
        checked: None,
        selected: false,
        swatch: None,
        command,
    }
}

/// Terminal right-click menu.
pub fn terminal(copy_enabled: bool) -> Vec<Row> {
    vec![
        Row::Item {
            id: ID_COPY.into(),
            label: "复制".into(),
            shortcut: shortcut("⌘C", "Ctrl+C"),
            enabled: copy_enabled,
            checked: None,
            selected: false,
            swatch: None,
            command: Command::Terminal(MenuAction::Copy),
        },
        Row::Item {
            id: ID_PASTE.into(),
            label: "粘贴".into(),
            shortcut: shortcut("⌘V", "Ctrl+V"),
            enabled: true,
            checked: None,
            selected: false,
            swatch: None,
            command: Command::Terminal(MenuAction::Paste),
        },
        Row::Separator,
        Row::Item {
            id: ID_SPLIT_ROW.into(),
            label: "水平拆分".into(),
            shortcut: shortcut("⇧⌘D", "Ctrl+Shift+D"),
            enabled: true,
            checked: None,
            selected: false,
            swatch: None,
            command: Command::Terminal(MenuAction::SplitRow),
        },
        Row::Item {
            id: ID_SPLIT_COLUMN.into(),
            label: "垂直拆分".into(),
            shortcut: shortcut("⌘D", "Ctrl+D"),
            enabled: true,
            checked: None,
            selected: false,
            swatch: None,
            command: Command::Terminal(MenuAction::SplitColumn),
        },
        Row::Separator,
        Row::Item {
            id: ID_AUTOFILL.into(),
            label: "自动填充".into(),
            shortcut: None,
            enabled: true,
            checked: None,
            selected: false,
            swatch: None,
            command: Command::Terminal(MenuAction::Autofill),
        },
    ]
}

/// Session panel view menu opened from the ellipsis button.
pub fn view(compact: bool) -> Vec<Row> {
    vec![
        Row::Header("会话视图"),
        Row::Separator,
        Row::Item {
            id: ID_VIEW_DEFAULT.into(),
            label: "默认视图".into(),
            shortcut: None,
            enabled: true,
            checked: Some(!compact),
            selected: false,
            swatch: None,
            command: Command::View(false),
        },
        Row::Item {
            id: ID_VIEW_COMPACT.into(),
            label: "紧凑视图".into(),
            shortcut: None,
            enabled: true,
            checked: Some(compact),
            selected: false,
            swatch: None,
            command: Command::View(true),
        },
    ]
}

/// Workspace card colour palette, mirrors cmux's original set.
pub struct WorkspaceColor {
    pub name: &'static str,
    pub hex: u32,
}

pub const WORKSPACE_COLORS: [WorkspaceColor; 16] = [
    WorkspaceColor {
        name: "红",
        hex: 0xC0392B,
    },
    WorkspaceColor {
        name: "深红",
        hex: 0x922B21,
    },
    WorkspaceColor {
        name: "橙",
        hex: 0xA04000,
    },
    WorkspaceColor {
        name: "琥珀",
        hex: 0x7D6608,
    },
    WorkspaceColor {
        name: "橄榄",
        hex: 0x4A5C18,
    },
    WorkspaceColor {
        name: "绿",
        hex: 0x196F3D,
    },
    WorkspaceColor {
        name: "青",
        hex: 0x006B6B,
    },
    WorkspaceColor {
        name: "天蓝",
        hex: 0x0E6B8C,
    },
    WorkspaceColor {
        name: "蓝",
        hex: 0x1565C0,
    },
    WorkspaceColor {
        name: "藏青",
        hex: 0x1A5276,
    },
    WorkspaceColor {
        name: "靛蓝",
        hex: 0x283593,
    },
    WorkspaceColor {
        name: "紫",
        hex: 0x6A1B9A,
    },
    WorkspaceColor {
        name: "品红",
        hex: 0xAD1457,
    },
    WorkspaceColor {
        name: "玫瑰",
        hex: 0x880E4F,
    },
    WorkspaceColor {
        name: "棕",
        hex: 0x7B3F00,
    },
    WorkspaceColor {
        name: "炭灰",
        hex: 0x3E4B5E,
    },
];

pub fn hex_rgb(hex: u32) -> (u8, u8, u8) {
    (
        ((hex >> 16) & 0xff) as u8,
        ((hex >> 8) & 0xff) as u8,
        (hex & 0xff) as u8,
    )
}

/// Palette colours are authored for light surfaces; lift them on dark menus
/// so they do not read as muddy near-black dots (cmux does the same).
pub fn display_rgb(hex: u32, dark: bool) -> (u8, u8, u8) {
    let (r, g, b) = hex_rgb(hex);
    if !dark {
        return (r, g, b);
    }
    let (h, s, v) = rgb_to_hsv(r as f32 / 255.0, g as f32 / 255.0, b as f32 / 255.0);
    let v = (v.max(0.62) + (1.0 - v) * 0.28).min(1.0);
    let s = if s <= 0.08 {
        s
    } else {
        (s + (1.0 - s) * 0.12).min(1.0)
    };
    let (r, g, b) = hsv_to_rgb(h, s, v);
    (
        (r * 255.0).round() as u8,
        (g * 255.0).round() as u8,
        (b * 255.0).round() as u8,
    )
}

pub fn display_color(hex: u32, dark: bool) -> [f32; 4] {
    let (r, g, b) = display_rgb(hex, dark);
    [r as f32 / 255.0, g as f32 / 255.0, b as f32 / 255.0, 1.0]
}

pub fn workspace_color(index: usize, dark: bool) -> Option<[f32; 4]> {
    WORKSPACE_COLORS
        .get(index)
        .map(|entry| display_color(entry.hex, dark))
}

fn rgb_to_hsv(r: f32, g: f32, b: f32) -> (f32, f32, f32) {
    let max = r.max(g).max(b);
    let min = r.min(g).min(b);
    let delta = max - min;
    let hue = if delta == 0.0 {
        0.0
    } else if max == r {
        ((g - b) / delta).rem_euclid(6.0) / 6.0
    } else if max == g {
        ((b - r) / delta + 2.0) / 6.0
    } else {
        ((r - g) / delta + 4.0) / 6.0
    };
    let saturation = if max == 0.0 { 0.0 } else { delta / max };
    (hue, saturation, max)
}

fn hsv_to_rgb(h: f32, s: f32, v: f32) -> (f32, f32, f32) {
    let sector = (h * 6.0).rem_euclid(6.0);
    let c = v * s;
    let x = c * (1.0 - (sector % 2.0 - 1.0).abs());
    let (r, g, b) = match sector as i32 {
        0 => (c, x, 0.0),
        1 => (x, c, 0.0),
        2 => (0.0, c, x),
        3 => (0.0, x, c),
        4 => (x, 0.0, c),
        _ => (c, 0.0, x),
    };
    let m = v - c;
    (r + m, g + m, b + m)
}

/// Workspace card right-click menu.
pub fn workspace(index: usize, color: Option<usize>) -> Vec<Row> {
    vec![
        item(
            format!("{ID_WORKSPACE_PREFIX}{index}.rename"),
            "重命名工作区",
            None,
            Command::RenameWorkspace(index),
        ),
        Row::Separator,
        item(
            format!("{ID_WORKSPACE_PREFIX}{index}.close"),
            "关闭工作区",
            None,
            Command::CloseWorkspace(index),
        ),
        item(
            ID_WORKSPACE_NEW.into(),
            "新建工作区",
            None,
            Command::NewWorkspace,
        ),
        Row::Submenu {
            label: "工作区颜色".into(),
            rows: workspace_colors(index, color),
        },
    ]
}

/// Colour palette shown after choosing "工作区颜色".
pub fn workspace_colors(index: usize, color: Option<usize>) -> Vec<Row> {
    let mut colors = Vec::new();
    if color.is_some() {
        colors.push(item(
            format!("{ID_WORKSPACE_PREFIX}{index}.color.clear"),
            "清除颜色",
            None,
            Command::SetWorkspaceColor(index, None),
        ));
        colors.push(Row::Separator);
    }
    for (i, entry) in WORKSPACE_COLORS.iter().enumerate() {
        let selected = color == Some(i);
        colors.push(Row::Item {
            id: format!("{ID_WORKSPACE_PREFIX}{index}.color.{i}"),
            label: entry.name.to_string(),
            shortcut: None,
            enabled: true,
            checked: None,
            selected,
            swatch: Some(entry.hex),
            command: Command::SetWorkspaceColor(index, Some(i)),
        });
    }
    colors
}

/// Route a native menu item id back to its command.
pub fn command_for_id(id: &str) -> Option<Command> {
    match id {
        ID_COPY => Some(Command::Terminal(MenuAction::Copy)),
        ID_PASTE => Some(Command::Terminal(MenuAction::Paste)),
        ID_SPLIT_ROW => Some(Command::Terminal(MenuAction::SplitRow)),
        ID_SPLIT_COLUMN => Some(Command::Terminal(MenuAction::SplitColumn)),
        ID_AUTOFILL => Some(Command::Terminal(MenuAction::Autofill)),
        ID_VIEW_DEFAULT => Some(Command::View(false)),
        ID_VIEW_COMPACT => Some(Command::View(true)),
        ID_WORKSPACE_NEW => Some(Command::NewWorkspace),
        _ => workspace_command(id),
    }
}

fn workspace_command(id: &str) -> Option<Command> {
    let rest = id.strip_prefix(ID_WORKSPACE_PREFIX)?;
    let mut parts = rest.split('.');
    let index: usize = parts.next()?.parse().ok()?;
    match (parts.next()?, parts.next()) {
        ("rename", None) => Some(Command::RenameWorkspace(index)),
        ("close", None) => Some(Command::CloseWorkspace(index)),
        ("color", Some("clear")) => Some(Command::SetWorkspaceColor(index, None)),
        ("color", Some(palette)) => palette
            .parse()
            .ok()
            .map(|i| Command::SetWorkspaceColor(index, Some(i))),
        _ => None,
    }
}
