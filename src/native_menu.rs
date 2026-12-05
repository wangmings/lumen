//! Native macOS context menus, backed by `muda` (an `NSMenu` wrapper).
//!
//! Other platforms draw the same rows with [`crate::popup_menu`] instead, so
//! this module is macOS-only.

use std::sync::{Arc, Mutex};

use muda::{
    CheckMenuItem, ContextMenu, IconMenuItem, IsMenuItem, Menu, MenuEvent, MenuItem,
    PredefinedMenuItem, Submenu,
};
use winit::event_loop::EventLoopProxy;
use winit::window::Window;

use crate::menu::{self, Command, Row};
use crate::Msg;

const HEADER_ID: &str = "lumen.header";

static MENU_PROXY: Mutex<Option<EventLoopProxy<Msg>>> = Mutex::new(None);

pub fn set_proxy(proxy: EventLoopProxy<Msg>) {
    if let Ok(mut slot) = MENU_PROXY.lock() {
        *slot = Some(proxy);
    }
    // Route every item activation through the winit event loop.
    MenuEvent::set_event_handler(Some(Arc::new(|event: MenuEvent| {
        dispatch(event.id.as_ref());
    })));
}

fn dispatch(id: &str) {
    let Some(command) = menu::command_for_id(id) else {
        return;
    };
    if let Ok(slot) = MENU_PROXY.lock() {
        if let Some(proxy) = slot.as_ref() {
            let _ = proxy.send_event(Msg::MenuCommand(command));
        }
    }
}

fn accelerator(command: Command) -> Option<muda::accelerator::Accelerator> {
    let text = match command {
        Command::Terminal(crate::MenuAction::Copy) => "CmdOrCtrl+C",
        Command::Terminal(crate::MenuAction::Paste) => "CmdOrCtrl+V",
        Command::Terminal(crate::MenuAction::SplitRow) => "CmdOrCtrl+Shift+D",
        Command::Terminal(crate::MenuAction::SplitColumn) => "CmdOrCtrl+D",
        _ => return None,
    };
    text.parse().ok()
}

/// Both `Menu` and `Submenu` can receive items; this lets the builder recurse
/// without duplicating the row conversion.
trait AppendRow {
    fn append_row(&self, item: &dyn IsMenuItem);
}

impl AppendRow for Menu {
    fn append_row(&self, item: &dyn IsMenuItem) {
        let _ = self.append(item);
    }
}

impl AppendRow for Submenu {
    fn append_row(&self, item: &dyn IsMenuItem) {
        let _ = self.append(item);
    }
}

fn build(rows: &[Row], dark: bool) -> Menu {
    let menu = Menu::new();
    append_rows(&menu, rows, dark);
    menu
}

fn append_rows<M: AppendRow>(menu: &M, rows: &[Row], dark: bool) {
    for row in rows {
        match row {
            Row::Header(title) => {
                menu.append_row(&MenuItem::with_id(HEADER_ID, *title, false, None));
            }
            Row::Separator => {
                menu.append_row(&PredefinedMenuItem::separator());
            }
            Row::Submenu { label, rows } => {
                let submenu = Submenu::new(label.as_str(), true);
                append_rows(&submenu, rows, dark);
                menu.append_row(&submenu);
            }
            Row::Item {
                id,
                label,
                enabled,
                checked,
                selected,
                swatch,
                command,
                ..
            } => {
                if let Some(hex) = swatch {
                    menu.append_row(&IconMenuItem::with_id(
                        id.as_str(),
                        label.as_str(),
                        *enabled,
                        swatch_icon(*hex, *selected, dark),
                        accelerator(*command),
                    ));
                } else {
                    match checked {
                        Some(on) => {
                            menu.append_row(&CheckMenuItem::with_id(
                                id.as_str(),
                                label.as_str(),
                                *enabled,
                                *on,
                                accelerator(*command),
                            ));
                        }
                        None => {
                            menu.append_row(&MenuItem::with_id(
                                id.as_str(),
                                label.as_str(),
                                *enabled,
                                accelerator(*command),
                            ));
                        }
                    }
                }
            }
        }
    }
}

/// A small filled circle for colour palette rows; the current colour gets a
/// contrast ring instead of a check column so the submenu stays narrow.
fn swatch_icon(hex: u32, selected: bool, dark: bool) -> Option<muda::Icon> {
    const SIZE: u32 = 16;
    const SAMPLES: u32 = 4;
    let (r, g, b) = menu::display_rgb(hex, dark);
    let ring = if dark { 255u8 } else { 0u8 };
    let center = (SIZE as f32 - 1.0) * 0.5;
    let outer = 6.5;
    let inner = 4.8;
    let mut rgba = vec![0u8; (SIZE * SIZE * 4) as usize];

    for y in 0..SIZE {
        for x in 0..SIZE {
            let mut sum = [0.0f32; 4];
            for sy in 0..SAMPLES {
                for sx in 0..SAMPLES {
                    let px = x as f32 + (sx as f32 + 0.5) / SAMPLES as f32;
                    let py = y as f32 + (sy as f32 + 0.5) / SAMPLES as f32;
                    let dx = px - center;
                    let dy = py - center;
                    let distance = (dx * dx + dy * dy).sqrt();
                    let (cr, cg, cb, ca) = if distance > outer {
                        (0.0, 0.0, 0.0, 0.0)
                    } else if selected && distance >= inner {
                        (ring as f32, ring as f32, ring as f32, 0.92)
                    } else {
                        (r as f32, g as f32, b as f32, 1.0)
                    };
                    sum[0] += cr * ca;
                    sum[1] += cg * ca;
                    sum[2] += cb * ca;
                    sum[3] += ca;
                }
            }
            if sum[3] > 0.0 {
                let i = ((y * SIZE + x) * 4) as usize;
                rgba[i] = (sum[0] / sum[3]).round() as u8;
                rgba[i + 1] = (sum[1] / sum[3]).round() as u8;
                rgba[i + 2] = (sum[2] / sum[3]).round() as u8;
                let alpha = sum[3] / (SAMPLES * SAMPLES) as f32;
                rgba[i + 3] = (alpha * 255.0).round() as u8;
            }
        }
    }
    muda::Icon::from_rgba(rgba, SIZE, SIZE).ok()
}

/// Terminal right-click menu, shown at the pointer.
pub fn show(window: Option<&Window>, copy_enabled: bool) {
    let menu = build(&menu::terminal(copy_enabled), false);
    popup(&menu, window);
}

/// Workspace card menu, shown at the pointer.
pub fn show_workspace(window: Option<&Window>, index: usize, color: Option<usize>, dark: bool) {
    let menu = build(&menu::workspace(index, color), dark);
    popup(&menu, window);
}

/// Session view menu, anchored below and right-aligned with the ellipsis
/// button at logical position (`x`, `y`).
///
/// `muda`'s positioned popup flips `y` for a non-flipped `NSView`, but winit's
/// view is flipped (origin at the top-left). Present the menu here with the
/// view's own coordinates so it lands directly below the button.
pub fn show_view_menu(window: Option<&Window>, compact: bool, x: f64, y: f64) {
    use objc2_app_kit::{NSMenu, NSView};
    use objc2_foundation::NSPoint;
    use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};

    let menu = build(&menu::view(compact), false);
    let x = x - menu_width(&menu);

    let Some(window) = window else {
        return;
    };
    let Ok(handle) = window.window_handle() else {
        return;
    };
    let RawWindowHandle::AppKit(handle) = handle.as_raw() else {
        return;
    };
    // SAFETY: both pointers belong to live objects on the main thread: the
    // view comes from the winit window and the menu is owned by `menu`.
    unsafe {
        let view = &*handle.ns_view.as_ptr().cast::<NSView>();
        let ns_menu = &*menu.ns_menu().cast::<NSMenu>();
        ns_menu.popUpMenuPositioningItem_atLocation_inView(None, NSPoint::new(x, y), Some(view));
    }
}

/// Right edge anchor: the menu grows to the left of `x`.
#[allow(deprecated)] // `sizeToFit` is the only way to measure a hidden NSMenu.
fn menu_width(menu: &Menu) -> f64 {
    unsafe {
        let ptr = menu.ns_menu().cast::<objc2_app_kit::NSMenu>();
        if ptr.is_null() {
            return 120.0;
        }
        let ns_menu = &*ptr;
        ns_menu.sizeToFit();
        let width = ns_menu.size().width;
        if width > 1.0 {
            width
        } else {
            120.0
        }
    }
}

fn popup(menu: &Menu, window: Option<&Window>) {
    use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};

    let Some(window) = window else {
        return;
    };
    let Ok(handle) = window.window_handle() else {
        return;
    };
    if let RawWindowHandle::AppKit(handle) = handle.as_raw() {
        unsafe {
            // `None` shows the menu at the pointer, in screen coordinates.
            menu.show_context_menu_for_nsview(handle.ns_view.as_ptr(), None);
        }
    }
}
