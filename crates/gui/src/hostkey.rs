//! The key for this computer: pressed in a VM's window, it hands the next
//! shortcut to this computer's desktop instead of the guest.

use crate::Context;
use adw::prelude::*;
use gtk::{gdk, glib};
use roomy_core::preferences::{self, Preferences};
use std::cell::Cell;
use std::rc::Rc;

pub type Combination = (gdk::Key, gdk::ModifierType);

pub const DEFAULT: Combination = (gdk::Key::g, gdk::ModifierType::CONTROL_MASK.union(gdk::ModifierType::ALT_MASK));

const RELEVANT: gdk::ModifierType = gdk::ModifierType::SHIFT_MASK
    .union(gdk::ModifierType::CONTROL_MASK)
    .union(gdk::ModifierType::ALT_MASK)
    .union(gdk::ModifierType::SUPER_MASK)
    .union(gdk::ModifierType::HYPER_MASK)
    .union(gdk::ModifierType::META_MASK);

/// Whether this key press is the fullscreen shortcut, with no other modifiers.
pub fn full_screen(key: gdk::Key, modifiers: gdk::ModifierType) -> bool {
    let ctrl_alt = gdk::ModifierType::CONTROL_MASK | gdk::ModifierType::ALT_MASK;
    let modifiers = modifiers & RELEVANT;
    matches!(key, gdk::Key::Return | gdk::Key::KP_Enter | gdk::Key::ISO_Enter) && modifiers == ctrl_alt
}

fn usable((key, modifiers): Combination) -> bool {
    let held = gdk::ModifierType::CONTROL_MASK | gdk::ModifierType::ALT_MASK | gdk::ModifierType::SUPER_MASK;
    modifiers.intersects(held) && !full_screen(key, modifiers)
}

/// The combination the user chose, or roomy's own. Only once GTK has started.
pub fn chosen(stored: Option<&str>) -> Combination {
    stored.and_then(gtk::accelerator_parse).filter(|combination| usable(*combination)).unwrap_or(DEFAULT)
}

pub fn label((key, modifiers): Combination) -> String {
    gtk::accelerator_get_label(key, modifiers).to_string()
}

/// Whether the key press being handled is the combination, whatever keyboard layout is in use.
pub fn pressed(controller: &gtk::EventControllerKey, (key, modifiers): Combination) -> bool {
    controller
        .current_event()
        .and_then(|event| event.downcast::<gdk::KeyEvent>().ok())
        .is_some_and(|event| event.matches(key, modifiers) != gdk::KeyMatch::None)
}

fn keep(context: &Context, combination: Combination) -> Result<(), String> {
    let (key, modifiers) = combination;
    let host_key = (combination != DEFAULT).then(|| gtk::accelerator_name(key, modifiers).to_string());
    let chosen = Preferences { host_key, ..preferences::load(&context.library) };
    preferences::save(&context.library, &chosen).map_err(|e| e.to_string())?;
    context.host_key.set(combination);
    Ok(())
}

fn show_current(
    context: &Context,
    page: &adw::StatusPage,
    reset: &gtk::Button,
    listening: &Cell<bool>,
    problem: Option<&str>,
) {
    listening.set(false);
    page.set_title(&glib::markup_escape_text(&label(context.host_key.get())));
    reset.set_visible(context.host_key.get() != DEFAULT);
    if let Some(problem) = problem {
        page.set_title(&glib::markup_escape_text(problem));
    }
}

/// Opens the dialog that shows the combination and lets the user choose another.
pub fn show(context: &Rc<Context>, parent: &impl IsA<gtk::Widget>) {
    const ASK: &str = "Press the new combination: Ctrl, Alt or Super together with another key. Esc cancels.";
    let page = adw::StatusPage::builder()
        .icon_name("input-keyboard-symbolic")
        .description(
            "Press this in a virtual machine's window, and the next shortcut you press, such as Alt+Tab, goes to \
             this computer instead of the guest.",
        )
        .build();
    let change = gtk::Button::builder().label("Change…").css_classes(["pill"]).build();
    let reset = gtk::Button::builder().label("Use Ctrl+Alt+G").css_classes(["pill"]).build();
    let buttons = gtk::Box::builder().spacing(12).halign(gtk::Align::Center).build();
    buttons.append(&change);
    buttons.append(&reset);
    page.set_child(Some(&buttons));
    let toolbar = adw::ToolbarView::new();
    toolbar.add_top_bar(&adw::HeaderBar::new());
    toolbar.set_content(Some(&page));
    let dialog = adw::Dialog::builder()
        .title("Key for This Computer")
        .content_width(480)
        .content_height(400)
        .child(&toolbar)
        .build();

    let listening = Rc::new(Cell::new(false));
    show_current(context, &page, &reset, &listening, None);
    change.connect_clicked({
        let (page, listening) = (page.downgrade(), listening.clone());
        move |_| {
            if let Some(page) = page.upgrade() {
                listening.set(true);
                page.set_title(ASK);
            }
        }
    });
    reset.connect_clicked({
        let context = context.clone();
        let (page, reset) = (page.downgrade(), reset.downgrade());
        let listening = listening.clone();
        move |_| {
            let (Some(page), Some(reset)) = (page.upgrade(), reset.upgrade()) else { return };
            show_current(&context, &page, &reset, &listening, keep(&context, DEFAULT).err().as_deref());
        }
    });

    let keys = gtk::EventControllerKey::new();
    keys.set_propagation_phase(gtk::PropagationPhase::Capture);
    keys.connect_key_pressed({
        let context = context.clone();
        let (page, reset) = (page.downgrade(), reset.downgrade());
        let listening = listening.clone();
        move |controller, key, _, modifiers| {
            let event = controller.current_event().and_then(|event| event.downcast::<gdk::KeyEvent>().ok());
            let is_modifier = event.is_some_and(|event| event.is_modifier());
            if !listening.get() {
                return glib::Propagation::Proceed;
            }
            if is_modifier {
                return glib::Propagation::Stop;
            }
            let combination = (key.to_lower(), modifiers & RELEVANT);
            if key == gdk::Key::Escape && combination.1.is_empty() {
                if let (Some(page), Some(reset)) = (page.upgrade(), reset.upgrade()) {
                    show_current(&context, &page, &reset, &listening, None);
                }
            } else if usable(combination)
                && let (Some(page), Some(reset)) = (page.upgrade(), reset.upgrade())
            {
                show_current(&context, &page, &reset, &listening, keep(&context, combination).err().as_deref());
            }
            glib::Propagation::Stop
        }
    });
    dialog.add_controller(keys);
    dialog.present(Some(parent));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn full_screen_needs_only_control_and_alt() {
        let ctrl = gdk::ModifierType::CONTROL_MASK;
        let alt = gdk::ModifierType::ALT_MASK;
        assert!(full_screen(gdk::Key::Return, ctrl | alt));
        assert!(!full_screen(gdk::Key::Return, ctrl | alt | gdk::ModifierType::SHIFT_MASK));
        assert!(!full_screen(gdk::Key::g, ctrl | alt));
    }

    #[test]
    fn chooser_and_handler_agree_on_extra_modifiers() {
        let ctrl_alt = gdk::ModifierType::CONTROL_MASK | gdk::ModifierType::ALT_MASK;
        let shift = gdk::ModifierType::SHIFT_MASK;
        assert!(!usable((gdk::Key::Return, ctrl_alt)));
        assert!(usable((gdk::Key::Return, ctrl_alt | shift)));
        assert!(usable(DEFAULT));
        assert!(!usable((gdk::Key::g, gdk::ModifierType::SHIFT_MASK)));
    }
}
