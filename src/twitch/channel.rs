//! What viewers see around the stream: title, category, tags, language, labels.

use std::path::PathBuf;

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use super::{ErrorResponse, HELIX, Session};
use crate::lang::t;

/// The limits of Twitch.
pub const LONGEST_TITLE: usize = 140;
pub const MOST_TAGS: usize = 10;
const LONGEST_TAG: usize = 25;
const RECENT: usize = 8;
/// Where the pictures of categories are, the only place they are taken from.
const PICTURES: &str = "https://static-cdn.jtvnw.net/";

/// The labels a channel may set, by their name for Twitch.
pub const LABELS: [&str; 6] = [
    "ProfanityVulgarity",
    "ViolentGraphic",
    "SexualThemes",
    "DrugsIntoxication",
    "Gambling",
    "DebatedSocialIssuesAndPolitics",
];

pub fn label_name(id: &str) -> &'static str {
    match id {
        "ProfanityVulgarity" => t("Strong language", "Langage grossier"),
        "ViolentGraphic" => t("Violence", "Violence"),
        "SexualThemes" => t("Sexual themes", "Thèmes sexuels"),
        "DrugsIntoxication" => t("Drugs, alcohol, tobacco", "Drogues, alcool, tabac"),
        "Gambling" => t("Gambling", "Jeux d'argent"),
        _ => t("Politics and social issues", "Politique et société"),
    }
}

/// Languages offered, as Twitch names them; "other" for the rest.
pub const LANGUAGES: [(&str, &str); 16] = [
    ("fr", "Français"),
    ("en", "English"),
    ("de", "Deutsch"),
    ("es", "Español"),
    ("it", "Italiano"),
    ("pt", "Português"),
    ("nl", "Nederlands"),
    ("pl", "Polski"),
    ("sv", "Svenska"),
    ("tr", "Türkçe"),
    ("ru", "Русский"),
    ("uk", "Українська"),
    ("ar", "العربية"),
    ("ja", "日本語"),
    ("ko", "한국어"),
    ("zh", "中文"),
];

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Category {
    pub id: String,
    pub name: String,
    /// Address of its picture; empty when unknown.
    pub picture: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Info {
    pub title: String,
    pub category: Option<Category>,
    pub tags: Vec<String>,
    pub language: String,
    pub labels: Vec<String>,
    pub branded: bool,
}

impl Info {
    /// What to ask Twitch to go from `before` to this; nothing for what stays the same.
    fn changes(&self, before: &Info) -> Map<String, Value> {
        let mut body = Map::new();
        let mut put = |key: &str, value: Value| {
            body.insert(key.to_owned(), value);
        };
        let title = self.title.trim();
        if title != before.title && !title.is_empty() {
            put("title", title.into());
        }
        let id = |info: &Info| info.category.as_ref().map(|c| c.id.clone());
        if id(self) != id(before) {
            put("game_id", id(self).unwrap_or_default().into());
        }
        if self.tags != before.tags {
            put("tags", json!(self.tags));
        }
        if self.language != before.language && !self.language.is_empty() {
            put("broadcaster_language", self.language.as_str().into());
        }
        let has = |info: &Info, id: &str| info.labels.iter().any(|l| l == id);
        let changed: Vec<Value> = LABELS
            .iter()
            .filter(|id| has(self, id) != has(before, id))
            .map(|id| json!({ "id": id, "is_enabled": has(self, id) }))
            .collect();
        if !changed.is_empty() {
            put("content_classification_labels", changed.into());
        }
        if self.branded != before.branded {
            put("is_branded_content", self.branded.into());
        }
        body
    }
}

/// A tag as Twitch takes them: letters and digits only, not too long; none if nothing is left.
pub fn clean_tag(typed: &str) -> Option<String> {
    let kept = typed.chars().filter(|c| c.is_alphanumeric());
    let tag: String = kept.take(LONGEST_TAG).collect();
    (!tag.is_empty()).then_some(tag)
}

/// Infos kept under a name, to come back in one click.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Preset {
    pub name: String,
    pub info: Info,
}

/// What is remembered about infos on this computer.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Book {
    pub presets: Vec<Preset>,
    /// The last categories used, the latest first.
    pub recent: Vec<Category>,
}

fn book_path() -> Result<PathBuf> {
    Ok(crate::config::data_dir()?.join("stream-infos.json"))
}

impl Book {
    pub fn load() -> Self {
        let text = book_path()
            .ok()
            .and_then(|p| std::fs::read_to_string(p).ok());
        text.and_then(|t| serde_json::from_str(&t).ok())
            .unwrap_or_default()
    }

    pub fn save(&self) -> Result<()> {
        let path = book_path()?;
        std::fs::write(&path, serde_json::to_string_pretty(self)?)
            .with_context(|| format!("écriture de {}", path.display()))
    }

    pub fn used(&mut self, category: &Category) {
        self.recent.retain(|c| c.id != category.id);
        self.recent.insert(0, category.clone());
        self.recent.truncate(RECENT);
    }

    /// Keeps `info` under `name`, in place of what had that name.
    pub fn keep(&mut self, name: &str, info: Info) {
        let name = name.trim().to_owned();
        match self.presets.iter_mut().find(|p| p.name == name) {
            Some(preset) => preset.info = info,
            None => self.presets.push(Preset { name, info }),
        }
    }

    pub fn preset(&self, name: &str) -> Option<&Preset> {
        self.presets.iter().find(|p| p.name == name)
    }
}

#[derive(Deserialize)]
struct List<T> {
    data: Vec<T>,
}

#[derive(Deserialize)]
struct Channel {
    title: String,
    game_id: String,
    game_name: String,
    broadcaster_language: String,
    #[serde(default)]
    tags: Vec<String>,
    #[serde(default)]
    content_classification_labels: Vec<String>,
    #[serde(default)]
    is_branded_content: bool,
}

#[derive(Deserialize)]
struct Found {
    id: String,
    name: String,
    #[serde(default)]
    box_art_url: String,
}

impl From<Found> for Category {
    fn from(f: Found) -> Self {
        Self {
            id: f.id,
            name: f.name,
            picture: bigger(&f.box_art_url),
        }
    }
}

/// Twitch gives thumbnails; the same address has them in other sizes.
fn bigger(url: &str) -> String {
    url.replace("{width}x{height}", "104x144")
        .replace("-52x72.", "-104x144.")
}

pub(super) fn data<T: serde::de::DeserializeOwned>(
    resp: reqwest::blocking::Response,
) -> Result<Vec<T>> {
    let resp = succeeded(resp)?;
    Ok(resp.json::<List<T>>()?.data)
}

/// The answer, or why Twitch refused, in its words.
pub(super) fn succeeded(resp: reqwest::blocking::Response) -> Result<reqwest::blocking::Response> {
    let status = resp.status();
    if status.is_success() {
        return Ok(resp);
    }
    let said = resp.json::<ErrorResponse>().map(|e| e.message);
    match said {
        Ok(said) if !said.is_empty() => bail!("Twitch : {said}"),
        _ => bail!("Twitch : {status}"),
    }
}

impl Session {
    pub fn info(&self) -> Result<Info> {
        let user = &self.account.user_id;
        let found = self.send(|http| {
            http.get(format!("{HELIX}/channels"))
                .query(&[("broadcaster_id", user)])
        })?;
        let channel: Channel = data(found)?
            .into_iter()
            .next()
            .context("Twitch ne connaît pas cette chaîne")?;
        let category = (!channel.game_id.is_empty()).then(|| Category {
            // The picture's address is not given here.
            picture: self.picture(&channel.game_id).unwrap_or_default(),
            id: channel.game_id,
            name: channel.game_name,
        });
        let mut labels = channel.content_classification_labels;
        // "Mature game" comes with the game: nobody sets it.
        labels.retain(|l| LABELS.contains(&l.as_str()));
        Ok(Info {
            title: channel.title,
            category,
            tags: channel.tags,
            language: channel.broadcaster_language,
            labels,
            branded: channel.is_branded_content,
        })
    }

    fn picture(&self, category: &str) -> Result<String> {
        let found = self.send(|http| {
            http.get(format!("{HELIX}/games"))
                .query(&[("id", category)])
        })?;
        let found: Vec<Found> = data(found)?;
        let first = found.into_iter().next().context("no such category")?;
        Ok(bigger(&first.box_art_url))
    }

    /// Changes what differs from `before`; gives the infos now in place.
    pub fn change(&self, before: &Info, wanted: &Info) -> Result<Info> {
        let body = wanted.changes(before);
        if !body.is_empty() {
            let user = &self.account.user_id;
            let done = self.send(|http| {
                http.patch(format!("{HELIX}/channels"))
                    .query(&[("broadcaster_id", user)])
                    .json(&body)
            })?;
            succeeded(done)?;
        }
        let mut now = wanted.clone();
        now.title = match wanted.title.trim() {
            "" => before.title.clone(),
            title => title.to_owned(),
        };
        Ok(now)
    }

    pub fn categories(&self, query: &str) -> Result<Vec<Category>> {
        let found = self.send(|http| {
            http.get(format!("{HELIX}/search/categories"))
                .query(&[("query", query), ("first", "20")])
        })?;
        let mut found: Vec<Category> = data::<Found>(found)?.into_iter().map(Into::into).collect();
        rank(&mut found, query);
        Ok(found)
    }
}

/// Names that start with what was typed come first, the rest as Twitch ordered it.
fn rank(found: &mut [Category], query: &str) {
    let query = query.trim().to_lowercase();
    found.sort_by_key(|c| {
        let name = c.name.to_lowercase();
        match name.as_str() {
            n if n == query => 0,
            n if n.starts_with(&query) => 1,
            _ => 2,
        }
    });
}

/// The picture of a category.
pub fn fetch_picture(url: &str) -> Result<image::RgbaImage> {
    if !url.starts_with(PICTURES) {
        bail!("not a picture of Twitch");
    }
    let bytes = super::http()?
        .get(url)
        .send()?
        .error_for_status()?
        .bytes()?;
    Ok(image::load_from_memory(&bytes)?.into_rgba8())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn category(id: &str, name: &str) -> Category {
        Category {
            id: id.into(),
            name: name.into(),
            picture: String::new(),
        }
    }

    fn info() -> Info {
        Info {
            title: "Racing".into(),
            category: Some(category("1", "Racing")),
            tags: vec!["Rust".into()],
            language: "fr".into(),
            labels: vec!["Gambling".into()],
            branded: false,
        }
    }

    #[test]
    fn only_what_changed_is_sent() {
        assert!(info().changes(&info()).is_empty());
        let new = Info {
            title: " Suite ".into(),
            category: None,
            tags: vec![],
            labels: vec!["ViolentGraphic".into()],
            ..info()
        };
        let expected = json!({
            "title": "Suite",
            "game_id": "",
            "tags": [],
            "content_classification_labels": [
                { "id": "ViolentGraphic", "is_enabled": true },
                { "id": "Gambling", "is_enabled": false },
            ],
        });
        assert_eq!(Value::Object(new.changes(&info())), expected);
    }

    #[test]
    fn an_empty_title_is_never_sent() {
        let new = Info {
            title: "  ".into(),
            ..info()
        };
        assert!(new.changes(&info()).is_empty());
    }

    #[test]
    fn tags_are_made_acceptable() {
        assert_eq!(clean_tag(" game dev! "), Some("gamedev".into()));
        assert_eq!(clean_tag("Français"), Some("Français".into()));
        assert_eq!(clean_tag(" #- "), None);
        assert_eq!(clean_tag(&"a".repeat(40)).unwrap().len(), LONGEST_TAG);
    }

    #[test]
    fn the_book_keeps_presets_and_recent_categories() {
        let mut book = Book::default();
        book.keep("Racing dev", info());
        book.keep(" Racing dev ", Info::default());
        assert_eq!(book.presets.len(), 1);
        assert_eq!(book.preset("Racing dev").unwrap().info, Info::default());
        for i in 0..12 {
            book.used(&category(&i.to_string(), "x"));
        }
        book.used(&category("8", "x"));
        let ids: Vec<_> = book.recent.iter().map(|c| c.id.as_str()).collect();
        assert_eq!(ids, ["8", "11", "10", "9", "7", "6", "5", "4"]);
    }

    #[test]
    fn exact_names_come_first() {
        let mut found = ["Just Chatting 2", "Not Just Chatting", "Just Chatting"]
            .map(|n| category(n, n))
            .to_vec();
        rank(&mut found, "just chatting");
        let names: Vec<_> = found.iter().map(|c| c.name.as_str()).collect();
        assert_eq!(
            names,
            ["Just Chatting", "Just Chatting 2", "Not Just Chatting"]
        );
    }

    #[test]
    fn answers_are_read() {
        let text = r#"{"data":[{"id":"33214","name":"Fortnite","box_art_url":"https://static-cdn.jtvnw.net/ttv-boxart/33214-52x72.jpg"}],"pagination":{}}"#;
        let list: List<Found> = serde_json::from_str(text).unwrap();
        let found: Category = list.data.into_iter().next().unwrap().into();
        assert!(found.picture.ends_with("33214-104x144.jpg"));
        let text = r#"{"broadcaster_id":"1","broadcaster_language":"fr","game_id":"","game_name":"","title":"Hi","delay":0,"tags":["a"]}"#;
        let channel: Channel = serde_json::from_str(text).unwrap();
        assert_eq!((channel.tags.len(), channel.is_branded_content), (1, false));
    }

    #[test]
    fn pictures_come_from_twitch_only() {
        assert!(fetch_picture("http://127.0.0.1/x.jpg").is_err());
    }
}
