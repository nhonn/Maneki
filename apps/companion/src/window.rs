//! The window: a card for this computer, one for each SSH computer, and a form to add another.

use crate::computers::{Card, Computers, HERE, Status, new_id};
use crate::environment;
use crate::host::{Answer, Ask, Update};
use crate::ssh::profile::Profile;
use crate::theme::{self, GAP, Palette, ROOMY, TIGHT, palette};
use eframe::egui::{self, Align, Color32, Layout, RichText, Ui};

const PAGE_WIDTH: f32 = 560.0;
const LINGER_COMMAND: &str = "sudo loginctl enable-linger \"$USER\"";

/// The add form, as typed.
#[derive(Default)]
struct Draft {
    host: String,
    user: String,
    port: String,
    key: String,
    problem: Option<String>,
}

impl Draft {
    fn profile(&self) -> Result<Profile, String> {
        let port = match self.port.trim() {
            "" => None,
            port => Some(port.parse().map_err(|_| "Ports are between 1 and 65535.".to_owned())?),
        };
        let filled = |text: &str| Some(text.trim().to_owned()).filter(|t| !t.is_empty());
        let key = filled(&self.key).map(|key| match key.strip_prefix("~/") {
            Some(rest) => environment::home().join(rest),
            None => key.into(),
        });
        Ok(Profile {
            id: new_id().map_err(|e| format!("{e:#}"))?,
            host: self.host.trim().to_owned(),
            port,
            user: filled(&self.user),
            identity_file: key,
            remote_port: if environment::DEV { 19223 } else { 19222 },
            computer_id: None,
            name: String::new(),
        })
    }
}

pub struct Window {
    computers: Computers,
    draft: Option<Draft>,
    /// The computer whose Remove was pressed once.
    removing: Option<String>,
}

impl Window {
    pub fn new(computers: Computers) -> Self {
        Self { computers, draft: None, removing: None }
    }

    fn page(&mut self, ui: &mut Ui) {
        let shown = self.computers.shown();
        let empty = Card::default();
        ui.add_space(GAP);
        ui.heading(RichText::new("This computer").strong());
        theme::card(ui, |ui| self.computer(ui, HERE, "codync-host", shown.cards.get(HERE).unwrap_or(&empty)));
        ui.add_space(ROOMY);
        ui.horizontal(|ui| {
            ui.heading(RichText::new("Over SSH").strong());
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if self.draft.is_none() && ui.button("Add a computer").clicked() {
                    self.draft = Some(Draft::default());
                }
            });
        });
        if self.draft.is_some() {
            theme::card(ui, |ui| self.form(ui));
        }
        for profile in &shown.profiles {
            theme::card(ui, |ui| {
                self.computer(ui, &profile.id, profile.title(), shown.cards.get(&profile.id).unwrap_or(&empty));
            });
        }
        if shown.profiles.is_empty() && self.draft.is_none() {
            secondary(
                ui,
                "Add a server or another computer you reach with ssh, to install Codync on it, keep it up to date and open it in your browser.",
            );
        }
        ui.add_space(ROOMY);
    }

    fn form(&mut self, ui: &mut Ui) {
        let Some(draft) = &mut self.draft else { return };
        for (label, hint, text) in [
            ("Host", "SSH alias or hostname", &mut draft.host),
            ("User", "From your SSH settings", &mut draft.user),
            ("Port", "From your SSH settings", &mut draft.port),
            ("Key file", "From your SSH settings", &mut draft.key),
        ] {
            let name = ui.label(RichText::new(label).small()).id;
            let field = egui::TextEdit::singleline(text).hint_text(hint).desired_width(f32::INFINITY).margin(GAP);
            ui.add(field).labelled_by(name);
        }
        if let Some(problem) = &draft.problem {
            ui.colored_label(palette(ui).red, problem);
        }
        let (mut add, mut cancel) = (false, false);
        ui.horizontal(|ui| {
            add = primary(ui, !draft.host.trim().is_empty(), "Add");
            cancel = ui.button("Cancel").clicked();
        });
        if add {
            match draft.profile().and_then(|profile| self.computers.add(profile)) {
                Ok(()) => self.draft = None,
                Err(problem) => draft.problem = Some(problem),
            }
        } else if cancel {
            self.draft = None;
        }
    }

    fn computer(&mut self, ui: &mut Ui, id: &str, title: &str, card: &Card) {
        let colors = palette(ui);
        let (word, color) = headline(&card.status, colors);
        ui.horizontal(|ui| {
            ui.label(RichText::new(title).strong());
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if matches!(card.status, Status::Working(_)) || card.acting {
                    ui.spinner();
                }
                ui.colored_label(color, word);
            });
        });
        self.status(ui, id, card);
        for ask in &card.asks {
            self.ask(ui, id, ask, card.acting);
        }
        if card.status == Status::Connected {
            self.connected(ui, id, card);
        }
        if card.needs_linger {
            secondary(ui, "Codync stops there when no one is logged in. To keep it running, run this once on it:");
            command(ui, LINGER_COMMAND);
        }
        if let Some(error) = &card.error {
            ui.colored_label(colors.red, error);
        }
        if id != HERE {
            self.connection(ui, id, card);
        }
    }

    /// What the state asks of the user.
    fn status(&self, ui: &mut Ui, id: &str, card: &Card) {
        match &card.status {
            Status::Idle | Status::Connected => {}
            Status::Working(text) | Status::Retrying(text) | Status::Failed(text) => secondary(ui, text),
            Status::Stopped => {
                secondary(ui, "codync-host is installed here but isn't running.");
                if primary(ui, true, "Start") {
                    self.computers.start_here();
                }
            }
            Status::NotInstalled { windows: true } => {
                secondary(ui, "On Windows the host comes with the Codync desktop app. Install that there.");
            }
            Status::NotInstalled { windows: false } if environment::DEV => {
                secondary(
                    ui,
                    "There is no codync-host yet, and no released development one. Run this build's own `codync-host install` there.",
                );
            }
            Status::NotInstalled { windows: false } => {
                secondary(ui, "Your bots run in codync-host, a background service. It isn't on this computer yet.");
                if primary(ui, true, "Install") {
                    self.computers.install(id);
                }
            }
            Status::ConfirmHostKey { name, fingerprints, lines } => {
                secondary(
                    ui,
                    &format!(
                        "First connection to {name}. Go on only if one of these is the key that computer shows (`ssh-keygen -lf` on its host key):"
                    ),
                );
                for fingerprint in fingerprints {
                    ui.add(egui::Label::new(RichText::new(fingerprint).monospace().small()).wrap());
                }
                if primary(ui, true, "Trust and connect") {
                    self.computers.trust(id, lines);
                }
            }
        }
    }

    fn ask(&self, ui: &mut Ui, id: &str, ask: &Ask, acting: bool) {
        ui.separator();
        let who = ask
            .email
            .as_ref()
            .map_or_else(|| ask.device_name.clone(), |email| format!("{} ({email})", ask.device_name));
        ui.label(RichText::new(format!("{who} wants to use this computer")).strong());
        let Some(code) = &ask.code else {
            secondary(ui, "Waiting for its code…");
            return;
        };
        ui.label(RichText::new(code).monospace().size(28.0).strong());
        secondary(ui, "Approve only if that device shows the same code. It can then do everything your bots can.");
        if ask.can_join && !ask.removes.is_empty() {
            let removed = format!("Adding this computer to that account removes: {}.", ask.removes.join(", "));
            ui.colored_label(palette(ui).amber, removed);
        }
        ui.horizontal(|ui| {
            let mut offer = |label: &str, main: bool, answer: Answer| {
                let clicked = if main {
                    primary(ui, !acting, label)
                } else {
                    ui.add_enabled(!acting, egui::Button::new(label)).clicked()
                };
                if clicked {
                    self.computers.answer(id, ask.clone(), answer);
                }
            };
            if ask.can_join {
                offer("Approve and add to account", true, Answer::Join);
            }
            if !ask.can_join || ask.phone_only {
                offer(if ask.can_join { "Only this device" } else { "Approve" }, !ask.can_join, Answer::Approve);
            }
            offer("Deny", false, Answer::Deny);
        });
        ui.separator();
    }

    fn connected(&self, ui: &mut Ui, id: &str, card: &Card) {
        if primary(ui, !card.acting, "Open in browser") {
            self.computers.open_browser(id);
        }
        if let Some(code) = card.pairing.as_ref().and_then(|pairing| pairing.short_code.as_ref()) {
            secondary(
                ui,
                &format!(
                    "Waiting for the browser. On another device, open {} and type {code}.",
                    environment::web_url()
                ),
            );
        }
        if let Some(update) = &card.update {
            self.update(ui, id, card, update);
        }
    }

    fn update(&self, ui: &mut Ui, id: &str, card: &Card, update: &Update) {
        let version = format!("Version {}", update.current_version);
        if update.method == "development" {
            return secondary(ui, &format!("{version}, a development build: it doesn't update itself."));
        }
        let state = &update.state;
        let newer = state.available_version.as_ref().filter(|v| **v != update.current_version);
        ui.horizontal(|ui| {
            ui.label(match newer {
                Some(newer) => format!("{version}. {newer} is available."),
                None => version,
            });
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if newer.is_none() && ui.add_enabled(!card.acting, egui::Button::new("Check for updates")).clicked() {
                    self.computers.check_update(id);
                }
                if newer.is_some() && !card.update_held && primary(ui, !card.acting, "Update") {
                    self.computers.install_update(id, false);
                }
                if card.update_held && ui.button("Update anyway").clicked() {
                    self.computers.install_update(id, true);
                }
            });
        });
        if let Some(error) = &state.error {
            ui.colored_label(palette(ui).red, error);
        }
        let mut automatic = update.automatic;
        if ui.add_enabled(!card.acting, egui::Checkbox::new(&mut automatic, "Update by itself")).changed() {
            self.computers.set_automatic_updates(id, automatic);
        }
    }

    fn connection(&mut self, ui: &mut Ui, id: &str, card: &Card) {
        ui.horizontal(|ui| {
            let is_off = matches!(card.status, Status::Idle | Status::Failed(_) | Status::NotInstalled { .. });
            if is_off && ui.button("Connect").clicked() {
                self.computers.connect(id);
            }
            let asks_first = matches!(card.status, Status::ConfirmHostKey { .. });
            if !is_off && !asks_first && ui.button("Disconnect").clicked() {
                self.computers.disconnect(id);
            }
            if self.removing.as_deref() != Some(id) {
                if ui.button("Remove").clicked() {
                    self.removing = Some(id.to_owned());
                }
                return;
            }
            let color = palette(ui).red;
            if ui.button(RichText::new("Remove from this list").color(color)).clicked() {
                self.computers.remove(id);
                self.removing = None;
            }
            if ui.button("Keep").clicked() {
                self.removing = None;
            }
        });
    }
}

impl eframe::App for Window {
    fn ui(&mut self, ui: &mut Ui, _frame: &mut eframe::Frame) {
        if let Some(page) = self.computers.take_page() {
            ui.ctx().open_url(egui::OpenUrl::new_tab(page));
        }
        egui::CentralPanel::default().show(ui, |ui| {
            egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
                let width = ui.available_width().min(PAGE_WIDTH);
                ui.vertical_centered(|ui| {
                    ui.allocate_ui_with_layout(egui::vec2(width, 0.0), Layout::top_down(Align::Min), |ui| {
                        self.page(ui);
                    });
                });
            });
        });
    }

    fn on_exit(&mut self) {
        self.computers.stop_all();
    }
}

fn headline(status: &Status, colors: Palette) -> (&'static str, Color32) {
    match status {
        Status::Idle => ("Not connected", colors.secondary),
        Status::Working(_) => ("Working", colors.secondary),
        Status::ConfirmHostKey { .. } => ("Check its key", colors.amber),
        Status::Connected => ("Running", colors.green),
        Status::Retrying(_) => ("Trying again", colors.amber),
        Status::Failed(_) => ("Needs you", colors.red),
        Status::NotInstalled { .. } => ("Not installed", colors.secondary),
        Status::Stopped => ("Stopped", colors.amber),
    }
}

fn secondary(ui: &mut Ui, text: &str) {
    let color = palette(ui).secondary;
    ui.add(egui::Label::new(RichText::new(text).color(color)).wrap());
}

/// The one button a card is about: the text's color as its fill.
fn primary(ui: &mut Ui, enabled: bool, label: &str) -> bool {
    let colors = palette(ui);
    let button = egui::Button::new(RichText::new(label).color(colors.page)).fill(colors.text);
    ui.add_enabled(enabled, button).clicked()
}

fn command(ui: &mut Ui, text: &str) {
    ui.horizontal(|ui| {
        ui.label(RichText::new(text).monospace());
        ui.add_space(TIGHT);
        if ui.button("Copy").clicked() {
            ui.ctx().copy_text(text.to_owned());
        }
    });
}
