//! The "Guest Setup" dialog: what to install inside the guest so every
//! feature works, with commands ready to copy.

use adw::prelude::*;
use roomy_core::catalog::{self, Feature, Install};
use roomy_core::vm::Config;

fn copy_button(command: &str) -> gtk::Button {
    let copy =
        gtk::Button::builder().icon_name("edit-copy-symbolic").valign(gtk::Align::Center).tooltip_text("Copy").build();
    copy.add_css_class("flat");
    let command = command.to_owned();
    copy.connect_clicked(move |button| button.clipboard().set_text(&command));
    copy
}

/// A row showing a command with a button that copies it. A script of many lines gets a box to read it in.
fn command_row(title: &str, command: &str) -> adw::PreferencesRow {
    if !command.contains('\n') {
        let row = crate::plain_row(title, command);
        row.set_subtitle_selectable(true);
        row.add_css_class("property");
        row.add_suffix(&copy_button(command));
        return row.upcast();
    }
    let view = gtk::TextView::builder()
        .editable(false)
        .cursor_visible(false)
        .monospace(true)
        .top_margin(8)
        .bottom_margin(8)
        .left_margin(8)
        .right_margin(8)
        .build();
    view.buffer().set_text(command);
    let script = gtk::ScrolledWindow::builder().child(&view).has_frame(true).height_request(140).build();
    let name = gtk::Label::builder().label(title).xalign(0.0).hexpand(true).wrap(true).build();
    name.add_css_class("dim-label");
    name.add_css_class("caption");
    let heading = gtk::Box::new(gtk::Orientation::Horizontal, 12);
    heading.append(&name);
    heading.append(&copy_button(command));
    let content = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(6)
        .margin_top(6)
        .margin_bottom(12)
        .margin_start(12)
        .margin_end(12)
        .build();
    content.append(&heading);
    content.append(&script);
    adw::PreferencesRow::builder().title(title).activatable(false).child(&content).build()
}

pub fn show(parent: &impl IsA<gtk::Widget>, config: &Config, guest_agent: Option<bool>) {
    let page = adw::PreferencesPage::new();

    const WITHOUT: &str = "Without the helpers the virtual machine still works. These features do not.";
    let system = config.system();
    let how = match system.install_helpers {
        Some(Install::Download(_)) => {
            "Open this address in a browser inside the virtual machine, run the program it downloads, and restart \
             the guest."
        }
        _ => "Run this in a terminal inside the virtual machine.",
    };
    let helpers = adw::PreferencesGroup::builder()
        .title("Helpers inside the guest")
        .description(format!("{how} {WITHOUT}"))
        .build();
    match system.install_helpers {
        Some(Install::Command(command)) => helpers.add(&command_row(&format!("Install on {}", system.label), command)),
        Some(Install::Download(address)) => helpers.add(&command_row("Download", address)),
        None => {
            helpers.add(&crate::plain_row("Install", &catalog::generic_install_advice()));
            helpers.add(&command_row("Let the disk grow by itself", catalog::INSTALL_DISK_GROWER));
        }
    }
    for (helper, purpose) in system.helpers {
        helpers.add(&crate::plain_row(helper, purpose));
    }
    let status = match guest_agent {
        Some(true) => "Detected: the guest's agent is answering",
        Some(false) => "Not detected yet (it starts late in the guest's boot)",
        None => "Start the virtual machine to see whether its agent answers",
    };
    helpers.add(&crate::plain_row("Guest agent", status));
    page.add(&helpers);

    if !system.lacks.is_empty() {
        let lacking = adw::PreferencesGroup::builder()
            .title(format!("Not available in a {} guest", system.label))
            .description("Nothing that can be installed in the guest changes these.")
            .build();
        for (feature, why) in system.lacks {
            lacking.add(&crate::plain_row(&feature.title(), why));
        }
        page.add(&lacking);
    }

    let folders = adw::PreferencesGroup::builder().title("Shared folders").build();
    folders.set_visible(system.offers(Feature::SharedFolders));
    if config.shared_folders.is_empty() {
        folders.set_description(Some("This virtual machine has no shared folders. Add one in its settings."));
    } else {
        folders.set_description(Some(
            "A Linux guest with systemd 254 or newer (2023) mounts each folder by itself when it starts, at the \
             place named here. In any other guest, run the command inside the guest.",
        ));
    }
    for share in &config.shared_folders {
        let (shown, place) = (share.path.display(), catalog::guest_path(&share.name));
        folders.add(&crate::plain_row(&shown.to_string(), &format!("In the guest: {place}")));
        folders.add(&command_row("Mount it by hand, until the guest restarts", &catalog::mount_command(&share.name)));
        folders.add(&command_row(
            "Line for the guest's /etc/fstab, to mount it at every boot",
            &catalog::fstab_line(&share.name),
        ));
    }
    page.add(&folders);

    let toolbar = adw::ToolbarView::new();
    toolbar.add_top_bar(&adw::HeaderBar::new());
    toolbar.set_content(Some(&page));
    adw::Dialog::builder()
        .title("Guest Setup")
        .content_width(640)
        .content_height(620)
        .child(&toolbar)
        .build()
        .present(Some(parent));
}
