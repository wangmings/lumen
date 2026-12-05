//! Native context menus for every desktop platform, backed by `muda`.
//!
//! `muda` maps onto `NSMenu` on macOS, Win32 popup menus on Windows and GTK
//! menus on Linux, so each platform draws the menu with its own system
//! styling (background, blur, separators, hover and checkmarks) instead of a
//! hand-drawn approximation.

use std::sync::{Arc, Mutex};

use muda::{
    dpi::{LogicalPosition, Position},
    CheckMenuItem, ContextMenu, Menu, MenuEvent, MenuItem, PredefinedMenuItem,
};
use winit::event_loop::EventLoopProxy;
use winit::window::Window;

use crate::{MenuAction, Msg, MENU_ITEMS};

const TERM_PREFIX: &str = "lumen.term.";
const VIEW_HEADER_ID: &str = "lumen.view.header";
const VIEW_DEFAULT_ID: &str = "lumen.view.default";
const VIEW_COMPACT_ID: &str = "lumen.view.compact";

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
    let msg = if id == VIEW_DEFAULT_ID {
        Msg::VaultView(false)
    } else if id == VIEW_COMPACT_ID {
        Msg::VaultView(true)
    } else if let Some(rest) = id.strip_prefix(TERM_PREFIX) {
        let Some(entry) = rest
            .parse::<usize>()
            .ok()
            .and_then(|index| MENU_ITEMS.get(index))
        else {
            return;
        };
        Msg::MenuAction(entry.action)
    } else {
        return;
    };
    if let Ok(slot) = MENU_PROXY.lock() {
        if let Some(proxy) = slot.as_ref() {
            let _ = proxy.send_event(msg);
        }
    }
}

fn accelerator(action: MenuAction) -> Option<muda::accelerator::Accelerator> {
    let text = match action {
        MenuAction::Copy => "CmdOrCtrl+C",
        MenuAction::Paste => "CmdOrCtrl+V",
        MenuAction::SplitRow => "CmdOrCtrl+Shift+D",
        MenuAction::SplitColumn => "CmdOrCtrl+D",
        MenuAction::Autofill => return None,
    };
    text.parse().ok()
}

fn terminal_menu(copy_enabled: bool) -> Menu {
    let menu = Menu::new();
    for (index, entry) in MENU_ITEMS.iter().enumerate() {
        if index == 2 || index == 4 {
            let _ = menu.append(&PredefinedMenuItem::separator());
        }
        let enabled = match entry.action {
            MenuAction::Copy => copy_enabled,
            _ => true,
        };
        let item = MenuItem::with_id(
            format!("{TERM_PREFIX}{index}"),
            entry.label,
            enabled,
            accelerator(entry.action),
        );
        let _ = menu.append(&item);
    }
    menu
}

/// Terminal right-click menu, shown at the pointer.
pub fn show(window: Option<&Window>, copy_enabled: bool) {
    let menu = terminal_menu(copy_enabled);
    popup(&menu, window, None);
}

/// Session view menu, anchored below and right-aligned with the ellipsis
/// button at logical position (`x`, `y`).
pub fn show_view_menu(window: Option<&Window>, compact: bool, x: f64, y: f64) {
    let menu = Menu::new();
    let _ = menu.append(&MenuItem::with_id(VIEW_HEADER_ID, "会话视图", false, None));
    let _ = menu.append(&PredefinedMenuItem::separator());
    let _ = menu.append(&CheckMenuItem::with_id(
        VIEW_DEFAULT_ID,
        "默认视图",
        true,
        !compact,
        None,
    ));
    let _ = menu.append(&CheckMenuItem::with_id(
        VIEW_COMPACT_ID,
        "紧凑视图",
        true,
        compact,
        None,
    ));
    let x = x - menu_width(&menu);
    popup(
        &menu,
        window,
        Some(Position::Logical(LogicalPosition::new(x, y))),
    );
}

/// Right edge anchor: the menu grows to the left of `x`.
#[cfg(target_os = "macos")]
#[allow(deprecated)] // `sizeToFit` is the only way to measure a hidden NSMenu.
fn menu_width(menu: &Menu) -> f64 {
    unsafe {
        let ptr = menu.ns_menu().cast::<objc2_app_kit::NSMenu>();
        if ptr.is_null() {
            return 120.0;
        }
        let ns_menu = &*ptr;
        // The menu has never been displayed, so let AppKit lay it out first.
        ns_menu.sizeToFit();
        let width = ns_menu.size().width;
        if width > 1.0 {
            width
        } else {
            120.0
        }
    }
}

#[cfg(not(target_os = "macos"))]
fn menu_width(_menu: &Menu) -> f64 {
    140.0
}

fn popup(menu: &Menu, window: Option<&Window>, position: Option<Position>) {
    #[cfg(target_os = "macos")]
    {
        use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
        let Some(window) = window else {
            return;
        };
        let Ok(handle) = window.window_handle() else {
            return;
        };
        if let RawWindowHandle::AppKit(handle) = handle.as_raw() {
            unsafe {
                menu.show_context_menu_for_nsview(handle.ns_view.as_ptr(), position);
            }
        }
    }

    #[cfg(target_os = "windows")]
    {
        use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
        let Some(window) = window else {
            return;
        };
        let Ok(handle) = window.window_handle() else {
            return;
        };
        if let RawWindowHandle::Win32(handle) = handle.as_raw() {
            unsafe {
                menu.show_context_menu_for_hwnd(handle.hwnd.get() as isize, position);
            }
        }
    }

    #[cfg(any(
        target_os = "linux",
        target_os = "dragonfly",
        target_os = "freebsd",
        target_os = "netbsd",
        target_os = "openbsd"
    ))]
    {
        // GTK takes care of positioning the menu itself; a tiny hidden popup
        // window only gives the menu a widget to belong to.
        let _ = (window, position);
        show_gtk(menu);
    }

    #[cfg(not(any(
        target_os = "macos",
        target_os = "windows",
        target_os = "linux",
        target_os = "dragonfly",
        target_os = "freebsd",
        target_os = "netbsd",
        target_os = "openbsd"
    )))]
    {
        let _ = (menu, window, position);
    }
}

#[cfg(any(
    target_os = "linux",
    target_os = "dragonfly",
    target_os = "freebsd",
    target_os = "netbsd",
    target_os = "openbsd"
))]
fn show_gtk(menu: &Menu) {
    use gtk::prelude::*;

    if gtk::init().is_err() {
        return;
    }
    let window = gtk::Window::new(gtk::WindowType::Popup);
    window.set_decorated(false);
    window.set_default_size(1, 1);
    window.set_opacity(0.0);
    window.move_(-10000, -10000);
    window.show_all();
    menu.show_context_menu_for_gtk_window(&window, None);
    window.close();
}
