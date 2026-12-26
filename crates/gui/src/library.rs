//! The main window: the list of virtual machines.

use crate::machine::Machine;
use crate::update::Updater;
use crate::{Context, create, doctor, downloads, hostkey};
use adw::prelude::*;
use gtk::{cairo, gdk, gio, glib, graphene, gsk, pango};
use roomy_core::catalog::GuestSystem;
use roomy_core::control::{self, State};
use roomy_core::library;
use roomy_core::usage::{self, Sample};
use roomy_core::vm::{Config, Folder};
use std::cell::{Cell, RefCell};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// One line of the library file, with what could be found out about it.
struct Entry {
    dir: PathBuf,
    vm: Result<Status, String>,
}

/// What a loaded VM's row shows, gathered off the window's thread.
struct Status {
    folder: Folder,
    config: Config,
    state: State,
    usage: Option<Sample>,
    disk: Option<usage::Disk>,
    gpu: bool,
    saved: Option<SavedState>,
}

struct SavedState {
    size: u64,
    modified: Option<SystemTime>,
}

struct Figures {
    running: bool,
    rates: Option<usage::Rates>,
    memory_fraction: Option<f64>,
    disk: Option<usage::Disk>,
    disk_fraction: Option<f64>,
}

struct Row {
    dir: PathBuf,
    row: gtk::ListBoxRow,
    title: gtk::Label,
    state: gtk::Label,
    start: gtk::Button,
    info: gtk::MenuButton,
    circles: gtk::Box,
    cpu: Circle,
    ram: Circle,
    disk: Circle,
    details: DetailsUI,
    previous: RefCell<Option<Sample>>,
    shown_state: Cell<Option<State>>,
    /// The VM's screen as its window last showed it, and a stand-in for VMs never seen yet.
    thumbnail: gtk::Picture,
    no_thumbnail: gtk::Image,
    /// What is shown now, to load a picture again only when it changes.
    shown: RefCell<Shown>,
}

#[derive(PartialEq)]
enum Shown {
    StandIn,
    /// The picture of the screen saved at this time.
    Saved(std::time::SystemTime),
    /// The logo with this id, in the dark style or the light one.
    Logo(String, bool),
}

struct Circle {
    root: gtk::Overlay,
    arc: gtk::DrawingArea,
    value: gtk::Label,
    fraction: Rc<Cell<f64>>,
    tooltip: &'static str,
    /// The tooltip while the figure is not known.
    unknown: &'static str,
    shown: Cell<bool>,
}

impl Circle {
    fn new(name: &str, tooltip: &'static str, unknown: &'static str) -> Self {
        let track = gtk::DrawingArea::new();
        track.set_size_request(64, 64);
        track.set_can_target(false);
        track.set_draw_func(|area, cr, width, height| {
            let color = area.color();
            let (red, green, blue) = (f64::from(color.red()), f64::from(color.green()), f64::from(color.blue()));
            cr.set_source_rgba(red, green, blue, f64::from(color.alpha()) * 0.12);
            cr.set_line_width(5.0);
            cr.set_line_cap(cairo::LineCap::Round);
            cr.arc(f64::from(width) / 2.0, f64::from(height) / 2.0, 29.5, 0.0, std::f64::consts::TAU);
            let _ = cr.stroke();
        });

        let arc = gtk::DrawingArea::new();
        arc.set_size_request(64, 64);
        arc.set_can_target(false);
        let fraction = Rc::new(Cell::new(0.0_f64));
        {
            let fraction = fraction.clone();
            arc.set_draw_func(move |area, cr, width, height| {
                let fraction = fraction.get().clamp(0.0, 1.0);
                if percent(fraction) == 0 {
                    return;
                }
                let color = area.color();
                let alpha = if area.has_css_class("accent") || area.has_css_class("warning") {
                    f64::from(color.alpha())
                } else {
                    f64::from(color.alpha()) * 0.45
                };
                cr.set_source_rgba(f64::from(color.red()), f64::from(color.green()), f64::from(color.blue()), alpha);
                cr.set_line_width(5.0);
                cr.set_line_cap(cairo::LineCap::Round);
                let start = -std::f64::consts::FRAC_PI_2;
                cr.arc(
                    f64::from(width) / 2.0,
                    f64::from(height) / 2.0,
                    29.5,
                    start,
                    start + std::f64::consts::TAU * fraction,
                );
                if fraction >= 1.0 {
                    cr.close_path();
                }
                let _ = cr.stroke();
            });
        }

        let value = gtk::Label::new(Some("?"));
        value.set_halign(gtk::Align::Center);
        value.set_attributes(Some(&label_attrs(13, pango::Weight::Bold, true)));
        let caption = gtk::Label::new(Some(name));
        caption.set_halign(gtk::Align::Center);
        caption.set_attributes(Some(&label_attrs(10, pango::Weight::Semibold, false)));
        caption.set_opacity(0.65);
        let text = gtk::Box::new(gtk::Orientation::Vertical, 0);
        text.set_halign(gtk::Align::Center);
        text.set_valign(gtk::Align::Center);
        text.set_can_target(false);
        text.append(&value);
        text.append(&caption);

        let root = gtk::Overlay::new();
        root.set_size_request(64, 64);
        root.set_opacity(0.0);
        root.set_can_target(false);
        root.set_child(Some(&track));
        root.add_overlay(&arc);
        root.add_overlay(&text);
        Self { root, arc, value, fraction, tooltip, unknown, shown: Cell::new(false) }
    }

    fn update(&self, fraction: Option<f64>, shown: bool, active: bool) {
        let fraction = fraction.map(|value| value.clamp(0.0, 1.0));
        let shown_changed = self.shown.replace(shown) != shown;
        if shown_changed {
            self.root.set_opacity(if shown { 1.0 } else { 0.0 });
            self.root.set_can_target(shown);
        }
        let tooltip = shown.then_some(if fraction.is_some() { self.tooltip } else { self.unknown });
        if self.root.tooltip_text().as_deref() != tooltip {
            self.root.set_tooltip_text(tooltip);
        }
        let new_fraction = fraction.unwrap_or(0.0);
        let old_fraction = self.fraction.replace(new_fraction);
        let text = fraction.map(percent_text).unwrap_or_else(|| "?".to_owned());
        let current = self.value.text();
        if current.as_str() != text {
            self.value.set_text(&text);
        }
        let wanted = if !active {
            None
        } else if fraction.is_some_and(|value| value > 0.85) {
            Some("warning")
        } else {
            Some("accent")
        };
        let mut style_changed = false;
        for class in ["accent", "warning"] {
            let has = self.arc.has_css_class(class);
            let want = wanted == Some(class);
            if has != want {
                style_changed = true;
                if want {
                    self.arc.add_css_class(class);
                } else {
                    self.arc.remove_css_class(class);
                }
            }
        }
        if shown_changed || old_fraction != new_fraction || style_changed {
            self.arc.queue_draw();
        }
    }

    fn text(&self) -> Option<String> {
        self.shown.get().then(|| self.value.text().to_string())
    }
}

struct DetailLine {
    root: gtk::Box,
    name: gtk::Label,
    value: gtk::Label,
    bar: Option<gtk::ProgressBar>,
}

impl DetailLine {
    fn new(with_bar: bool) -> Self {
        let root = gtk::Box::new(gtk::Orientation::Vertical, 6);
        root.set_visible(false);
        let top = gtk::Box::new(gtk::Orientation::Horizontal, 24);
        let name = gtk::Label::new(None);
        name.set_halign(gtk::Align::Start);
        name.set_hexpand(true);
        name.set_xalign(0.0);
        name.add_css_class("dim-label");
        let value = gtk::Label::new(None);
        value.set_halign(gtk::Align::End);
        value.set_xalign(1.0);
        value.set_attributes(Some(&tabular_attrs()));
        top.append(&name);
        top.append(&value);
        root.append(&top);
        let bar = with_bar.then(|| {
            let bar = gtk::ProgressBar::new();
            bar.set_show_text(false);
            root.append(&bar);
            bar
        });
        Self { root, name, value, bar }
    }

    fn show(&self, name: &str, value: &str, fraction: Option<f64>) {
        self.root.set_visible(true);
        self.name.set_text(name);
        self.value.set_text(value);
        if let Some(bar) = &self.bar {
            bar.set_visible(fraction.is_some());
            if let Some(fraction) = fraction {
                bar.set_fraction(fraction.clamp(0.0, 1.0));
            }
        }
    }

    fn hide(&self) {
        self.root.set_visible(false);
    }
}

struct DetailsUI {
    root: gtk::Box,
    heading: gtk::Label,
    processor: DetailLine,
    memory: DetailLine,
    held: DetailLine,
    disk: DetailLine,
    disk_read: DetailLine,
    disk_write: DetailLine,
    running_for: DetailLine,
    saved_state: DetailLine,
    suspended: DetailLine,
    gpu: DetailLine,
}

impl DetailsUI {
    fn new() -> Self {
        let root = gtk::Box::new(gtk::Orientation::Vertical, 12);
        root.set_margin_top(10);
        root.set_margin_bottom(10);
        root.set_margin_start(10);
        root.set_margin_end(10);
        root.set_width_request(280);
        root.add_css_class("usage-details");
        let heading = gtk::Label::builder().xalign(0.0).ellipsize(pango::EllipsizeMode::End).build();
        heading.add_css_class("heading");
        root.append(&heading);
        let processor = DetailLine::new(true);
        let memory = DetailLine::new(true);
        let held = DetailLine::new(false);
        let disk = DetailLine::new(true);
        let disk_read = DetailLine::new(false);
        let disk_write = DetailLine::new(false);
        let running_for = DetailLine::new(false);
        let saved_state = DetailLine::new(false);
        let suspended = DetailLine::new(false);
        let gpu = DetailLine::new(false);
        for line in
            [&processor, &memory, &disk, &held, &disk_read, &disk_write, &running_for, &saved_state, &suspended, &gpu]
        {
            root.append(&line.root);
        }
        root.insert_child_after(&gtk::Separator::new(gtk::Orientation::Horizontal), Some(&disk.root));
        held.root.set_tooltip_text(Some(
            "What the virtual machine takes from this computer's memory right now. \
             It can be more than the guest uses, because memory the guest has freed is not handed back.",
        ));
        Self {
            root,
            heading,
            processor,
            memory,
            held,
            disk,
            disk_read,
            disk_write,
            running_for,
            saved_state,
            suspended,
            gpu,
        }
    }

    fn update(&self, info: &Status, figures: &Figures) {
        self.heading.set_text(&info.config.name);
        let disk_value = match figures.disk {
            Some(disk) => format!("{} of {} GB", gb_text(disk.used), gb_text(disk.size)),
            None => "?".to_owned(),
        };
        if figures.running {
            let cpu = figures.rates.map(|rates| rates.cpu);
            let processor = match (info.usage, cpu) {
                (Some(sample), Some(cpu)) => {
                    let cores = if sample.cpus == 1 { "core" } else { "cores" };
                    format!("{} of {} {cores}", percent_text(cpu), sample.cpus)
                }
                _ => "?".to_owned(),
            };
            self.processor.show("Processor", &processor, cpu);
            let memory = match info.usage {
                Some(sample) => match sample.memory {
                    Some(memory) if memory.total > 0 => {
                        format!("{} of {} GB", gb_text(memory.used()), gb_text(memory.total))
                    }
                    Some(_) => "?".to_owned(),
                    None => "Not reported by the guest".to_owned(),
                },
                None => "?".to_owned(),
            };
            self.memory.show("Memory", &memory, figures.memory_fraction);
            let held = match info.usage {
                Some(sample) => format!("{} GB", gb_text(sample.memory_held)),
                None => "?".to_owned(),
            };
            self.held.show("Memory taken from this computer", &held, None);
            let (read, written) = match (info.usage, figures.rates) {
                (Some(_), Some(rates)) => (rate_text(rates.disk_read), rate_text(rates.disk_written)),
                _ => ("?".to_owned(), "?".to_owned()),
            };
            self.disk_read.show("Disk reading", &read, None);
            self.disk_write.show("Disk writing", &written, None);
            let running_for = match info.usage {
                Some(sample) => running_for_text(sample.at_ms),
                None => "?".to_owned(),
            };
            self.running_for.show("Running for", &running_for, None);
            self.saved_state.hide();
            self.suspended.hide();
        } else {
            self.processor.show("Processors", &info.config.cpus.to_string(), None);
            let memory_bytes = info.config.memory_mb.saturating_mul(1024 * 1024);
            self.memory.show("Memory", &format!("{} GB", gb_text(memory_bytes)), None);
            self.held.hide();
            self.disk_read.hide();
            self.disk_write.hide();
            self.running_for.hide();
            if info.state == State::Suspended {
                let saved = match &info.saved {
                    Some(saved) => format!("{} GB", gb_text(saved.size)),
                    None => "?".to_owned(),
                };
                self.saved_state.show("Saved state", &saved, None);
                let when = match info.saved.as_ref().and_then(|saved| saved.modified) {
                    Some(time) => suspended_text(time),
                    None => "?".to_owned(),
                };
                self.suspended.show("Suspended", &when, None);
            } else {
                self.saved_state.hide();
                self.suspended.hide();
            }
        }
        self.disk.show("Disk", &disk_value, figures.disk_fraction);
        self.gpu.show("GPU acceleration", if info.gpu { "On" } else { "Off" }, None);
    }
}

fn label_attrs(size: i32, weight: pango::Weight, tabular: bool) -> pango::AttrList {
    let attrs = pango::AttrList::new();
    attrs.insert(pango::AttrSize::new_size_absolute(size * pango::SCALE));
    attrs.insert(pango::AttrInt::new_weight(weight));
    if tabular {
        attrs.insert(pango::AttrFontFeatures::new("tnum=1"));
    }
    attrs
}

fn tabular_attrs() -> pango::AttrList {
    let attrs = pango::AttrList::new();
    attrs.insert(pango::AttrFontFeatures::new("tnum=1"));
    attrs
}

fn percent(fraction: f64) -> u8 {
    (fraction.clamp(0.0, 1.0) * 100.0).round_ties_even() as u8
}

fn percent_text(fraction: f64) -> String {
    format!("{}%", percent(fraction))
}

fn gb_text(bytes: u64) -> String {
    let gb = bytes as f64 / 1024.0 / 1024.0 / 1024.0;
    let tenths = (gb * 10.0).round();
    if tenths < 100.0 {
        let text = format!("{:.1}", tenths / 10.0);
        text.strip_suffix(".0").unwrap_or(&text).to_owned()
    } else {
        format!("{gb:.0}")
    }
}

fn rate_text(bytes_per_second: f64) -> String {
    let kb = bytes_per_second.max(0.0) / 1024.0;
    if kb < 1024.0 {
        format!("{kb:.0} KB/s")
    } else {
        let mb = kb / 1024.0;
        let tenths = (mb * 10.0).round();
        if tenths < 100.0 {
            let text = format!("{:.1}", tenths / 10.0);
            format!("{} MB/s", text.strip_suffix(".0").unwrap_or(&text))
        } else {
            format!("{mb:.0} MB/s")
        }
    }
}

fn running_for_text(at_ms: u64) -> String {
    let minutes = at_ms / 60_000;
    if minutes == 0 {
        return "under a minute".to_owned();
    }
    if minutes < 60 {
        return format!("{minutes} min");
    }
    let hours = minutes / 60;
    let minutes = minutes % 60;
    if hours < 24 {
        if minutes == 0 { format!("{hours} h") } else { format!("{hours} h {minutes} min") }
    } else {
        let days = hours / 24;
        let hours = hours % 24;
        if hours == 0 { format!("{days} d") } else { format!("{days} d {hours} h") }
    }
}

fn suspended_text(time: SystemTime) -> String {
    let Ok(seconds) = time.duration_since(UNIX_EPOCH).map(|elapsed| elapsed.as_secs() as i64) else {
        return "?".to_owned();
    };
    let (Ok(when), Ok(now)) = (glib::DateTime::from_unix_local(seconds), glib::DateTime::now_local()) else {
        return "?".to_owned();
    };
    let same_day = |first: &glib::DateTime, second: &glib::DateTime| {
        first.year() == second.year()
            && first.month() == second.month()
            && first.day_of_month() == second.day_of_month()
    };
    let time = format!("{:02}:{:02}", when.hour(), when.minute());
    if same_day(&when, &now) {
        format!("today {time}")
    } else if now.add_days(-1).is_ok_and(|yesterday| same_day(&when, &yesterday)) {
        format!("yesterday {time}")
    } else {
        const MONTHS: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];
        let month = MONTHS.get((when.month() - 1).max(0) as usize).copied().unwrap_or("Jan");
        format!("{} {month} {}", when.day_of_month(), when.year())
    }
}

impl Row {
    fn update(&self, info: &Status) {
        if info.config.thumbnail {
            self.show_picture(Some(&info.folder.thumbnail()), None);
        } else {
            self.show_picture(None, Some(roomy_core::images::logo_id(&info.config)));
        }
        self.title.set_text(&info.config.name);
        self.state.set_text(crate::state_words(info.state));
        self.state.set_tooltip_text(None);
        self.row.set_activatable(true);
        self.circles.set_visible(true);
        self.start.set_visible(true);
        self.start.set_sensitive(matches!(info.state, State::Off | State::Suspended));
        self.start.set_tooltip_text(Some(if info.state == State::Suspended { "Continue" } else { "Start" }));
        self.info.set_visible(true);

        let running = matches!(info.state, State::Running | State::Paused);
        let rates = if running {
            info.usage.and_then(|latest| {
                let previous = self.previous.replace(Some(latest));
                previous.and_then(|before| usage::rates(&before, &latest))
            })
        } else {
            self.previous.replace(None);
            None
        };
        let memory_fraction = if running {
            info.usage
                .and_then(|sample| sample.memory)
                .filter(|memory| memory.total > 0)
                .map(|memory| memory.used() as f64 / memory.total as f64)
        } else {
            None
        };
        let disk = info.disk.and_then(|disk| (disk.size > 0).then_some(disk));
        let disk_fraction = disk.map(|disk| disk.used as f64 / disk.size as f64);
        let figures = Figures { running, rates, memory_fraction, disk, disk_fraction };
        if running {
            self.cpu.update(rates.map(|rates| rates.cpu), true, true);
            self.ram.update(memory_fraction, true, true);
            self.disk.update(disk_fraction, true, true);
        } else {
            self.cpu.update(None, false, false);
            self.ram.update(None, false, false);
            self.disk.update(disk_fraction, true, false);
        }
        self.details.update(info, &figures);
        self.shown_state.set(Some(info.state));
    }

    fn show_unavailable(&self, dir: &Path, problem: &str) {
        self.show_picture(None, None);
        self.title.set_text(&dir.display().to_string());
        self.state.set_text(&format!("Not available: {problem}"));
        self.state.set_tooltip_text(Some(problem));
        self.row.set_activatable(false);
        self.circles.set_visible(false);
        self.start.set_visible(false);
        self.info.set_visible(false);
        self.info.popdown();
        self.cpu.update(None, false, false);
        self.ram.update(None, false, false);
        self.disk.update(None, false, false);
        self.previous.replace(None);
        self.shown_state.set(None);
    }

    /// Shows the picture of the screen saved at `saved_at`, else the logo with the id
    /// `logo_of`, else the stand-in.
    fn show_picture(&self, saved_at: Option<&Path>, logo_of: Option<&str>) {
        let saved = saved_at.and_then(|path| std::fs::metadata(path).and_then(|file| file.modified()).ok());
        let wanted = match (saved, logo_of) {
            (Some(at), _) => Shown::Saved(at),
            (None, Some(id)) => Shown::Logo(id.to_owned(), adw::StyleManager::default().is_dark()),
            (None, None) => Shown::StandIn,
        };
        if *self.shown.borrow() == wanted {
            return;
        }
        let picture: Option<gdk::Paintable> = match &wanted {
            Shown::Saved(_) => {
                saved_at.and_then(|path| gdk::Texture::from_filename(path).ok()).and_then(|p| rounded(&p))
            }
            Shown::Logo(id, dark) => logo_tile(id, *dark),
            Shown::StandIn => None,
        };
        self.no_thumbnail.set_visible(picture.is_none());
        self.thumbnail.set_paintable(picture.or_else(blank_tile).as_ref());
        self.shown.replace(wanted);
    }
}

const TILE: (f32, f32) = (102.0, 64.0);

fn tile() -> graphene::Rect {
    graphene::Rect::new(0.0, 0.0, TILE.0, TILE.1)
}

fn tile_paintable(snapshot: gtk::Snapshot) -> Option<gdk::Paintable> {
    snapshot.to_paintable(Some(&graphene::Size::new(TILE.0, TILE.1)))
}

fn info_icon() -> gtk::DrawingArea {
    let icon = gtk::DrawingArea::new();
    icon.set_size_request(16, 16);
    icon.set_can_target(false);
    let path = gsk::Path::parse(
        "M5.75 6.5H8.5a1 1 0 0 1 1 1V12.5h1.25a1 1 0 0 1 0 2h-5.5a1 1 0 0 1 0-2H6.5V8.5h-.75a1 1 0 0 1 0-2z",
    )
    .ok();
    icon.set_draw_func(move |area, cr, width, height| {
        cr.translate(f64::from(width - 16) / 2.0, f64::from(height - 16) / 2.0);
        let color = area.color();
        cr.set_source_rgba(
            f64::from(color.red()),
            f64::from(color.green()),
            f64::from(color.blue()),
            f64::from(color.alpha()),
        );
        cr.arc(8.0, 3.0, 2.0, 0.0, std::f64::consts::TAU);
        let _ = cr.fill();
        if let Some(path) = &path {
            path.to_cairo(cr);
            let _ = cr.fill();
        }
    });
    icon
}

/// A picture of a screen filling a tile, cut at the edges where its shape differs.
fn rounded(picture: &gdk::Texture) -> Option<gdk::Paintable> {
    let (width, height) = (picture.width().max(1) as f32, picture.height().max(1) as f32);
    let scale = (TILE.0 / width).max(TILE.1 / height);
    let (width, height) = (width * scale, height * scale);
    let place = graphene::Rect::new((TILE.0 - width) / 2.0, (TILE.1 - height) / 2.0, width, height);
    let snapshot = gtk::Snapshot::new();
    snapshot.push_rounded_clip(&gsk::RoundedRect::from_rect(tile(), 8.0));
    snapshot.append_scaled_texture(picture, gsk::ScalingFilter::Trilinear, &place);
    snapshot.pop();
    tile_paintable(snapshot)
}

fn blank_tile() -> Option<gdk::Paintable> {
    let snapshot = gtk::Snapshot::new();
    snapshot.push_rounded_clip(&gsk::RoundedRect::from_rect(tile(), 8.0));
    snapshot.append_color(&gdk::RGBA::new(0.5, 0.5, 0.5, 0.14), &tile());
    snapshot.pop();
    tile_paintable(snapshot)
}

/// A logo on a tile tinted with the logo's own colour. `None` for an id without a logo.
fn logo_tile(id: &str, dark: bool) -> Option<gdk::Paintable> {
    let logo = downloads::logo_texture(id, dark)?;
    let (width, height) = (logo.width().max(1) as usize, logo.height().max(1) as usize);
    let mut pixels = vec![0u8; width * height * 4];
    logo.download(&mut pixels, width * 4);
    // A pixel is blue, green, red and alpha, the colours already multiplied by alpha.
    let sum = |channel: usize| pixels.iter().skip(channel).step_by(4).map(|v| u64::from(*v)).sum::<u64>() as f32;
    let alpha = sum(3).max(1.0);
    let tint = gdk::RGBA::new(sum(2) / alpha, sum(1) / alpha, sum(0) / alpha, 0.22);

    let scale = (40.0 / width as f32).min(40.0 / height as f32);
    let (logo_width, logo_height) = (width as f32 * scale, height as f32 * scale);
    let place = graphene::Rect::new((TILE.0 - logo_width) / 2.0, (TILE.1 - logo_height) / 2.0, logo_width, logo_height);
    let snapshot = gtk::Snapshot::new();
    snapshot.push_rounded_clip(&gsk::RoundedRect::from_rect(tile(), 8.0));
    snapshot.append_color(&tint, &tile());
    snapshot.pop();
    snapshot.append_scaled_texture(&logo, gsk::ScalingFilter::Trilinear, &place);
    tile_paintable(snapshot)
}

pub struct Library {
    context: Rc<Context>,
    app: adw::Application,
    window: adw::ApplicationWindow,
    toasts: adw::ToastOverlay,
    stack: gtk::Stack,
    list: gtk::ListBox,
    rows: RefCell<Vec<Row>>,
    machines: RefCell<Vec<Rc<Machine>>>,
    refreshing: Cell<bool>,
    updater: Option<Rc<Updater>>,
    /// The doctor's last verdict, for roomy's own test runs.
    pub doctor_verdict: RefCell<Option<String>>,
}

impl Library {
    pub fn open(context: &Rc<Context>, app: &adw::Application) -> Rc<Library> {
        let new_button =
            gtk::Button::builder().icon_name("list-add-symbolic").tooltip_text("New virtual machine").build();
        let menu = gio::Menu::new();
        menu.append(Some("Download a System…"), Some("win.downloads"));
        menu.append(Some("Add Existing…"), Some("win.add-existing"));
        menu.append(Some("Check This Computer…"), Some("win.doctor"));
        menu.append(Some("Key for This Computer…"), Some("win.host-key"));
        let header = adw::HeaderBar::new();
        header.pack_start(&new_button);
        header.pack_end(
            &gtk::MenuButton::builder().icon_name("open-menu-symbolic").menu_model(&menu).tooltip_text("Menu").build(),
        );

        let create_button = gtk::Button::with_label("Create a Virtual Machine");
        create_button.set_halign(gtk::Align::Center);
        create_button.add_css_class("pill");
        create_button.add_css_class("suggested-action");
        let empty = adw::StatusPage::builder()
            .icon_name("computer-symbolic")
            .title("No Virtual Machines Yet")
            .description("Each virtual machine lives in a folder of its own that you can move, copy or back up.")
            .child(&create_button)
            .build();

        let list = gtk::ListBox::builder().selection_mode(gtk::SelectionMode::None).valign(gtk::Align::Start).build();
        list.add_css_class("boxed-list");
        let css = gtk::CssProvider::new();
        css.load_from_string(
            ".usage-details progressbar > trough, .usage-details progressbar > trough > progress \
             { min-height: 5px; border-radius: 3px; }",
        );
        gtk::style_context_add_provider_for_display(
            &gdk::Display::default().expect("a window needs a display"),
            &css,
            gtk::STYLE_PROVIDER_PRIORITY_APPLICATION,
        );
        let clamp = adw::Clamp::builder()
            .child(&list)
            .maximum_size(1000)
            .margin_top(24)
            .margin_bottom(24)
            .margin_start(24)
            .margin_end(24)
            .build();
        let scrolled = gtk::ScrolledWindow::builder().child(&clamp).hscrollbar_policy(gtk::PolicyType::Never).build();

        let stack = gtk::Stack::new();
        stack.add_named(&empty, Some("empty"));
        stack.add_named(&scrolled, Some("list"));
        let toasts = adw::ToastOverlay::new();
        toasts.set_child(Some(&stack));
        let toolbar = adw::ToolbarView::new();
        toolbar.add_top_bar(&header);
        toolbar.set_content(Some(&toasts));
        let window = adw::ApplicationWindow::builder()
            .application(app)
            .title("Roomy")
            .default_width(960)
            .default_height(720)
            .content(&toolbar)
            .build();

        let updater = crate::update::attach(context, app, &window, &toolbar, &menu, &toasts);
        let library = Rc::new(Library {
            context: context.clone(),
            app: app.clone(),
            window,
            toasts,
            stack,
            list,
            rows: RefCell::new(Vec::new()),
            machines: RefCell::new(Vec::new()),
            refreshing: Cell::new(false),
            updater,
            doctor_verdict: RefCell::new(None),
        });

        new_button.connect_clicked(on!(&library, |this, _| this.new_vm()));
        library.list.connect_row_activated(on!(&library, |this, _, row| {
            let dir = usize::try_from(row.index()).ok().and_then(|at| Some(this.rows.borrow().get(at)?.dir.clone()));
            if let Some(dir) = dir {
                this.open_machine(&dir);
            }
        }));
        create_button.connect_clicked(on!(&library, |this, _| this.new_vm()));
        let add_existing = gio::SimpleAction::new("add-existing", None);
        add_existing.connect_activate(on!(&library, |this, _, _| this.add_existing()));
        library.window.add_action(&add_existing);
        let downloads_action = gio::SimpleAction::new("downloads", None);
        downloads_action.connect_activate(on!(&library, |this, _, _| {
            this.open_downloads();
        }));
        library.window.add_action(&downloads_action);
        let doctor_action = gio::SimpleAction::new("doctor", None);
        doctor_action.connect_activate(on!(&library, |this, _, _| this.check_computer(true)));
        library.window.add_action(&doctor_action);
        let host_key_action = gio::SimpleAction::new("host-key", None);
        host_key_action.connect_activate(on!(&library, |this, _, _| hostkey::show(&this.context, &this.window)));
        library.window.add_action(&host_key_action);

        library.refresh();
        glib::timeout_add_local(Duration::from_secs(1), {
            let weak = Rc::downgrade(&library);
            move || match weak.upgrade() {
                Some(library) => {
                    library.refresh();
                    glib::ControlFlow::Continue
                }
                None => glib::ControlFlow::Break,
            }
        });
        library.window.present();
        // Say so right away when this computer cannot run VMs, instead of failing at the first Start.
        library.check_computer(false);
        library
    }

    pub fn window(&self) -> &adw::ApplicationWindow {
        &self.window
    }

    pub fn updater(&self) -> Option<&Rc<Updater>> {
        self.updater.as_ref()
    }

    fn tell(&self, message: &str) {
        crate::toast(&self.toasts, message, 8);
    }

    /// Runs the doctor. Its report is shown when asked for, or when something blocks VMs.
    fn check_computer(self: &Rc<Self>, always_show: bool) {
        let env = self.context.env.clone();
        let weak = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            let report = gio::spawn_blocking(move || doctor::examine(&env)).await;
            let (Some(this), Ok(report)) = (weak.upgrade(), report) else { return };
            this.doctor_verdict.replace(Some(report.verdict()));
            if always_show || !report.can_run_vms() {
                // The dialog checks again after installing packages.
                let weak = Rc::downgrade(&this);
                doctor::show(&this.context, &this.window, &report, move |report| {
                    if let Some(this) = weak.upgrade() {
                        this.doctor_verdict.replace(Some(report.verdict()));
                    }
                });
            }
        });
    }

    fn new_vm(self: &Rc<Self>) {
        self.new_vm_from(None);
    }

    /// Opens the "New Virtual Machine" dialog, filled in for an installation image when one is given.
    pub fn new_vm_from(self: &Rc<Self>, start: Option<(PathBuf, GuestSystem)>) {
        create::show(
            &self.context,
            &self.window,
            start,
            on!(self, |this, folder| {
                this.refresh();
                this.open_machine(folder.dir());
            }),
        );
    }

    /// Opens the window that downloads installation images. A downloaded one leads to a new VM.
    pub fn open_downloads(self: &Rc<Self>) -> Rc<downloads::Catalog> {
        let window = self.window.clone().upcast::<gtk::Window>();
        downloads::show(
            &self.context,
            Some(&window),
            None,
            "Create a Virtual Machine",
            on!(self, |this, path, guest| this.new_vm_from(Some((path, guest)))),
        )
    }

    fn add_existing(self: &Rc<Self>) {
        let chooser = gtk::FileDialog::builder().title("Choose a Virtual Machine's Folder").build();
        let weak = Rc::downgrade(self);
        chooser.select_folder(Some(&self.window), gio::Cancellable::NONE, move |chosen| {
            let (Some(this), Some(path)) = (weak.upgrade(), chosen.ok().and_then(|file| file.path())) else { return };
            match library::add(&this.context.library, &path) {
                Ok(true) => this.refresh(),
                Ok(false) => this.tell("That virtual machine is already in the list"),
                Err(e) => this.tell(&e.to_string()),
            }
        });
    }

    /// Opens the window of the VM in `dir`, or brings it forward if it is open already.
    pub fn open_machine(self: &Rc<Self>, dir: &Path) -> Option<Rc<Machine>> {
        let folder = match Folder::open(dir) {
            Ok(folder) => folder,
            Err(e) => {
                self.tell(&e.to_string());
                return None;
            }
        };
        let open = self.machines.borrow().iter().find(|m| *m.folder() == folder).cloned();
        if let Some(open) = open {
            open.window().present();
            return Some(open);
        }
        let config = match folder.load() {
            Ok(config) => config,
            Err(e) => {
                self.tell(&e.to_string());
                return None;
            }
        };
        let machine = Machine::open(&self.context, &self.app, folder, config);
        // Closing the window only closes the view: the virtual machine keeps running.
        machine.window().connect_close_request({
            let (weak, closing) = (Rc::downgrade(self), Rc::downgrade(&machine));
            move |_| {
                if let (Some(this), Some(closing)) = (weak.upgrade(), closing.upgrade()) {
                    this.machines.borrow_mut().retain(|m| !Rc::ptr_eq(m, &closing));
                    if matches!(closing.state(), State::Running | State::Paused) {
                        this.tell("The virtual machine keeps running in the background");
                    }
                }
                glib::Propagation::Proceed
            }
        });
        self.machines.borrow_mut().push(machine.clone());
        Some(machine)
    }

    pub fn open_info(&self, name: &str) -> bool {
        let rows = self.rows.borrow();
        let Some(row) = rows.iter().find(|row| row.info.is_visible() && row.title.text().as_str() == name) else {
            return false;
        };
        if let Some(open) = self.details_popover()
            && row.info.popover().as_ref() != Some(&open)
        {
            open.popdown();
        }
        row.info.popup();
        true
    }

    pub fn details_popover(&self) -> Option<gtk::Popover> {
        self.rows.borrow().iter().filter_map(|row| row.info.popover()).find(|popover| popover.is_visible())
    }

    pub fn cards(&self) -> serde_json::Value {
        let rows = self.rows.borrow();
        serde_json::Value::Array(
            rows.iter()
                .map(|row| {
                    let state = row.shown_state.get().map(State::word).unwrap_or("not available");
                    serde_json::json!({
                        "name": row.title.text().to_string(),
                        "state": state,
                        "cpu": row.cpu.text(),
                        "ram": row.ram.text(),
                        "disk": row.disk.text(),
                    })
                })
                .collect(),
        )
    }

    /// Re-reads the library and every VM's state, off the window's thread.
    pub fn refresh(self: &Rc<Self>) {
        if self.refreshing.replace(true) {
            return;
        }
        let (env, library_file) = (self.context.env.clone(), self.context.library.clone());
        let weak = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            let entries = gio::spawn_blocking(move || -> Result<Vec<Entry>, String> {
                let folders = library::folders(&library_file).map_err(|e| e.to_string())?;
                Ok(folders
                    .into_iter()
                    .map(|dir| {
                        let vm = Folder::open(&dir)
                            .and_then(|folder| {
                                let config = folder.load()?;
                                let mut state = control::status(&env, &folder);
                                let mut usage = None;
                                if matches!(state, State::Running | State::Paused)
                                    && let Ok(reply) = control::send(&env, &folder, control::Request::Usage)
                                    && reply.ok
                                {
                                    state = reply.state;
                                    usage = reply.usage;
                                }
                                let disk = usage::disk(&folder, &config);
                                let live = !matches!(state, State::Off | State::Suspended);
                                let running = live.then(|| control::running(&env, &folder)).flatten();
                                let gpu = running
                                    .as_ref()
                                    .map(|running| &running.config)
                                    .unwrap_or(&config)
                                    .features
                                    .gpu_acceleration;
                                let saved = if state == State::Suspended {
                                    std::fs::metadata(folder.saved_state()).ok().map(|metadata| SavedState {
                                        size: metadata.blocks() * 512,
                                        modified: metadata.modified().ok(),
                                    })
                                } else {
                                    None
                                };
                                Ok(Status { folder, config, state, usage, disk, gpu, saved })
                            })
                            .map_err(|e| e.to_string());
                        Entry { dir, vm }
                    })
                    .collect())
            })
            .await;
            let Some(this) = weak.upgrade() else { return };
            this.refreshing.set(false);
            match entries {
                Ok(Ok(entries)) => this.show(entries),
                Ok(Err(e)) => this.tell(&e),
                Err(_) => {}
            }
        });
    }

    fn show(self: &Rc<Self>, entries: Vec<Entry>) {
        self.stack.set_visible_child_name(if entries.is_empty() { "empty" } else { "list" });
        // Rows are only rebuilt when the list itself changes, so hovering and focus survive the refresh.
        let same_list = {
            let rows = self.rows.borrow();
            rows.len() == entries.len() && rows.iter().zip(&entries).all(|(row, entry)| row.dir == entry.dir)
        };
        if !same_list {
            for row in self.rows.borrow_mut().drain(..) {
                self.list.remove(&row.row);
            }
            let rows: Vec<Row> = entries.iter().map(|entry| self.build_row(&entry.dir)).collect();
            for row in &rows {
                self.list.append(&row.row);
            }
            self.rows.replace(rows);
        }
        for (row, entry) in self.rows.borrow().iter().zip(&entries) {
            match &entry.vm {
                Ok(info) => row.update(info),
                Err(problem) => row.show_unavailable(&entry.dir, problem),
            }
        }
    }

    fn build_row(self: &Rc<Self>, dir: &Path) -> Row {
        let thumbnail = gtk::Picture::builder().can_shrink(false).can_target(false).build();
        thumbnail.set_paintable(blank_tile().as_ref());
        let no_thumbnail = gtk::Image::builder().icon_name("computer-symbolic").pixel_size(32).build();
        no_thumbnail.add_css_class("dim-label");
        let picture = gtk::Overlay::builder().child(&thumbnail).valign(gtk::Align::Center).build();
        picture.add_overlay(&no_thumbnail);

        let title = gtk::Label::builder()
            .xalign(0.0)
            .ellipsize(pango::EllipsizeMode::End)
            .lines(1)
            .single_line_mode(true)
            .build();
        let state = gtk::Label::builder().xalign(0.0).ellipsize(pango::EllipsizeMode::End).build();
        state.add_css_class("caption");
        state.add_css_class("dim-label");
        let names = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(3)
            .valign(gtk::Align::Center)
            .hexpand(true)
            .margin_start(16)
            .build();
        names.append(&title);
        names.append(&state);

        let circles = gtk::Box::new(gtk::Orientation::Horizontal, 24);
        circles.set_valign(gtk::Align::Center);
        let cpu = Circle::new("CPU", "How busy the virtual machine's processors are", "Not measured yet");
        let ram = Circle::new(
            "RAM",
            "Memory in use inside the virtual machine",
            "The guest has not reported its memory. A Windows guest needs the helpers from Guest Setup for that.",
        );
        let disk = Circle::new(
            "Disk",
            "Space the virtual machine's disk takes on this computer",
            "The disk's size could not be read",
        );
        circles.append(&cpu.root);
        circles.append(&ram.root);
        circles.append(&disk.root);

        let details = DetailsUI::new();
        let popover = gtk::Popover::new();
        popover.set_child(Some(&details.root));
        let info = gtk::MenuButton::new();
        info.set_child(Some(&info_icon()));
        info.set_popover(Some(&popover));
        info.set_valign(gtk::Align::Center);
        info.set_tooltip_text(Some("Details"));
        info.add_css_class("circular");

        let start =
            gtk::Button::builder().icon_name("media-playback-start-symbolic").valign(gtk::Align::Center).build();
        start.add_css_class("circular");
        start.connect_clicked({
            let (weak, dir) = (Rc::downgrade(self), dir.to_path_buf());
            move |_| {
                if let Some(machine) = weak.upgrade().and_then(|this| this.open_machine(&dir)) {
                    machine.start();
                }
            }
        });
        let actions = gio::SimpleActionGroup::new();
        let add = |name: &str, run: fn(&Rc<Library>, &Path)| {
            let action = gio::SimpleAction::new(name, None);
            let (weak, dir) = (Rc::downgrade(self), dir.to_path_buf());
            action.connect_activate(move |_, _| {
                if let Some(this) = weak.upgrade() {
                    run(&this, &dir)
                }
            });
            actions.add_action(&action);
        };
        add("show-folder", |this, dir| {
            gtk::FileLauncher::new(Some(&gio::File::for_path(dir))).open_containing_folder(
                Some(&this.window),
                gio::Cancellable::NONE,
                |_| {},
            );
        });
        add("forget", |this, dir| match library::forget(&this.context.library, dir) {
            Ok(_) => {
                this.tell(&format!("Removed from the list. Its files are still in {}", dir.display()));
                this.refresh();
            }
            Err(e) => this.tell(&e.to_string()),
        });
        add("delete", |this, dir| this.confirm_delete(dir));
        add("settings", |this, dir| match Folder::open(dir) {
            Ok(folder) => crate::settings::show(
                &this.context,
                &this.window,
                &folder,
                on!(this, |this, summary| {
                    this.tell(&summary);
                    this.refresh();
                }),
            ),
            Err(e) => this.tell(&e.to_string()),
        });
        let menu = gio::Menu::new();
        menu.append(Some("Settings…"), Some("vm.settings"));
        menu.append(Some("Show Folder"), Some("vm.show-folder"));
        menu.append(Some("Remove from List"), Some("vm.forget"));
        menu.append(Some("Delete…"), Some("vm.delete"));
        let more = gtk::MenuButton::builder()
            .icon_name("view-more-symbolic")
            .menu_model(&menu)
            .valign(gtk::Align::Center)
            .tooltip_text("More")
            .build();
        more.add_css_class("circular");
        let buttons = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        buttons.set_valign(gtk::Align::Center);
        buttons.append(&start);
        buttons.append(&info);
        buttons.append(&more);

        circles.set_margin_start(24);
        buttons.set_margin_start(24);
        let content = gtk::Box::builder().margin_top(12).margin_bottom(12).margin_start(16).margin_end(16).build();
        content.append(&picture);
        content.append(&names);
        content.append(&circles);
        content.append(&buttons);
        let row = gtk::ListBoxRow::builder().child(&content).build();
        row.insert_action_group("vm", Some(&actions));
        Row {
            dir: dir.to_path_buf(),
            row,
            title,
            state,
            start,
            info,
            circles,
            cpu,
            ram,
            disk,
            details,
            previous: RefCell::new(None),
            shown_state: Cell::new(None),
            thumbnail,
            no_thumbnail,
            shown: RefCell::new(Shown::StandIn),
        }
    }

    fn confirm_delete(self: &Rc<Self>, dir: &Path) {
        let Ok(folder) = Folder::open(dir) else {
            // Nothing left to delete. Just take the stale entry off the list.
            let _ = library::forget(&self.context.library, dir);
            self.refresh();
            return;
        };
        let name = folder.load().map(|config| config.name).unwrap_or_else(|_| dir.display().to_string());
        let body = format!(
            "This permanently deletes its disk, saved state and settings in {}. Files of your own in that folder are kept.",
            dir.display()
        );
        crate::confirm(
            &self.window,
            &format!("Delete “{name}”?"),
            &body,
            "Delete",
            on!(self, |this| {
                let open = this.machines.borrow().iter().find(|m| *m.folder() == folder).cloned();
                if let Some(open) = open {
                    open.window().close();
                }
                match library::delete(&this.context.env, &this.context.library, &folder) {
                    Ok(left) if left.is_empty() => this.tell("Deleted"),
                    Ok(left) => this.tell(&format!("Deleted. {} other item(s) in the folder were kept", left.len())),
                    Err(e) => this.tell(&e.to_string()),
                }
                this.refresh();
            }),
        );
    }
}
