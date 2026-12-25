//! The offer to update a single-file roomy: a bar over the list of VMs and two entries in the menu.

use crate::Context;
use adw::prelude::*;
use gtk::{gio, glib};
use roomy_core::images::Curl;
use roomy_core::images::download::Progress;
use roomy_core::preferences::{self, Preferences};
use roomy_core::update::{self, Release, VERSION};
use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::Duration;

enum Stage {
    Quiet,
    Offered(Release),
    Downloading,
    Installed,
}

pub struct Updater {
    context: Rc<Context>,
    app: adw::Application,
    /// The single file roomy runs from.
    file: PathBuf,
    bar: adw::Banner,
    toasts: adw::ToastOverlay,
    stage: RefCell<Stage>,
}

/// Adds the bar and the menu entries to the main window, and looks for a newer roomy unless the
/// user switched that off. `None` where roomy was installed as a package, which updates it.
pub fn attach(
    context: &Rc<Context>,
    app: &adw::Application,
    window: &adw::ApplicationWindow,
    toolbar: &adw::ToolbarView,
    menu: &gio::Menu,
    toasts: &adw::ToastOverlay,
) -> Option<Rc<Updater>> {
    let file = roomy_core::env::single_file_release()?;
    // Titles carry other programs' words: shown as they are, never read as markup.
    let bar = adw::Banner::builder().use_markup(false).build();
    toolbar.add_top_bar(&bar);
    let updater = Rc::new(Updater {
        context: context.clone(),
        app: app.clone(),
        file,
        bar,
        toasts: toasts.clone(),
        stage: RefCell::new(Stage::Quiet),
    });
    updater.bar.connect_button_clicked(on!(&updater, |this, _| this.press()));

    let entries = gio::Menu::new();
    entries.append(Some("Check for Updates"), Some("win.check-for-updates"));
    entries.append(Some("Check for Updates Daily"), Some("win.daily-update-check"));
    menu.append_section(None, &entries);
    let check = gio::SimpleAction::new("check-for-updates", None);
    check.connect_activate(on!(&updater, |this, _, _| this.check(true)));
    window.add_action(&check);
    let daily = !preferences::load(&context.library).no_update_check;
    let daily_check = gio::SimpleAction::new_stateful("daily-update-check", None, &daily.to_variant());
    daily_check.connect_activate(on!(&updater, |this, action, _| {
        let daily = action.state().and_then(|state| state.get::<bool>()) != Some(true);
        let chosen = Preferences { no_update_check: !daily, ..preferences::load(&this.context.library) };
        match preferences::save(&this.context.library, &chosen) {
            Ok(()) => action.set_state(&daily.to_variant()),
            Err(e) => this.tell(&e.to_string()),
        }
    }));
    window.add_action(&daily_check);
    // A test run asks when it wants to, and not GitHub.
    if daily && crate::lab::directory().is_none() {
        updater.check(false);
    }
    Some(updater)
}

impl Updater {
    /// Looks for a newer roomy. When nobody `asked`, an answer from within the last day is used
    /// again, and only a newer release is worth a word.
    fn check(self: &Rc<Self>, asked: bool) {
        let env = self.context.env.clone();
        let weak = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            let good_for = if asked { Duration::ZERO } else { update::DAY };
            let found = gio::spawn_blocking(move || update::newest(&Curl::new(&env)?, good_for)).await;
            let (Some(this), Ok(found)) = (weak.upgrade(), found) else { return };
            if !matches!(*this.stage.borrow(), Stage::Quiet | Stage::Offered(_)) {
                return;
            }
            match found {
                Ok(release) if release.is_newer() => {
                    this.show(&format!("roomy {} is available", release.version), Some("Update"));
                    this.stage.replace(Stage::Offered(release));
                }
                Ok(_) if asked => this.tell(&format!("roomy {VERSION} is the newest version")),
                Err(e) if asked => this.tell(&format!("Could not check for updates: {e}")),
                _ => {}
            }
        });
    }

    /// The bar's button: update, try again or restart, as it says.
    pub fn press(self: &Rc<Self>) {
        match self.stage.replace(Stage::Downloading) {
            Stage::Offered(release) => self.install(release),
            Stage::Installed => {
                // Their curl would outlive this program, which is replaced rather than ended.
                self.context.downloads.stop_all();
                self.context.restart.set(true);
                self.app.quit();
            }
            other => drop(self.stage.replace(other)),
        }
    }

    /// What the bar says, while it is shown.
    pub fn shown(&self) -> Option<String> {
        self.bar.is_revealed().then(|| self.bar.title().to_string())
    }

    fn install(self: &Rc<Self>, release: Release) {
        let version = release.version.clone();
        self.show(&format!("Downloading roomy {version}…"), None);
        let (env, file) = (self.context.env.clone(), self.file.clone());
        let weak = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            let wanted = release.clone();
            let download = gio::spawn_blocking(move || update::start(&env, &Curl::new(&env)?, &wanted, &file));
            let outcome = match download.await {
                Ok(Ok(download)) => loop {
                    let Some(this) = weak.upgrade() else { return };
                    match download.progress() {
                        Progress::Fetching { done, total: Some(total) } if total > 0 => {
                            this.show(&format!("Downloading roomy {version}… {}%", done * 100 / total), None);
                        }
                        Progress::Fetching { .. } => {}
                        Progress::Checking => this.show(&format!("Checking roomy {version}…"), None),
                        Progress::Done(path) => break update::install(&path, &this.file).map_err(|e| e.to_string()),
                        Progress::Failed(why) => break Err(why),
                        Progress::Stopped => break Err("the download was stopped".to_owned()),
                    }
                    drop(this);
                    glib::timeout_future(Duration::from_millis(200)).await;
                },
                Ok(Err(e)) => Err(e.to_string()),
                Err(_) => Err("the download could not be started".to_owned()),
            };
            let Some(this) = weak.upgrade() else { return };
            match outcome {
                Ok(()) => {
                    let done =
                        format!("roomy {version} is installed. Virtual machines keep running when roomy restarts.");
                    this.show(&done, Some("Restart"));
                    this.stage.replace(Stage::Installed);
                }
                Err(why) => {
                    this.show(&format!("roomy {version} could not be installed: {why}"), Some("Try Again"));
                    this.stage.replace(Stage::Offered(release));
                }
            }
        });
    }

    fn show(&self, title: &str, button: Option<&str>) {
        self.bar.set_title(title);
        self.bar.set_button_label(button);
        self.bar.set_revealed(true);
    }

    fn tell(&self, message: &str) {
        crate::toast(&self.toasts, message, 8);
    }
}
