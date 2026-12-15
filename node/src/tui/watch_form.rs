use ratatui::{
    Frame,
    crossterm::event::KeyCode,
    layout::Rect,
    text::Line,
    widgets::{Paragraph, Wrap},
};
use tokio::sync::mpsc::UnboundedSender;

use super::{GOLD, GREEN, MUTED, TEXT, TuiState, bold, panel, styled};
use crate::{network::jobs::PeerMessage, watch_profile::WatchRequest};

pub(super) struct WatchForm {
    fields: [String; 3],
    field: usize,
    error: bool,
}

impl Default for WatchForm {
    fn default() -> Self {
        Self {
            fields: [String::new(), String::new(), String::new()],
            field: 0,
            error: false,
        }
    }
}

impl WatchForm {
    pub fn insert(&mut self, input: &str) {
        let field = &mut self.fields[self.field];
        let limit: usize = [4096, 80, 10][self.field];
        let remaining = limit.saturating_sub(field.chars().count());
        field.extend(input.chars().filter(|ch| !ch.is_control()).take(remaining));
        self.error = false;
    }

    pub fn key(&mut self, key: KeyCode, sender: &UnboundedSender<PeerMessage>) {
        match key {
            KeyCode::Tab | KeyCode::Down => self.field = (self.field + 1) % self.fields.len(),
            KeyCode::BackTab | KeyCode::Up => {
                self.field = (self.field + self.fields.len() - 1) % self.fields.len()
            }
            KeyCode::Backspace => {
                self.fields[self.field].pop();
                self.error = false;
            }
            KeyCode::Char(ch) => self.insert(ch.encode_utf8(&mut [0; 4])),
            KeyCode::Enter => {
                let height = self.fields[2].trim();
                let height = if height.is_empty() {
                    Some(1)
                } else {
                    height.parse::<u32>().ok()
                };
                if let Some(height) =
                    height.filter(|&value| value > 0 && !self.fields[0].trim().is_empty())
                {
                    if sender
                        .send(PeerMessage::WatchRequested(WatchRequest {
                            source: self.fields[0].clone(),
                            label: self.fields[1].clone(),
                            start_height: Some(height),
                        }))
                        .is_ok()
                    {
                        *self = Self::default();
                    }
                } else {
                    self.error = true;
                }
            }
            _ => {}
        }
    }

    pub fn render(&self, frame: &mut Frame, area: Rect, state: &TuiState) {
        let lang = state.language;
        let prompts = [
            lang.text(
                "Address, Bitcoin URI or descriptor",
                "Adresse, URI Bitcoin ou descripteur",
            ),
            lang.text("Name (optional)", "Nom (facultatif)"),
            lang.text("Start block (default 1)", "Bloc de départ (1 par défaut)"),
        ];
        let mut lines = Vec::new();
        for (index, prompt) in prompts.iter().enumerate() {
            let value = self.fields[index].as_str();
            let color = if index == self.field { GOLD } else { MUTED };
            lines.push(Line::from(vec![
                bold(if index == self.field { "› " } else { "  " }, color),
                styled(*prompt, color),
            ]));
            if index == self.field || !value.is_empty() {
                let visible: String = value
                    .chars()
                    .skip(
                        value
                            .chars()
                            .count()
                            .saturating_sub(usize::from(area.width.saturating_sub(6))),
                    )
                    .collect();
                lines.push(Line::from(styled(format!("  {visible}"), TEXT)));
            }
        }
        if self.error {
            lines.push(Line::from(styled(
                lang.text(
                    "Enter a source and a start block of at least 1",
                    "Saisis une source et un bloc de départ supérieur ou égal à 1",
                ),
                GOLD,
            )));
        } else if let Some((error, message)) = &state.watch_message {
            lines.push(Line::from(styled(
                message,
                if *error { GOLD } else { GREEN },
            )));
        }
        lines.push(Line::from(bold(
            lang.text("Saved sources", "Sources enregistrées"),
            TEXT,
        )));
        lines.extend(
            state
                .watched_sources
                .iter()
                .map(|label| Line::from(styled(label, MUTED))),
        );
        frame.render_widget(
            Paragraph::new(lines)
                .block(panel(lang.text(" Watch list ", " Liste de suivi ")))
                .wrap(Wrap { trim: false }),
            area,
        );
    }
}
