//! Native macOS terminal context menu.
//!
//! Uses the system `NSMenu` so its background, separators, hover and
//! vibrancy match the rest of macOS (and cmux) instead of a hand-drawn
//! approximation.

use std::sync::Mutex;

use objc2::rc::Retained;
use objc2::{define_class, msg_send, sel, AnyThread};
use objc2_app_kit::{
    NSApplication, NSEvent, NSEventModifierFlags, NSImage, NSMenu, NSMenuItem, NSView,
};
use objc2_foundation::{MainThreadMarker, NSObject, NSString};

use crate::{MenuAction, Msg, MENU_ITEMS};

static MENU_PROXY: Mutex<Option<winit::event_loop::EventLoopProxy<Msg>>> = Mutex::new(None);

pub fn set_proxy(proxy: winit::event_loop::EventLoopProxy<Msg>) {
    if let Ok(mut slot) = MENU_PROXY.lock() {
        *slot = Some(proxy);
    }
}

fn dispatch(action: MenuAction) {
    if let Ok(slot) = MENU_PROXY.lock() {
        if let Some(proxy) = slot.as_ref() {
            let _ = proxy.send_event(Msg::MenuAction(action));
        }
    }
}

define_class!(
    // SAFETY: NSObject has no subclassing requirements and we only expose a
    // single action method that reads the item tag.
    #[unsafe(super(NSObject))]
    #[name = "LumenMenuTarget"]
    #[ivars = ()]
    struct MenuTarget;

    impl MenuTarget {
        #[unsafe(method(handleMenu:))]
        fn handle_menu(&self, sender: &NSMenuItem) {
            let tag = sender.tag();
            if tag >= 0 {
                if let Some(entry) = MENU_ITEMS.get(tag as usize) {
                    dispatch(entry.action);
                }
            }
        }
    }
);

impl MenuTarget {
    fn new() -> Retained<Self> {
        let this = Self::alloc().set_ivars(());
        unsafe { msg_send![super(this), init] }
    }
}

fn symbol_name(action: MenuAction) -> &'static str {
    match action {
        MenuAction::Copy => "doc.on.doc",
        MenuAction::Paste => "doc.on.clipboard",
        MenuAction::SplitRow => "rectangle.split.1x2",
        MenuAction::SplitColumn => "rectangle.split.2x1",
        MenuAction::Autofill => "sparkles",
    }
}

fn key_equivalent(action: MenuAction) -> Option<(&'static str, NSEventModifierFlags)> {
    match action {
        MenuAction::Copy => Some(("c", NSEventModifierFlags::Command)),
        MenuAction::Paste => Some(("v", NSEventModifierFlags::Command)),
        MenuAction::SplitRow => Some((
            "D",
            NSEventModifierFlags::Command | NSEventModifierFlags::Shift,
        )),
        MenuAction::SplitColumn => Some(("d", NSEventModifierFlags::Command)),
        MenuAction::Autofill => None,
    }
}

pub fn show(copy_enabled: bool) {
    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    let target = MenuTarget::new();
    let menu = NSMenu::new(mtm);
    menu.setAutoenablesItems(false);

    for (index, entry) in MENU_ITEMS.iter().enumerate() {
        if index == 2 || index == 4 {
            menu.addItem(&NSMenuItem::separatorItem(mtm));
        }
        let item = NSMenuItem::new(mtm);
        item.setTitle(&NSString::from_str(entry.label));
        unsafe {
            item.setAction(Some(sel!(handleMenu:)));
            item.setTarget(Some(&target));
        }
        item.setTag(index as isize);
        if let Some((key, mask)) = key_equivalent(entry.action) {
            item.setKeyEquivalent(&NSString::from_str(key));
            item.setKeyEquivalentModifierMask(mask);
        }
        if let Some(image) = NSImage::imageWithSystemSymbolName_accessibilityDescription(
            &NSString::from_str(symbol_name(entry.action)),
            None,
        ) {
            item.setImage(Some(&image));
        }
        let enabled = match entry.action {
            MenuAction::Copy => copy_enabled,
            _ => true,
        };
        item.setEnabled(enabled);
        menu.addItem(&item);
    }

    let app = NSApplication::sharedApplication(mtm);
    let Some(window) = app.keyWindow() else {
        return;
    };
    let Some(view): Option<Retained<NSView>> = window.contentView() else {
        return;
    };
    let screen_point = NSEvent::mouseLocation();
    let window_point = window.convertPointFromScreen(screen_point);
    let local = view.convertPoint_fromView(window_point, None);
    menu.popUpMenuPositioningItem_atLocation_inView(None, local, Some(&view));
}
