//! The infos of the stream: a line always in sight, and the window to change them.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use eframe::egui;
use egui::{Align, Color32, Key, Layout, RichText, Vec2};
use egui_phosphor::regular as icon;

use super::{Auth, DirectCastApp, Msg};
use crate::lang::t;
use crate::sync::{read, write};
use crate::theme::{self, MUTED, TEXT, WARN};
use crate::twitch::channel::{
    self, Book, Category, Info, LABELS, LANGUAGES, LONGEST_TITLE, MOST_TAGS, clean_tag, label_name,
};

/// A search leaves this long after the last letter.
const TYPING: Duration = Duration::from_millis(250);
/// Pictures of categories are 3 by 4.
const PICTURE: Vec2 = Vec2::new(30.0, 40.0);

#[derive(Default)]
pub struct Infos {
    /// What Twitch has now; none until it answered.
    pub now: Option<Info>,
    /// What is being written in the window.
    pub draft: Info,
    pub open: bool,
    /// The window came up because the stream is about to start.
    pub before_start: bool,
    pub book: Book,
    query: String,
    /// The search results shown, and the last search sent.
    pub results: Vec<Category>,
    asked: String,
    typed: Option<Instant>,
    new_tag: String,
    preset_name: String,
    /// A change is on its way to Twitch.
    pub busy: bool,
    pub problem: Option<String>,
    /// Pictures of categories by address; none while on its way or if it failed.
    pictures: HashMap<String, Option<egui::TextureHandle>>,
    /// The scene whose preset was looked at last.
    scene: Option<String>,
}

/// What a click in the window asks for.
enum Ask {
    Apply,
    Close,
    Search(String),
    Keep(String),
    Forget(usize),
}

impl DirectCastApp {
    /// Asks Twitch for the infos in place.
    pub(super) fn fetch_infos(&mut self) {
        if let Auth::LoggedIn(session) = &self.auth {
            let session = session.clone();
            self.spawn(move || Msg::Infos(session.info().map_err(|e| format!("{e:#}"))));
        }
    }

    pub(super) fn infos_received(&mut self, got: Result<Info, String>) {
        match got {
            Ok(info) => {
                let written = self.infos.now.as_ref() != Some(&self.infos.draft);
                if !self.infos.open || !written {
                    self.infos.draft = info.clone();
                }
                self.infos.now = Some(info);
                self.infos.problem = None;
            }
            Err(e) => self.infos.problem = Some(e),
        }
    }

    pub(super) fn infos_changed(&mut self, got: Result<Info, String>) {
        self.infos.busy = false;
        match got {
            Ok(info) => {
                if let Some(category) = &info.category {
                    self.infos.book.used(category);
                    self.save_book();
                }
                self.infos.draft = info.clone();
                self.infos.now = Some(info);
                self.infos.problem = None;
                self.infos.open = false;
                if std::mem::take(&mut self.infos.before_start) {
                    self.start_stream();
                }
            }
            Err(e) => {
                self.infos.problem = Some(e);
                self.infos.open = true;
            }
        }
    }

    pub(super) fn picture_received(&mut self, url: String, picture: Option<image::RgbaImage>) {
        let texture = picture.map(|p| {
            let size = [p.width() as usize, p.height() as usize];
            let image = egui::ColorImage::from_rgba_unmultiplied(size, p.as_raw());
            self.ctx
                .load_texture(&url, image, egui::TextureOptions::LINEAR)
        });
        self.infos.pictures.insert(url, texture);
    }

    fn save_book(&mut self) {
        if self.persist
            && let Err(e) = self.infos.book.save()
        {
            self.infos.problem = Some(format!("{e:#}"));
        }
    }

    /// Whether the infos can be changed with the login at hand.
    fn can_edit_infos(&self) -> bool {
        matches!(&self.auth, Auth::LoggedIn(s) if s.account.can_edit)
    }

    /// Sends the draft to Twitch.
    fn apply_infos(&mut self) {
        let (Auth::LoggedIn(session), Some(before)) = (&self.auth, &self.infos.now) else {
            return;
        };
        let (session, before) = (session.clone(), before.clone());
        let wanted = self.infos.draft.clone();
        self.infos.busy = true;
        self.infos.problem = None;
        self.spawn(move || {
            let done = session.change(&before, &wanted);
            Msg::InfosChanged(done.map_err(|e| format!("{e:#}")))
        });
    }

    fn open_infos(&mut self, before_start: bool) {
        if let Some(now) = &self.infos.now {
            self.infos.draft = now.clone();
        }
        self.infos.query.clear();
        self.infos.results.clear();
        self.infos.asked.clear();
        self.infos.before_start = before_start;
        self.infos.open = true;
        // Someone may have changed them on Twitch meanwhile.
        self.fetch_infos();
    }

    /// Starts the stream, after showing its infos if that is wanted.
    pub(super) fn ask_to_start(&mut self) {
        let preset = self.preset_of_scene();
        if self.can_edit_infos() && self.infos.now.is_some() {
            if self.config.check_infos {
                self.open_infos(true);
                if let Some(info) = preset {
                    self.infos.draft = info;
                }
                return;
            }
            if let Some(info) = preset {
                self.infos.draft = info;
                self.infos.before_start = true;
                self.apply_infos();
                return;
            }
        }
        self.start_stream();
    }

    fn preset_of_scene(&self) -> Option<Info> {
        let scenes = read(&self.scenes);
        let name = scenes.active_scene().preset.as_ref()?;
        self.infos.book.preset(name).map(|p| p.info.clone())
    }

    /// On air, going to a scene that has a preset puts it in place.
    pub(super) fn follow_scene(&mut self) {
        let name = read(&self.scenes).active_scene().name.clone();
        let before = self.infos.scene.replace(name.clone());
        let moved = before.is_some_and(|b| b != name);
        if !moved || self.stream.is_none() || self.infos.busy || !self.can_edit_infos() {
            return;
        }
        if let Some(info) = self.preset_of_scene()
            && self.infos.now.as_ref() != Some(&info)
        {
            self.infos.draft = info;
            self.apply_infos();
        }
    }

    /// The picture of a category, asked for the first time it is needed.
    fn picture(&mut self, ui: &mut egui::Ui, category: Option<&Category>, size: Vec2) {
        let (rect, _) = ui.allocate_exact_size(size, egui::Sense::hover());
        ui.painter().rect_filled(rect, theme::RADIUS, theme::FIELD);
        let url = category.map_or("", |c| c.picture.as_str());
        if let Some(Some(texture)) = self.infos.pictures.get(url) {
            let whole = egui::Rect::from_min_max(egui::Pos2::ZERO, egui::pos2(1.0, 1.0));
            ui.painter()
                .image(texture.id(), rect, whole, Color32::WHITE);
            return;
        }
        ui.painter().text(
            rect.center(),
            egui::Align2::CENTER_CENTER,
            icon::GAME_CONTROLLER,
            egui::FontId::proportional(size.x * 0.6),
            MUTED,
        );
        if !url.is_empty() && self.persist && !self.infos.pictures.contains_key(url) {
            let url = url.to_owned();
            self.infos.pictures.insert(url.clone(), None);
            self.spawn(move || {
                let picture = channel::fetch_picture(&url).ok();
                Msg::Picture(url, picture)
            });
        }
    }

    /// The infos in place, always in sight above the preview.
    pub(super) fn infos_bar(&mut self, ui: &mut egui::Ui) {
        let mut edit = false;
        let mut chosen = None;
        ui.horizontal(|ui| {
            let now = self.infos.now.clone();
            self.picture(ui, now.as_ref().and_then(|i| i.category.as_ref()), PICTURE);
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if !self.can_edit_infos() {
                    self.ask_new_login(ui);
                } else {
                    let label = format!("{}  {}", icon::PENCIL_SIMPLE, t("Change", "Modifier"));
                    edit = ui
                        .add_enabled(now.is_some(), egui::Button::new(label))
                        .clicked();
                    if !self.infos.book.presets.is_empty() {
                        let label = format!("{}  {}", icon::LIGHTNING, t("Presets", "Préréglages"));
                        ui.menu_button(label, |ui| {
                            for (i, preset) in self.infos.book.presets.iter().enumerate() {
                                if ui.button(&preset.name).clicked() {
                                    chosen = Some(i);
                                }
                            }
                        });
                    }
                    if self.infos.busy {
                        ui.spinner();
                    }
                }
                ui.with_layout(Layout::top_down(Align::Min), |ui| {
                    ui.spacing_mut().item_spacing.y = 2.0;
                    let Some(now) = now else {
                        let text = match &self.infos.problem {
                            Some(e) => RichText::new(e).color(WARN),
                            None => RichText::new(t("Asking Twitch…", "Demande à Twitch…")),
                        };
                        ui.label(text);
                        return;
                    };
                    let title = match now.title.as_str() {
                        "" => t("(no title)", "(sans titre)"),
                        title => title,
                    };
                    let title = RichText::new(title).strong().size(16.0).color(TEXT);
                    ui.add(egui::Label::new(title).truncate())
                        .on_hover_text(&now.title);
                    let category = now.category.as_ref().map(|c| c.name.as_str());
                    let mut line = category
                        .unwrap_or(t("No category", "Sans catégorie"))
                        .to_owned();
                    for tag in &now.tags {
                        line += &format!("  ·  {tag}");
                    }
                    ui.add(egui::Label::new(RichText::new(line).color(MUTED)).truncate());
                });
            });
        });
        if edit {
            self.open_infos(false);
        }
        if let Some(preset) = chosen.and_then(|i| self.infos.book.presets.get(i)) {
            self.infos.draft = preset.info.clone();
            self.apply_infos();
        }
    }

    /// Logins from before the infos could be changed did not ask for it.
    fn ask_new_login(&mut self, ui: &mut egui::Ui) {
        self.new_login_button(ui);
        let hint = t(
            "Once, to allow Direct Cast to change the title and the category",
            "Une fois, pour autoriser Direct Cast à changer le titre et la catégorie",
        );
        ui.label(RichText::new(hint).color(MUTED));
    }

    /// Older logins did not ask for all that is needed now.
    pub(super) fn new_login_button(&mut self, ui: &mut egui::Ui) {
        let label = t("Log in again", "Se reconnecter");
        let free = self.stream.is_none() && !self.stream_starting;
        if ui.add_enabled(free, egui::Button::new(label)).clicked() {
            self.logout();
            self.show_login = true;
            self.start_login();
        }
    }

    pub(super) fn infos_window(&mut self, ctx: &egui::Context) {
        if !self.infos.open {
            return;
        }
        let mut ask = None;
        let before_start = self.infos.before_start;
        let title = if before_start {
            t(
                "Before you start: all good?",
                "Avant de démarrer : tout est bon ?",
            )
        } else {
            t("Infos of the stream", "Infos du stream")
        };
        let mut open = true;
        egui::Window::new(title)
            .id(egui::Id::unique("infos"))
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, Vec2::ZERO)
            .show(ctx, |ui| {
                ui.set_width(560.0);
                let height = (ctx.content_rect().height() - 170.0).max(200.0);
                egui::ScrollArea::vertical()
                    .max_height(height)
                    .show(ui, |ui| {
                        self.presets_line(ui, &mut ask);
                        self.title_field(ui, &mut ask);
                        self.category_field(ui, &mut ask);
                        self.tags_field(ui);
                        self.details(ui);
                    });
                ui.separator();
                self.infos_buttons(ui, &mut ask);
            });
        let typing = ctx.memory(|m| m.focused().is_some());
        if !open || (!typing && ctx.input(|i| i.key_pressed(Key::Escape))) {
            ask = Some(Ask::Close);
        }
        match ask {
            Some(Ask::Apply) => self.apply_infos(),
            Some(Ask::Close) => {
                self.infos.open = false;
                self.infos.before_start = false;
            }
            Some(Ask::Search(query)) => {
                if let Auth::LoggedIn(session) = &self.auth {
                    let session = session.clone();
                    self.infos.asked = query.clone();
                    self.spawn(move || {
                        let found = session.categories(&query);
                        Msg::Categories(query, found.map_err(|e| format!("{e:#}")))
                    });
                }
            }
            Some(Ask::Keep(name)) => {
                let draft = self.infos.draft.clone();
                self.infos.book.keep(&name, draft);
                self.infos.preset_name.clear();
                self.save_book();
            }
            Some(Ask::Forget(i)) => {
                self.infos.book.presets.remove(i);
                self.save_book();
            }
            None => {}
        }
    }

    pub(super) fn categories_received(&mut self, query: &str, got: Result<Vec<Category>, String>) {
        // An answer to letters typed since then is of no use.
        if query != self.infos.asked {
            return;
        }
        match got {
            Ok(found) => self.infos.results = found,
            Err(e) => self.infos.problem = Some(e),
        }
    }

    fn presets_line(&mut self, ui: &mut egui::Ui, ask: &mut Option<Ask>) {
        ui.label(RichText::new(t("Presets", "Préréglages")).color(MUTED));
        ui.horizontal_wrapped(|ui| {
            for (i, preset) in self.infos.book.presets.iter().enumerate() {
                let on = preset.info == self.infos.draft;
                let button = ui.selectable_label(on, &preset.name);
                if button.clicked() {
                    self.infos.draft = preset.info.clone();
                }
                button.context_menu(|ui| {
                    if ui
                        .button(t("Delete this preset", "Supprimer ce préréglage"))
                        .clicked()
                    {
                        *ask = Some(Ask::Forget(i));
                        ui.close();
                    }
                });
            }
            let hint = t("Save as…", "Garder sous le nom…");
            let edit = egui::TextEdit::singleline(&mut self.infos.preset_name)
                .hint_text(hint)
                .desired_width(150.0);
            let r = ui.add(edit);
            r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::TextInput, true, hint));
            let entered = r.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
            let named = !self.infos.preset_name.trim().is_empty();
            let keep = t(
                "Keep these infos as a preset",
                "Garder ces infos en préréglage",
            );
            if (theme::icon_button(ui, named, icon::FLOPPY_DISK, keep) || entered) && named {
                *ask = Some(Ask::Keep(self.infos.preset_name.clone()));
            }
        });
        ui.add_space(6.0);
    }

    fn title_field(&mut self, ui: &mut egui::Ui, ask: &mut Option<Ask>) {
        let title = &mut self.infos.draft.title;
        let label = ui.horizontal(|ui| {
            let label = ui.label(RichText::new(t("Title", "Titre")).color(MUTED));
            let count = format!("{} / {LONGEST_TITLE}", title.chars().count());
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.label(RichText::new(count).small().color(MUTED));
            });
            label.id
        });
        let edit = egui::TextEdit::singleline(title)
            .char_limit(LONGEST_TITLE)
            .font(egui::FontId::proportional(16.0))
            .desired_width(f32::INFINITY);
        let r = ui.add(edit).labelled_by(label.inner);
        if r.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) && !self.infos.busy {
            *ask = Some(Ask::Apply);
        }
        ui.add_space(6.0);
    }

    fn category_field(&mut self, ui: &mut egui::Ui, ask: &mut Option<Ask>) {
        ui.label(RichText::new(t("Category", "Catégorie")).color(MUTED));
        ui.horizontal(|ui| {
            let category = self.infos.draft.category.clone();
            self.picture(ui, category.as_ref(), Vec2::new(45.0, 60.0));
            ui.vertical(|ui| {
                ui.horizontal(|ui| {
                    let name = category.as_ref().map(|c| c.name.as_str());
                    let name = name.unwrap_or(t("No category", "Sans catégorie"));
                    ui.label(RichText::new(name).strong().size(16.0).color(TEXT));
                    let remove = t("Remove the category", "Retirer la catégorie");
                    if category.is_some() && theme::icon_button(ui, true, icon::X, remove) {
                        self.infos.draft.category = None;
                    }
                });
                let hint = t(
                    "Search: a few letters are enough",
                    "Chercher : quelques lettres suffisent",
                );
                let edit = egui::TextEdit::singleline(&mut self.infos.query)
                    .hint_text(format!("{}  {hint}", icon::MAGNIFYING_GLASS))
                    .desired_width(f32::INFINITY);
                let r = ui.add(edit);
                r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::TextInput, true, hint));
                if r.changed() {
                    self.infos.typed = Some(Instant::now());
                    ui.ctx().request_repaint_after(TYPING);
                }
                if r.lost_focus()
                    && ui.input(|i| i.key_pressed(Key::Enter))
                    && let Some(first) = self.infos.results.first().cloned()
                {
                    self.choose(first);
                }
            });
        });
        let query = self.infos.query.trim().to_owned();
        if self.infos.typed.is_some_and(|at| at.elapsed() >= TYPING) {
            self.infos.typed = None;
            if query.is_empty() {
                self.infos.results.clear();
                self.infos.asked.clear();
            } else if query != self.infos.asked {
                *ask = Some(Ask::Search(query.clone()));
            }
        }
        let shown = if query.is_empty() {
            self.infos.book.recent.clone()
        } else {
            self.infos.results.clone()
        };
        if !shown.is_empty() {
            if query.is_empty() {
                ui.label(RichText::new(t("Recent", "Récentes")).small().color(MUTED));
            }
            egui::ScrollArea::horizontal()
                .id_salt("categories")
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        for category in shown {
                            self.category_tile(ui, category);
                        }
                    });
                });
        }
        ui.add_space(6.0);
    }

    /// A category to click on: its picture and its name under it.
    fn category_tile(&mut self, ui: &mut egui::Ui, category: Category) {
        let inner = ui.allocate_ui(Vec2::new(78.0, 134.0), |ui| {
            ui.vertical(|ui| {
                ui.set_width(78.0);
                self.picture(ui, Some(&category), Vec2::new(78.0, 104.0));
                let name = RichText::new(&category.name).small().color(TEXT);
                ui.add(egui::Label::new(name).truncate().selectable(false));
            });
        });
        let r = ui
            .interact(
                inner.response.rect,
                ui.scope_id().with(("category", &category.id)),
                egui::Sense::click(),
            )
            .on_hover_text(&category.name)
            .on_hover_cursor(egui::CursorIcon::PointingHand);
        r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, &category.name));
        let chosen = self.infos.draft.category.as_ref().map(|c| &c.id) == Some(&category.id);
        if chosen || r.hovered() || r.has_focus() {
            let line = egui::Stroke::new(2.0, theme::accent_light());
            let inside = egui::StrokeKind::Inside;
            ui.painter()
                .rect_stroke(r.rect, theme::RADIUS, line, inside);
        }
        if r.clicked() {
            self.choose(category);
        }
    }

    fn choose(&mut self, category: Category) {
        self.infos.draft.category = Some(category);
        self.infos.query.clear();
        self.infos.results.clear();
        self.infos.asked.clear();
    }

    fn tags_field(&mut self, ui: &mut egui::Ui) {
        let tags = &mut self.infos.draft.tags;
        let title = format!("Tags ({} / {MOST_TAGS})", tags.len());
        ui.label(RichText::new(title).color(MUTED));
        ui.horizontal_wrapped(|ui| {
            let mut removed = None;
            for (i, tag) in tags.iter().enumerate() {
                let r = ui
                    .button(format!("{tag}  {}", icon::X))
                    .on_hover_text(t("Remove", "Retirer"));
                if r.clicked() {
                    removed = Some(i);
                }
            }
            if let Some(i) = removed {
                tags.remove(i);
            }
            if tags.len() < MOST_TAGS {
                let hint = t("Add a tag", "Ajouter un tag");
                let edit = egui::TextEdit::singleline(&mut self.infos.new_tag)
                    .hint_text(hint)
                    .desired_width(130.0);
                let r = ui.add(edit);
                r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::TextInput, true, hint));
                // Space and comma end a tag, as Twitch has none in them.
                let ended = self.infos.new_tag.ends_with([' ', ',']);
                let entered = r.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
                if ended || entered {
                    let typed = std::mem::take(&mut self.infos.new_tag);
                    if let Some(tag) = clean_tag(&typed) {
                        let known = tags.iter().any(|t| t.to_lowercase() == tag.to_lowercase());
                        if !known {
                            tags.push(tag);
                        }
                    }
                    r.request_focus();
                }
            }
        });
        ui.add_space(6.0);
    }

    fn details(&mut self, ui: &mut egui::Ui) {
        let draft = &mut self.infos.draft;
        ui.horizontal(|ui| {
            let label = ui.label(RichText::new(t("Language", "Langue")).color(MUTED));
            let now = LANGUAGES.iter().find(|(id, _)| *id == draft.language);
            let now = now.map_or(draft.language.as_str(), |(_, name)| name);
            egui::ComboBox::from_id_salt("language")
                .selected_text(now)
                .show_ui(ui, |ui| {
                    let other = ("other", t("Other", "Autre"));
                    for (id, name) in LANGUAGES.iter().chain([&other]) {
                        ui.selectable_value(&mut draft.language, (*id).to_owned(), *name);
                    }
                })
                .response
                .labelled_by(label.id);
        });
        let labels = t("Sensitive content", "Contenu sensible");
        egui::CollapsingHeader::new(format!("{labels} ({})", draft.labels.len()))
            .id_salt("labels")
            .show_unindented(ui, |ui| {
                for id in LABELS {
                    let mut on = draft.labels.iter().any(|l| l == id);
                    if ui.checkbox(&mut on, label_name(id)).changed() {
                        draft.labels.retain(|l| l != id);
                        if on {
                            draft.labels.push(id.to_owned());
                        }
                    }
                }
            });
        let branded = t(
            "Branded content: a brand pays for this stream",
            "Contenu sponsorisé : une marque paie ce stream",
        );
        ui.checkbox(&mut draft.branded, branded);

        let mut scenes = write(&self.scenes);
        let presets = &self.infos.book.presets;
        if presets.is_empty() {
            return;
        }
        let scene = scenes.active_scene_mut();
        let mut linked = scene.preset.clone();
        ui.horizontal(|ui| {
            let text = format!(
                "{} « {} » :",
                t("On air, the scene", "En direct, la scène"),
                scene.name
            );
            let label = ui.label(RichText::new(text).color(MUTED));
            let nothing = t("changes nothing", "ne change rien");
            egui::ComboBox::from_id_salt("linked")
                .selected_text(linked.as_deref().unwrap_or(nothing))
                .show_ui(ui, |ui| {
                    ui.selectable_value(&mut linked, None, nothing);
                    for preset in presets {
                        let name = Some(preset.name.clone());
                        ui.selectable_value(&mut linked, name, &preset.name);
                    }
                })
                .response
                .labelled_by(label.id);
        });
        if linked != scene.preset {
            scene.preset = linked;
            scenes.revision += 1;
        }
    }

    fn infos_buttons(&mut self, ui: &mut egui::Ui, ask: &mut Option<Ask>) {
        if let Some(e) = &self.infos.problem {
            ui.colored_label(WARN, e);
        }
        ui.horizontal(|ui| {
            let label = if self.infos.before_start {
                t("Start the stream", "Démarrer le stream")
            } else {
                t("Apply", "Appliquer")
            };
            let ready = !self.infos.busy && !self.infos.draft.title.trim().is_empty();
            let button = egui::Button::new(RichText::new(label).strong())
                .fill(theme::accent())
                .min_size(Vec2::new(140.0, 30.0));
            let entered = ui.input(|i| i.modifiers.command && i.key_pressed(Key::Enter));
            if ui.add_enabled(ready, button).clicked() || (entered && ready) {
                *ask = Some(Ask::Apply);
            }
            if ui.button(t("Cancel", "Annuler")).clicked() {
                *ask = Some(Ask::Close);
            }
            if self.infos.busy {
                ui.spinner();
            }
            if self.infos.before_start {
                let again = t(
                    "Show this before every stream",
                    "Montrer ceci avant chaque stream",
                );
                if ui.checkbox(&mut self.config.check_infos, again).changed() {
                    self.save_config();
                }
            }
        });
    }
}

#[cfg(test)]
pub fn example() -> Infos {
    let category = |id: &str, name: &str| Category {
        id: id.into(),
        name: name.into(),
        picture: String::new(),
    };
    let info = Info {
        title: "Racing : on construit un nouveau circuit".into(),
        category: Some(category("1", "Software and Game Development")),
        tags: ["Français", "Rust", "GameDev"].map(String::from).into(),
        language: "fr".into(),
        ..Info::default()
    };
    let mut book = Book::default();
    for name in ["Racing dev", "Discussion", "MMO"] {
        book.keep(name, info.clone());
    }
    for (id, name) in [
        ("2", "Just Chatting"),
        ("3", "Trackmania"),
        ("1", "Software"),
    ] {
        book.used(&category(id, name));
    }
    Infos {
        now: Some(info.clone()),
        draft: info,
        book,
        ..Infos::default()
    }
}
