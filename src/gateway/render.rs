//! [`Reply`] as Discord objects.

use serenity::all::{
    ButtonStyle, Colour, CreateActionRow, CreateAllowedMentions, CreateAttachment, CreateButton,
    CreateEmbed, CreateEmbedFooter, CreateInteractionResponseFollowup,
    CreateInteractionResponseMessage, CreateMessage, CreateSelectMenu, CreateSelectMenuKind,
    CreateSelectMenuOption, EditInteractionResponse,
};

use crate::ui::reply::{self, Reply, Row, Tone, truncate};

pub struct Rendered {
    embed: CreateEmbed,
    rows: Vec<CreateActionRow>,
    file: Option<CreateAttachment>,
}

fn colour(tone: Tone) -> Colour {
    Colour::new(match tone {
        Tone::Info => 0x5865F2,
        Tone::Success => 0x57F287,
        Tone::Warning => 0xFEE75C,
        Tone::Error => 0xED4245,
    })
}

fn style(style: reply::ButtonStyle) -> ButtonStyle {
    match style {
        reply::ButtonStyle::Primary => ButtonStyle::Primary,
        reply::ButtonStyle::Secondary => ButtonStyle::Secondary,
        reply::ButtonStyle::Success => ButtonStyle::Success,
        reply::ButtonStyle::Danger => ButtonStyle::Danger,
    }
}

fn row(row: Row) -> CreateActionRow {
    match row {
        Row::Buttons(buttons) => CreateActionRow::Buttons(
            buttons
                .into_iter()
                .take(5)
                .map(|b| {
                    CreateButton::new(b.action)
                        .label(truncate(&b.label, 80))
                        .style(style(b.style))
                        .disabled(b.disabled)
                })
                .collect(),
        ),
        Row::Select {
            action,
            placeholder,
            choices,
        } => {
            let options = choices
                .into_iter()
                .take(25)
                .map(|c| {
                    CreateSelectMenuOption::new(truncate(&c.label, 100), c.value)
                        .default_selection(c.selected)
                })
                .collect();
            CreateActionRow::SelectMenu(
                CreateSelectMenu::new(action, CreateSelectMenuKind::String { options })
                    .placeholder(truncate(&placeholder, 150)),
            )
        }
    }
}

/// Track metadata is untrusted: nothing in a reply may ping anyone.
fn silent() -> CreateAllowedMentions {
    CreateAllowedMentions::new()
}

impl From<Reply> for Rendered {
    fn from(reply: Reply) -> Self {
        let mut embed = CreateEmbed::new().colour(colour(reply.tone));
        if let Some(title) = reply.title {
            embed = embed.title(title);
        }
        if !reply.body.is_empty() {
            embed = embed.description(reply.body);
        }
        for (name, value) in reply.fields {
            embed = embed.field(name, value, true);
        }
        if let Some(footer) = reply.footer {
            embed = embed.footer(CreateEmbedFooter::new(footer));
        }
        if let Some(url) = reply.thumbnail {
            embed = embed.thumbnail(url);
        }
        Self {
            embed,
            rows: reply.rows.into_iter().map(row).collect(),
            file: reply.file.map(|f| CreateAttachment::bytes(f.bytes, f.name)),
        }
    }
}

impl Rendered {
    pub fn response(self, private: bool) -> CreateInteractionResponseMessage {
        let message = CreateInteractionResponseMessage::new()
            .embed(self.embed)
            .components(self.rows)
            .allowed_mentions(silent())
            .ephemeral(private);
        match self.file {
            Some(file) => message.add_file(file),
            None => message,
        }
    }

    /// Completes a deferred response.
    pub fn edit(self) -> EditInteractionResponse {
        let message = EditInteractionResponse::new()
            .embed(self.embed)
            .components(self.rows)
            .allowed_mentions(silent());
        match self.file {
            Some(file) => message.new_attachment(file),
            None => message,
        }
    }

    pub fn followup(self, private: bool) -> CreateInteractionResponseFollowup {
        let message = CreateInteractionResponseFollowup::new()
            .embed(self.embed)
            .components(self.rows)
            .allowed_mentions(silent())
            .ephemeral(private);
        match self.file {
            Some(file) => message.add_file(file),
            None => message,
        }
    }

    pub fn message(self) -> CreateMessage {
        let message = CreateMessage::new()
            .embed(self.embed)
            .components(self.rows)
            .allowed_mentions(silent());
        match self.file {
            Some(file) => message.add_file(file),
            None => message,
        }
    }
}
