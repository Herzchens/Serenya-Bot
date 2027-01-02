//! [`Reply`] as the JSON Discord takes. Cards use Components V2, which the
//! vendored serenity has no builders for; the dense panels stay embeds.

use serde_json::{Value, json};
use serenity::all::CreateAttachment;

use crate::ui::reply::{Button, ButtonStyle, Choice, Modal, Reply, Row, SEPARATOR, Tone, truncate};

const EPHEMERAL: u64 = 1 << 6;
/// The message appears without a push or desktop notification.
pub const SILENT: u64 = 1 << 12;
const COMPONENTS_V2: u64 = 1 << 15;
/// Discord's cap on the text of one V2 message.
const CARD_TEXT: usize = 4_000;

const ACTION_ROW: u8 = 1;
const BUTTON: u8 = 2;
const STRING_SELECT: u8 = 3;
const TEXT_INPUT: u8 = 4;
const SECTION: u8 = 9;
const TEXT: u8 = 10;
const THUMBNAIL: u8 = 11;
const FILE: u8 = 13;
const SEPARATOR_LINE: u8 = 14;
const CONTAINER: u8 = 17;

fn colour(tone: Tone) -> u32 {
    match tone {
        Tone::Info => 0xF5B8D0,
        Tone::Success => 0x85D6A7,
        Tone::Warning => 0xF2CB79,
        Tone::Error => 0xE66D80,
        Tone::Neutral => 0x9395A5,
        Tone::Loading => 0xB7A5E4,
    }
}

/// `<:name:id>` as the object Discord takes on a component.
fn emoji(written: &str) -> Option<Value> {
    let inner = written.strip_prefix('<')?.strip_suffix('>')?;
    let mut parts = inner.split(':');
    let (animated, name, id) = (parts.next()?, parts.next()?, parts.next()?);
    Some(json!({"name": name, "id": id, "animated": animated == "a"}))
}

fn button(button: &Button, expired: bool) -> Value {
    let label = truncate(&button.label, 80);
    let style = match button.style {
        ButtonStyle::Primary => 1,
        ButtonStyle::Secondary => 2,
        ButtonStyle::Success => 3,
        ButtonStyle::Danger => 4,
        // A link opens a page; there is nothing that could expire.
        ButtonStyle::Link => {
            return json!({"type": BUTTON, "style": 5, "label": label, "url": button.action});
        }
    };
    let mut out = json!({
        "type": BUTTON,
        "style": style,
        "custom_id": button.action,
        "disabled": button.disabled || expired,
    });
    match button.emoji.as_deref().and_then(emoji) {
        Some(icon) => out["emoji"] = icon,
        None => out["label"] = json!(label),
    }
    out
}

fn select(action: &str, placeholder: &str, choices: &[Choice], expired: bool) -> Value {
    let options: Vec<Value> = choices
        .iter()
        .take(25)
        .map(|c| {
            let mut option = json!({
                "label": truncate(&c.label, 100),
                "value": c.value,
                "default": c.selected,
            });
            if let Some(icon) = c.emoji.as_deref().and_then(emoji) {
                option["emoji"] = icon;
            }
            option
        })
        .collect();
    json!({
        "type": STRING_SELECT,
        "custom_id": action,
        "placeholder": truncate(placeholder, 150),
        "options": options,
        "disabled": expired,
    })
}

fn row(row: &Row, expired: bool) -> Value {
    let components = match row {
        Row::Buttons(buttons) => buttons.iter().take(5).map(|b| button(b, expired)).collect(),
        Row::Select {
            action,
            placeholder,
            choices,
        } => vec![select(action, placeholder, choices, expired)],
        Row::Toggles {
            action,
            placeholder,
            choices,
            most,
        } => {
            let mut menu = select(action, placeholder, choices, expired);
            menu["min_values"] = json!(0);
            menu["max_values"] = json!(most);
            vec![menu]
        }
    };
    json!({"type": ACTION_ROW, "components": components})
}

fn card(reply: &Reply, expired: bool) -> Value {
    let mut left = CARD_TEXT;
    let mut text = |content: String| -> Option<Value> {
        if content.is_empty() || left == 0 {
            return None;
        }
        let content = truncate(&content, left);
        left -= content.chars().count().min(left);
        Some(json!({"type": TEXT, "content": content}))
    };
    // The footer is reserved first so that a long body cannot push it out.
    let footer = reply
        .footer
        .as_ref()
        .and_then(|f| text(format!("-# {}", f.replace('\n', "\n-# "))));
    let title = reply.title.as_ref().and_then(|t| text(format!("### {t}")));
    let fields: Vec<String> = reply
        .fields
        .iter()
        .map(|(name, value)| format!("**{name}** · {value}"))
        .collect();
    let mut sections = reply.body.split(SEPARATOR);
    let first = sections.next().unwrap_or_default().to_owned();
    let head: Vec<Value> = [title, text(first), text(fields.join("\n"))]
        .into_iter()
        .flatten()
        .collect();
    let rest: Vec<Value> = sections
        .filter_map(|section| text(section.to_owned()))
        .flat_map(|section| [json!({"type": SEPARATOR_LINE}), section])
        .collect();

    let mut parts = Vec::new();
    match &reply.thumbnail {
        Some(url) if !head.is_empty() => parts.push(json!({
            "type": SECTION,
            "components": head,
            "accessory": {"type": THUMBNAIL, "media": {"url": url}},
        })),
        _ => parts.extend(head),
    }
    parts.extend(rest);
    if let Some(file) = &reply.file {
        parts.push(json!({"type": FILE, "file": {"url": format!("attachment://{}", file.name)}}));
    }
    parts.extend(footer);
    if reply.panel {
        parts.push(json!({"type": SEPARATOR_LINE}));
    }
    parts.extend(reply.rows.iter().map(|r| row(r, expired)));
    json!({"type": CONTAINER, "accent_color": colour(reply.tone), "components": parts})
}

fn embed(reply: &Reply) -> Value {
    let mut embed = json!({"color": colour(reply.tone)});
    if let Some(title) = &reply.title {
        embed["title"] = json!(title);
    }
    if let Some(url) = &reply.url {
        embed["url"] = json!(url);
    }
    if !reply.body.is_empty() {
        embed["description"] = json!(reply.body);
    }
    if !reply.fields.is_empty() {
        let fields: Vec<Value> = reply
            .fields
            .iter()
            .map(|(name, value)| json!({"name": name, "value": value, "inline": true}))
            .collect();
        embed["fields"] = json!(fields);
    }
    if let Some(footer) = &reply.footer {
        embed["footer"] = json!({"text": footer});
    }
    if let Some(url) = &reply.thumbnail {
        embed["thumbnail"] = json!({"url": url});
    }
    embed
}

/// The one-line form a control opens when it needs a value.
pub fn modal(modal: &Modal) -> Value {
    json!({
        "custom_id": modal.id,
        "title": truncate(&modal.title, 45),
        "components": [{"type": ACTION_ROW, "components": [{
            "type": TEXT_INPUT,
            "custom_id": "value",
            "style": 1,
            "label": truncate(&modal.label, 45),
            "required": true,
            "max_length": 20,
        }]}],
    })
}

pub struct Rendered {
    reply: Reply,
}

impl From<Reply> for Rendered {
    fn from(reply: Reply) -> Self {
        Self { reply }
    }
}

impl Rendered {
    /// The object of a new message. `private` asks for a reply only the caller
    /// sees, where the endpoint has such a thing.
    pub fn data(&self, private: bool) -> Value {
        let mut data = self.edited(private);
        data["flags"] = json!(data["flags"].as_u64().unwrap_or_default() | SILENT);
        data
    }

    /// What a message is edited into. Being silent is decided when it is sent.
    pub fn edited(&self, private: bool) -> Value {
        self.build(private, false)
    }

    /// The same message with its controls switched off, as JSON text. It waits
    /// for minutes after the reply: as a [`Value`] it would be dozens of small
    /// blocks, each keeping a page of the heap from going back to the system.
    pub fn expired(&self) -> Box<str> {
        self.build(false, true).to_string().into_boxed_str()
    }

    fn build(&self, private: bool, expired: bool) -> Value {
        let mut flags = if private { EPHEMERAL } else { 0 };
        // Track metadata is untrusted: nothing in a reply may ping anyone.
        let mut data = json!({"allowed_mentions": {"parse": []}});
        if self.reply.embed {
            data["embeds"] = json!([embed(&self.reply)]);
            let rows: Vec<Value> = self.reply.rows.iter().map(|r| row(r, expired)).collect();
            data["components"] = json!(rows);
        } else {
            flags |= COMPONENTS_V2;
            data["components"] = json!([card(&self.reply, expired)]);
        }
        data["flags"] = json!(flags);
        data
    }

    pub fn files(&self) -> Vec<CreateAttachment> {
        self.reply
            .file
            .iter()
            .map(|f| CreateAttachment::bytes(f.bytes.clone(), f.name.clone()))
            .collect()
    }
}

/// What Discord refuses a message for. The caller would see no answer at all.
#[cfg(test)]
pub(crate) mod rules {
    use std::collections::HashSet;

    use super::*;

    struct Seen {
        broken: Vec<String>,
        text: usize,
        parts: usize,
        ids: HashSet<String>,
    }

    impl Seen {
        fn check(&mut self, right: bool, what: &str, value: &Value) {
            if !right {
                self.broken.push(format!("{what}: {value}"));
            }
        }

        /// Text of one to `most` characters that is not blank.
        fn said(&mut self, value: &Value, most: usize, what: &str) {
            let text = value.as_str().unwrap_or_default();
            let right = !text.trim().is_empty() && text.chars().count() <= most;
            self.check(right, what, value);
        }

        fn link(&mut self, value: &Value, most: usize, what: &str) {
            let link = value.as_str().unwrap_or_default();
            let known = ["http://", "https://", "attachment://"];
            let right = known.iter().any(|k| link.starts_with(k)) && link.len() <= most;
            self.check(right, what, value);
        }

        fn id(&mut self, value: &Value) {
            self.said(value, 100, "id");
            let new = self.ids.insert(value.to_string());
            self.check(new, "the same id twice", value);
        }

        fn part(&mut self, part: &Value) {
            self.parts += 1;
            let children = part["components"].as_array();
            let count = children.map_or(0, Vec::len);
            match part["type"].as_u64().unwrap() as u8 {
                ACTION_ROW => self.check((1..=5).contains(&count), "row", part),
                SECTION => self.check((1..=3).contains(&count), "section", part),
                CONTAINER => self.check(count > 0, "container", part),
                TEXT => {
                    self.said(&part["content"], CARD_TEXT, "text");
                    self.text += part["content"].as_str().unwrap().chars().count();
                }
                THUMBNAIL => self.link(&part["media"]["url"], 2048, "picture"),
                BUTTON => {
                    if part.get("emoji").is_none() {
                        self.said(&part["label"], 80, "label");
                    }
                    match part["style"] == 5 {
                        true => self.link(&part["url"], 512, "button link"),
                        false => self.id(&part["custom_id"]),
                    }
                }
                STRING_SELECT => {
                    self.id(&part["custom_id"]);
                    self.said(&part["placeholder"], 150, "placeholder");
                    let options = part["options"].as_array().unwrap();
                    let most = part["max_values"].as_u64().unwrap_or(1) as usize;
                    let chosen = options.iter().filter(|o| o["default"] == true).count();
                    let right = (1..=25).contains(&options.len())
                        && (1..=options.len()).contains(&most)
                        && chosen <= most;
                    self.check(right, "menu", part);
                    let mut values = HashSet::new();
                    for option in options {
                        self.said(&option["label"], 100, "choice");
                        self.said(&option["value"], 100, "choice value");
                        let new = values.insert(option["value"].to_string());
                        self.check(new, "the same choice twice", option);
                    }
                }
                FILE | SEPARATOR_LINE => {}
                other => self.broken.push(format!("unknown part {other}")),
            }
            for child in children.into_iter().flatten() {
                self.part(child);
            }
            if let Some(accessory) = part.get("accessory") {
                self.part(accessory);
            }
        }

        fn embed(&mut self, embed: &Value) {
            let mut all = 0;
            let mut texts = vec![
                (&embed["title"], 256, "title"),
                (&embed["description"], 4096, "description"),
                (&embed["footer"]["text"], 2048, "footer"),
            ];
            let fields = embed["fields"].as_array().map_or(&[][..], Vec::as_slice);
            self.check(fields.len() <= 25, "fields", &embed["fields"]);
            for field in fields {
                self.said(&field["name"], 256, "field");
                self.said(&field["value"], 1024, "field value");
                texts.push((&field["name"], 256, "field"));
                texts.push((&field["value"], 1024, "field value"));
            }
            for (text, most, what) in texts {
                if !text.is_null() {
                    self.said(text, most, what);
                    all += text.as_str().unwrap().chars().count();
                }
            }
            self.check(all > 0 && all <= 6000, "length of the embed", &json!(all));
            for link in [&embed["url"], &embed["thumbnail"]["url"]] {
                if !link.is_null() {
                    self.link(link, 2048, "embed link");
                }
            }
        }
    }

    pub(crate) fn broken(reply: Reply) -> Vec<String> {
        let form = reply.modal.as_ref().map(modal);
        let data = Rendered::from(reply).data(false);
        let mut seen = Seen {
            broken: Vec::new(),
            text: 0,
            parts: 0,
            ids: HashSet::new(),
        };
        if let Some(form) = form {
            seen.said(&form["title"], 45, "form");
            seen.said(&form["custom_id"], 100, "form id");
            let field = &form["components"][0]["components"][0];
            seen.said(&field["label"], 45, "form label");
            return seen.broken;
        }
        for embed in data["embeds"].as_array().into_iter().flatten() {
            seen.embed(embed);
            let rows = data["components"].as_array().unwrap().len();
            seen.check(rows <= 5, "rows", &json!(rows));
        }
        for part in data["components"].as_array().unwrap() {
            seen.part(part);
        }
        seen.check(
            seen.text <= CARD_TEXT,
            "length of the card",
            &json!(seen.text),
        );
        seen.check(seen.parts <= 40, "parts", &json!(seen.parts));
        seen.broken
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::reply::FileOut;

    fn texts(value: &Value, into: &mut Vec<String>) {
        if value["type"] == TEXT {
            into.push(value["content"].as_str().unwrap().to_owned());
        }
        for child in value["components"].as_array().into_iter().flatten() {
            texts(child, into);
        }
    }

    fn full() -> Reply {
        let mut reply = Reply::ok("x".repeat(5_000))
            .title("Title")
            .field("name", "value")
            .footer("foot")
            .thumbnail(Some("https://example.com/a.png".into()))
            .row(Row::Buttons(vec![
                Button::new("go", "Go", ButtonStyle::Primary),
                Button::new("https://example.com/", "Docs", ButtonStyle::Link),
            ]))
            .row(Row::Select {
                action: "pick:1".into(),
                placeholder: "Pick".into(),
                choices: vec![Choice {
                    value: "0".into(),
                    label: "zero".into(),
                    selected: false,
                    emoji: None,
                }],
            });
        reply.file = Some(FileOut {
            name: "a.txt".into(),
            bytes: b"a".to_vec(),
        });
        reply
    }

    #[test]
    fn what_discord_refuses_is_noticed() {
        let menu = |values: &[&str]| Row::Select {
            action: "pick".into(),
            placeholder: "Pick".into(),
            choices: values
                .iter()
                .map(|value| Choice {
                    value: (*value).into(),
                    label: "a".into(),
                    selected: false,
                    emoji: None,
                })
                .collect(),
        };
        let link = |to: &str| Row::Buttons(vec![Button::new(to, "Go", ButtonStyle::Link)]);
        let card = || Reply::ok("said");
        assert_eq!(rules::broken(full()), [""; 0]);
        let many = (0..6).fold(card(), |reply, n| {
            reply.row(Row::Buttons(vec![Button::new(
                format!("go{}", n % 4),
                "Go",
                ButtonStyle::Primary,
            )]))
        });
        let with = |rows: Vec<Row>| {
            let mut reply = card();
            reply.rows = rows;
            reply
        };
        let mut nowhere = card();
        nowhere.thumbnail = Some("nowhere".into());
        for reply in [
            Reply::ok(""),
            with(vec![menu(&[])]),
            with(vec![menu(&["1", "1"])]),
            with(vec![menu(&["x".repeat(101).as_str()])]),
            with(vec![link("javascript:alert(1)")]),
            nowhere,
            many,
        ] {
            let shown = format!("{reply:?}");
            assert_ne!(rules::broken(reply), [""; 0], "{shown}");
        }
    }

    #[test]
    fn a_card_is_one_container_within_discord_limits() {
        let data = Rendered::from(full()).data(true);
        assert_eq!(data["flags"], json!(COMPONENTS_V2 | EPHEMERAL | SILENT));
        // V2 refuses messages that also carry the legacy parts.
        assert!(data.get("embeds").is_none() && data.get("content").is_none());
        let container = &data["components"][0];
        assert_eq!(container["accent_color"], json!(0x85D6A7));
        let mut said = Vec::new();
        texts(container, &mut said);
        let total: usize = said.iter().map(|t| t.chars().count()).sum();
        assert!(total <= CARD_TEXT, "{total}");
        assert!(said.iter().any(|t| t == "-# foot"), "the footer survives");
        assert_eq!(container["components"][0]["type"], json!(SECTION));
        assert_eq!(data["allowed_mentions"], json!({"parse": []}));
    }

    #[test]
    fn expiry_switches_controls_off_and_keeps_the_content() {
        let rendered = Rendered::from(full());
        let live = rendered.data(false);
        let dead: Value = serde_json::from_str(&rendered.expired()).unwrap();
        // Discord takes the flag for new messages only.
        assert_eq!(live["flags"], json!(COMPONENTS_V2 | SILENT));
        for edit in [&dead, &rendered.edited(false)] {
            assert_eq!(edit["flags"], json!(COMPONENTS_V2));
        }
        let mut before = Vec::new();
        let mut after = Vec::new();
        texts(&live["components"][0], &mut before);
        texts(&dead["components"][0], &mut after);
        assert_eq!(before, after);
        let parts = dead["components"][0]["components"].as_array().unwrap();
        let rows: Vec<&Value> = parts.iter().filter(|p| p["type"] == ACTION_ROW).collect();
        assert_eq!(rows[0]["components"][0]["disabled"], json!(true));
        assert!(rows[0]["components"][1].get("disabled").is_none(), "a link");
        assert_eq!(rows[1]["components"][0]["disabled"], json!(true));
    }

    #[test]
    fn dense_panels_stay_embeds() {
        let reply = Reply::info("body").field("a", "b").embed();
        let data = Rendered::from(reply).data(false);
        assert_eq!(data["flags"], json!(SILENT));
        assert_eq!(data["embeds"][0]["color"], json!(0xF5B8D0));
        assert_eq!(data["embeds"][0]["fields"][0]["inline"], json!(true));
    }

    #[test]
    fn the_short_panel_is_a_card_with_a_line_above_its_controls() {
        let mut reply = Reply::info("body").row(Row::Buttons(Vec::new()));
        reply.panel = true;
        let data = Rendered::from(reply).edited(false);
        // Without the flag Discord reads the components as those of an embed.
        assert_eq!(data["flags"], json!(COMPONENTS_V2));
        let parts = data["components"][0]["components"].as_array().unwrap();
        let kinds: Vec<_> = parts.iter().map(|part| &part["type"]).collect();
        assert_eq!(
            kinds,
            [&json!(TEXT), &json!(SEPARATOR_LINE), &json!(ACTION_ROW)]
        );
    }

    /// Discord sends the card back with prefix replies and with every press
    /// on it; serenity must read it although it does not know the types.
    #[test]
    fn serenity_reads_a_message_that_carries_a_card() {
        let data = Rendered::from(full()).data(false);
        let message = json!({
            "id": "1", "channel_id": "2", "content": "", "type": 0,
            "author": {"id": "3", "username": "s", "discriminator": "0000", "avatar": null},
            "timestamp": "2026-01-01T00:00:00Z", "edited_timestamp": null, "tts": false,
            "mention_everyone": false, "mentions": [], "mention_roles": [],
            "attachments": [], "embeds": [], "pinned": false,
            "flags": data["flags"], "components": data["components"],
        });
        let read: serenity::all::Message = serde_json::from_value(message).unwrap();
        assert!(read.components.is_empty());
        let plain = json!({"type": ACTION_ROW, "components": [
            {"type": BUTTON, "style": 1, "label": "a", "custom_id": "a"}]});
        let old: serenity::all::ActionRow = serde_json::from_value(plain).unwrap();
        assert_eq!(old.components.len(), 1);
    }

    /// Section 15 of the response specification, copied independently of the
    /// code that implements it.
    #[test]
    fn feedback_cards_have_the_approved_title_and_accent() {
        use crate::ui::events::Event::*;
        const SUCCESS: u32 = 0x85D6A7;
        const WARNING: u32 = 0xF2CB79;
        const ERROR: u32 = 0xE66D80;
        const NEUTRAL: u32 = 0x9395A5;
        const LOADING: u32 = 0xB7A5E4;
        for (event, title, accent) in [
            (Paused, "A Moment of Silence", SUCCESS),
            (Resumed, "The Melody Returns", SUCCESS),
            (Skipped, "Onto the Next Melody", SUCCESS),
            (Restarted, "Back to a Familiar Melody", SUCCESS),
            (Forward, "Further Into the Melody", SUCCESS),
            (Rewind, "Revisiting a Moment", SUCCESS),
            (Stopped, "The Final Note", SUCCESS),
            (Joined, "A Place for Melodies", SUCCESS),
            (Moved, "A Change of Scenery", SUCCESS),
            (Left, "Until We Meet Again", SUCCESS),
            (Stay, "An Endless Melody", SUCCESS),
            (Sleep, "A Gentle Farewell", SUCCESS),
            (Loop, "A Melody Worth Repeating", SUCCESS),
            (NoVoice, "A Missing Connection", WARNING),
            (WrongVoice, "Different Frequencies", WARNING),
            (NothingPlaying, "A Moment of Silence", WARNING),
            (NotAllowed, "A Melody Not Yours", WARNING),
            (MoveDenied, "A Melody in Progress", WARNING),
            (Expired, "A Moment Too Late", WARNING),
            (QueueFull, "No More Room for Melodies", WARNING),
            (EffectFailed, "A Distorted Melody", ERROR),
            (PlaybackFailed, "An Interrupted Melody", ERROR),
            (QueueEnded, "The Last Melody", NEUTRAL),
            (Idle, "Until Another Melody", NEUTRAL),
            (EmptyRoom, "An Empty Stage", NEUTRAL),
            (SleepDone, "Time to Rest", NEUTRAL),
            (Preparing, "Finding the Rhythm", LOADING),
        ] {
            let data = Rendered::from(event.card("body")).data(false);
            assert_eq!(
                data,
                json!({
                    "allowed_mentions": {"parse": []},
                    "flags": COMPONENTS_V2 | SILENT,
                    "components": [{"type": CONTAINER, "accent_color": accent, "components": [
                        {"type": TEXT, "content": format!("### {title}")},
                        {"type": TEXT, "content": "body"},
                    ]}],
                }),
                "{event:?}"
            );
        }
    }

    #[test]
    fn no_language_string_carries_an_emoji() {
        let english = include_str!("../../language/en.toml");
        let emoji = |c: char| matches!(u32::from(c), 0x2600..=0x27BF | 0x1F000.. | 0xFE0F);
        let found: Vec<&str> = english.lines().filter(|l| l.chars().any(emoji)).collect();
        assert!(found.is_empty(), "{found:?}");
    }

    /// An icon stands alone; without one the control keeps its name.
    #[test]
    fn a_control_is_its_icon_or_else_its_name() {
        let mut with = Button::new("control:skip", "Skip", ButtonStyle::Secondary);
        with.emoji = Some("<:btn_skip:5>".into());
        assert_eq!(
            button(&with, false),
            json!({"type": BUTTON, "style": 2, "custom_id": "control:skip", "disabled": false,
                   "emoji": {"name": "btn_skip", "id": "5", "animated": false}})
        );
        with.emoji = None;
        assert_eq!(button(&with, false)["label"], json!("Skip"));
    }

    #[test]
    fn a_menu_of_toggles_can_be_emptied_and_holds_what_is_on() {
        let on = |value: &str| Choice {
            value: value.into(),
            label: value.into(),
            selected: true,
            emoji: None,
        };
        let menu = Row::Toggles {
            action: "a".into(),
            placeholder: "p".into(),
            choices: vec![on("x"), on("y")],
            most: 2,
        };
        let menu = &row(&menu, false)["components"][0];
        assert_eq!(
            (&menu["min_values"], &menu["max_values"]),
            (&json!(0), &json!(2))
        );
        assert_eq!(menu["options"][1]["default"], true);
    }
}
