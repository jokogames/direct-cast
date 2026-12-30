//! The chat of the channel, in a tab of the right panel.

use std::collections::VecDeque;

use eframe::egui;
use egui::text::LayoutJob;
use egui::{Align, Color32, Key, Layout, RichText, TextFormat};
use egui_phosphor::regular as icon;

use super::{Auth, DirectCastApp, Msg, Tab};
use crate::lang::t;
use crate::theme::{self, MUTED, TEXT, WARN};
use crate::twitch::chat::{Chat, Event, LONGEST_MESSAGE, Line, Role};

/// Older messages are forgotten.
const KEPT: usize = 400;

#[derive(Default)]
pub struct Talk {
    /// The tab is shown in place of the settings.
    pub open: bool,
    /// Listens for as long as it is there.
    link: Option<Chat>,
    connected: bool,
    lines: VecDeque<Line>,
    /// Messages that came while the tab was hidden.
    unread: usize,
    draft: String,
    sending: bool,
    problem: Option<String>,
}

impl Talk {
    pub fn hear(&mut self, event: Event) {
        match event {
            Event::Connected => (self.connected, self.problem) = (true, None),
            Event::Lost(why) => (self.connected, self.problem) = (false, Some(why)),
            Event::Said(line) => {
                // Twitch may tell the same thing twice.
                if self.lines.iter().any(|l| l.id == line.id) {
                    return;
                }
                if self.lines.len() == KEPT {
                    self.lines.pop_front();
                }
                self.lines.push_back(line);
                self.unread += usize::from(!self.open);
            }
            Event::Deleted(id) => self.lines.retain(|l| l.id != id),
            Event::Silenced(user) => self.lines.retain(|l| l.user != user),
            Event::Cleared => self.lines.clear(),
        }
        self.unread = self.unread.min(self.lines.len());
    }

    /// The message left, or did not: then it goes back where it was written.
    pub fn sent(&mut self, text: String, done: Result<(), String>) {
        self.sending = false;
        self.problem = done.err();
        if self.problem.is_some() && self.draft.is_empty() {
            self.draft = text;
        }
    }
}

/// Names keep the color their owner chose, made light enough to be read on our dark background.
fn name_color(line: &Line) -> Color32 {
    /// For who never chose one: always the same for the same person.
    const OTHERS: [[u8; 3]; 6] = [
        [255, 127, 80],
        [110, 180, 255],
        [110, 215, 140],
        [240, 130, 200],
        [235, 200, 90],
        [175, 150, 255],
    ];
    let sum: usize = line.user.bytes().map(usize::from).sum();
    let mut rgb = line
        .color
        .unwrap_or(OTHERS[sum % OTHERS.len()])
        .map(f32::from);
    let light = |[r, g, b]: [f32; 3]| 0.3 * r + 0.59 * g + 0.11 * b;
    let missing = 130.0 - light(rgb);
    if missing > 0.0 {
        let white = missing / (255.0 - light(rgb));
        rgb = rgb.map(|c| c + (255.0 - c) * white);
    }
    let [r, g, b] = rgb.map(|c| c as u8);
    Color32::from_rgb(r, g, b)
}

fn role_icon(role: Role) -> Option<(&'static str, &'static str)> {
    match role {
        Role::Streamer => Some((icon::BROADCAST, t("Streamer", "Streamer"))),
        Role::Moderator => Some((icon::SHIELD_CHECK, t("Moderator", "Modération"))),
        Role::Vip => Some((icon::DIAMOND, "VIP")),
        Role::Subscriber => Some((icon::STAR, t("Subscriber", "Abonné"))),
        Role::Viewer => None,
    }
}

fn show_line(ui: &mut egui::Ui, line: &Line) {
    let font = egui::TextStyle::Body.resolve(ui.style());
    let format = |color| TextFormat::simple(font.clone(), color);
    let mut job = LayoutJob::default();
    let role = role_icon(line.role);
    if let Some((symbol, _)) = role {
        job.append(&format!("{symbol} "), 0.0, format(MUTED));
    }
    job.append(&line.author, 0.0, format(name_color(line)));
    job.append(&format!("  {}", line.text), 0.0, format(TEXT));
    let label = ui.add(egui::Label::new(job).wrap().selectable(true));
    if let Some((_, name)) = role {
        label.on_hover_text(name);
    }
}

impl DirectCastApp {
    pub(super) fn follow_chat(&mut self) {
        self.talk.link = None;
        if let Auth::LoggedIn(session) = &self.auth
            && session.account.can_chat
        {
            let send = self.sender();
            self.talk.link = Some(Chat::listen(session.clone(), move |e| send(Msg::Chat(e))));
        }
    }

    /// The tab shown on the right: there is a chat once logged in.
    pub(super) fn tab(&self) -> Tab {
        match self.tab {
            Tab::Chat if !matches!(self.auth, Auth::LoggedIn(_)) => Tab::Settings,
            tab => tab,
        }
    }

    pub(super) fn show_tab(&mut self, tab: Tab) {
        self.tab = tab;
        self.talk.open = self.tab() == Tab::Chat;
    }

    /// The tabs of the right panel.
    pub(super) fn tabs(&mut self, ui: &mut egui::Ui) {
        let unread = match self.talk.unread {
            0 => String::new(),
            n => format!(" ({n})"),
        };
        let mut tabs = vec![
            (Tab::Settings, t("Settings", "Réglages").to_owned()),
            (Tab::Sound, t("Mic, sound", "Micro, son").to_owned()),
        ];
        if matches!(self.auth, Auth::LoggedIn(_)) {
            tabs.push((Tab::Chat, format!("Chat{unread}")));
        }
        ui.columns(tabs.len(), |sides| {
            for (ui, (tab, label)) in sides.iter_mut().zip(tabs) {
                let shown = self.tab() == tab;
                let size = egui::vec2(ui.available_width(), 28.0);
                let button = egui::Button::new(label).selected(shown).min_size(size);
                if ui.add(button).clicked() {
                    self.show_tab(tab);
                }
            }
        });
        if self.talk.open {
            self.talk.unread = 0;
        }
        ui.add_space(6.0);
    }

    pub(super) fn chat_panel(&mut self, ui: &mut egui::Ui) {
        let allowed = matches!(&self.auth, Auth::LoggedIn(s) if s.account.can_chat);
        if !allowed {
            ui.label(t(
                "Log in again once to read and write in the chat here.",
                "Reconnecte-toi une fois pour lire et écrire dans le chat ici.",
            ));
            self.new_login_button(ui);
            return;
        }
        let mut say = false;
        let writing =
            egui::Panel::bottom("say").frame(egui::Frame::new().inner_margin(egui::Margin {
                top: 8,
                ..Default::default()
            }));
        writing.show(ui, |ui| {
            if let Some(problem) = &self.talk.problem {
                ui.label(RichText::new(problem).color(WARN));
            }
            ui.allocate_ui_with_layout(
                egui::vec2(ui.available_width(), 28.0),
                Layout::right_to_left(Align::Center),
                |ui| {
                    let ready = self.talk.connected
                        && !self.talk.sending
                        && !self.talk.draft.trim().is_empty();
                    let send = t("Send", "Envoyer");
                    say = theme::icon_button(ui, ready, icon::PAPER_PLANE_RIGHT, send);
                    let hint = t("Write in the chat", "Écrire dans le chat");
                    let field = egui::TextEdit::singleline(&mut self.talk.draft)
                        .hint_text(hint)
                        .char_limit(LONGEST_MESSAGE)
                        .desired_width(f32::INFINITY);
                    let field = ui.add(field);
                    if field.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) {
                        say |= ready;
                        // To go on writing.
                        field.request_focus();
                    }
                },
            );
        });
        egui::ScrollArea::vertical()
            .auto_shrink(false)
            .stick_to_bottom(true)
            .show(ui, |ui| {
                for line in &self.talk.lines {
                    show_line(ui, line);
                }
                if self.talk.lines.is_empty() {
                    let quiet = if self.talk.connected {
                        t("Nobody has spoken yet.", "Personne n'a encore parlé.")
                    } else {
                        t("Connecting to the chat…", "Connexion au chat…")
                    };
                    theme::empty_list(ui, quiet);
                }
            });
        if say {
            self.say();
        }
    }

    fn say(&mut self) {
        let Auth::LoggedIn(session) = &self.auth else {
            return;
        };
        let session = session.clone();
        let text = std::mem::take(&mut self.talk.draft).trim().to_owned();
        self.talk.sending = true;
        self.spawn(move || {
            let done = session.say(&text).map_err(|e| format!("{e:#}"));
            Msg::ChatSent(text, done)
        });
    }
}

/// A conversation, for the pictures of the window.
#[cfg(test)]
pub fn example() -> Talk {
    let mut talk = Talk::default();
    talk.hear(Event::Connected);
    let said = [
        (
            "1",
            "jokogames",
            Role::Streamer,
            Some([145, 70, 255]),
            "Salut tout le monde, on attaque le nouveau circuit",
        ),
        (
            "2",
            "Ada",
            Role::Moderator,
            Some([0, 0, 160]),
            "Le virage 3 est magnifique !",
        ),
        (
            "3",
            "pixel_du_38",
            Role::Viewer,
            None,
            "tu utilises quoi comme moteur ?",
        ),
        (
            "4",
            "MarcoTurbo",
            Role::Subscriber,
            None,
            "Premier message ici, je découvre la chaîne et j'aime beaucoup l'ambiance, bon courage pour la suite",
        ),
        (
            "2",
            "Ada",
            Role::Moderator,
            Some([0, 0, 160]),
            "C'est du Rust, tout est fait maison",
        ),
    ];
    for (i, (user, author, role, color, text)) in said.into_iter().enumerate() {
        talk.hear(Event::Said(Line {
            id: i.to_string(),
            user: user.into(),
            author: author.into(),
            color,
            role,
            text: text.into(),
        }));
    }
    talk
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn messages_come_once_and_go_when_moderated() {
        let mut talk = example();
        assert_eq!((talk.lines.len(), talk.unread), (5, 5));
        talk.hear(Event::Said(talk.lines[0].clone()));
        assert_eq!(talk.lines.len(), 5);
        talk.hear(Event::Deleted("0".into()));
        talk.hear(Event::Silenced("2".into()));
        assert_eq!((talk.lines.len(), talk.unread), (2, 2));
        talk.hear(Event::Cleared);
        assert_eq!((talk.lines.len(), talk.unread), (0, 0));
    }

    #[test]
    fn a_refused_message_can_be_sent_again() {
        let mut talk = example();
        talk.sent("salut".into(), Err("trop vite".into()));
        assert_eq!(talk.draft, "salut");
        talk.draft = "autre chose".into();
        talk.sent("salut".into(), Err("trop vite".into()));
        assert_eq!(talk.draft, "autre chose", "what is being written stays");
    }

    #[test]
    fn dark_names_are_made_readable() {
        let talk = example();
        let ada = name_color(&talk.lines[1]);
        assert!(ada.b() > ada.r(), "still blue: {ada:?}");
        assert!(ada.r() > 60, "but lighter: {ada:?}");
    }
}
