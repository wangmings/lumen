//! Native macOS context menus, backed by `muda` (an `NSMenu` wrapper).
//!
//! Other platforms draw the same rows with [`crate::popup_menu`] instead, so
//! this module is macOS-only.

use std::sync::{Arc, Mutex};

use muda::{CheckMenuItem, ContextMenu, Menu, MenuEvent, MenuItem, PredefinedMenuItem};
use winit::event_loop::EventLoopProxy;
use winit::window::Window;

use crate::menu::{self, Command, Row};
use crate::{MenuAction, Msg};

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
    let msg = match id {
        menu::ID_COPY => Msg::MenuAction(MenuAction::Copy),
        menu::ID_PASTE => Msg::MenuAction(MenuAction::Paste),
        menu::ID_SPLIT_ROW => Msg::MenuAction(MenuAction::SplitRow),
        menu::ID_SPLIT_COLUMN => Msg::MenuAction(MenuAction::SplitColumn),
        menu::ID_AUTOFILL => Msg::MenuAction(MenuAction::Autofill),
        menu::ID_VIEW_DEFAULT => Msg::VaultView(false),
        menu::ID_VIEW_COMPACT => Msg::VaultView(true),
        _ => return,
    };
    if let Ok(slot) = MENU_PROXY.lock() {
        if let Some(proxy) = slot.as_ref() {
            let _ = proxy.send_event(msg);
        }
    }
}

fn accelerator(command: Command) -> Option<muda::accelerator::Accelerator> {
    let text = match command {
        Command::Terminal(MenuAction::Copy) => "CmdOrCtrl+C",
        Command::Terminal(MenuAction::Paste) => "CmdOrCtrl+V",
        Command::Terminal(MenuAction::SplitRow) => "CmdOrCtrl+Shift+D",
        Command::Terminal(MenuAction::SplitColumn) => "CmdOrCtrl+D",
        _ => return None,
    };
    text.parse().ok()
}

fn build(rows: &[Row]) -> Menu {
    let menu = Menu::new();
    for row in rows {
        match row {
            Row::Header(title) => {
                let _ = menu.append(&MenuItem::with_id(HEADER_ID, *title, false, None));
            }
            Row::Separator => {
                let _ = menu.append(&PredefinedMenuItem::separator());
            }
            Row::Item {
                id,
                label,
                enabled,
                checked,
                command,
                ..
            } => match checked {
                Some(on) => {
                    let item =
                        CheckMenuItem::with_id(*id, *label, *enabled, *on, accelerator(*command));
                    let _ = menu.append(&item);
                }
                None => {
                    let item = MenuItem::with_id(*id, *label, *enabled, accelerator(*command));
                    let _ = menu.append(&item);
                }
            },
        }
    }
    menu
}

/// Terminal right-click menu, shown at the pointer.
pub fn show(window: Option<&Window>, copy_enabled: bool) {
    let menu = build(&menu::terminal(copy_enabled));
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

    let menu = build(&menu::view(compact));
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
