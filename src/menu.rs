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

/// What selecting a row does.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Command {
    Terminal(MenuAction),
    /// Switch the session panel between the default and compact layouts.
    View(bool),
}

/// One row of a popup menu.
#[derive(Clone)]
pub enum Row {
    /// A dim, non-selectable section title.
    Header(&'static str),
    Item {
        id: &'static str,
        label: &'static str,
        /// Display-only text; the native backend adds its own accelerator.
        shortcut: Option<&'static str>,
        enabled: bool,
        /// `Some` makes the row checkable; the value is its current state.
        checked: Option<bool>,
        command: Command,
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

/// Terminal right-click menu.
pub fn terminal(copy_enabled: bool) -> Vec<Row> {
    vec![
        Row::Item {
            id: ID_COPY,
            label: "复制",
            shortcut: shortcut("⌘C", "Ctrl+C"),
            enabled: copy_enabled,
            checked: None,
            command: Command::Terminal(MenuAction::Copy),
        },
        Row::Item {
            id: ID_PASTE,
            label: "粘贴",
            shortcut: shortcut("⌘V", "Ctrl+V"),
            enabled: true,
            checked: None,
            command: Command::Terminal(MenuAction::Paste),
        },
        Row::Separator,
        Row::Item {
            id: ID_SPLIT_ROW,
            label: "水平拆分",
            shortcut: shortcut("⇧⌘D", "Ctrl+Shift+D"),
            enabled: true,
            checked: None,
            command: Command::Terminal(MenuAction::SplitRow),
        },
        Row::Item {
            id: ID_SPLIT_COLUMN,
            label: "垂直拆分",
            shortcut: shortcut("⌘D", "Ctrl+D"),
            enabled: true,
            checked: None,
            command: Command::Terminal(MenuAction::SplitColumn),
        },
        Row::Separator,
        Row::Item {
            id: ID_AUTOFILL,
            label: "自动填充",
            shortcut: None,
            enabled: true,
            checked: None,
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
            id: ID_VIEW_DEFAULT,
            label: "默认视图",
            shortcut: None,
            enabled: true,
            checked: Some(!compact),
            command: Command::View(false),
        },
        Row::Item {
            id: ID_VIEW_COMPACT,
            label: "紧凑视图",
            shortcut: None,
            enabled: true,
            checked: Some(compact),
            command: Command::View(true),
        },
    ]
}
