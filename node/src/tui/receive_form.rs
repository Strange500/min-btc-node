use std::{
    io::Write,
    process::{Command, Stdio},
};

use ratatui::{
    Frame,
    crossterm::event::KeyCode,
    layout::Rect,
    text::Line,
    widgets::{Paragraph, Wrap},
};

use super::{GOLD, GREEN, MUTED, TEXT, TuiState, bold, panel, styled};

pub(super) struct ReceiveForm {
    index: String,
    selected: Option<(usize, crate::watch_profile::WatchProfile)>,
    message: Option<(bool, String)>,
    scroll: u16,
}

impl Default for ReceiveForm {
    fn default() -> Self {
        Self {
            index: "0".into(),
            selected: None,
            message: None,
            scroll: 0,
        }
    }
}

impl ReceiveForm {
    fn source<'a>(
        &self,
        state: &TuiState,
        sources: &'a [crate::watch_profile::ReceiveSource],
    ) -> Result<&'a crate::watch_profile::ReceiveSource, String> {
        if state.watch_blocked {
            return Err("Scan paused: tracking changes could not be saved".into());
        }
        if sources.is_empty() {
            return Err("No eligible receive source".into());
        }
        if let [source] = sources {
            return Ok(source);
        }
        let (entry, profile) = self
            .selected
            .as_ref()
            .ok_or("Press Tab to select a receive source")?;
        if profile != &state.watch_profile {
            return Err("Watch profile changed; press Tab to select a source again".into());
        }
        sources
            .iter()
            .find(|source| source.entry_index == *entry)
            .ok_or_else(|| "Selected source unavailable".into())
    }

    fn address(
        &self,
        state: &TuiState,
    ) -> Result<(crate::watch_profile::ReceiveSource, String), String> {
        let network = state.network_kind.ok_or("Network unavailable")?;
        let sources = state.watch_profile.receive_sources(network);
        let source = self.source(state, &sources)?;
        let index: u32 = self.index.parse().map_err(|_| "Enter a valid index")?;
        let address = state
            .watch_profile
            .receive_address(network, source.entry_index, index)
            .map_err(|e| e.to_string())?;
        Ok((source.clone(), address.to_string()))
    }

    pub(super) fn key(&mut self, key: KeyCode, state: &TuiState) {
        match key {
            KeyCode::Up => self.scroll = self.scroll.saturating_sub(1),
            KeyCode::Down => self.scroll = self.scroll.saturating_add(1).min(1000),
            KeyCode::Tab => {
                if let Some(network) = state.network_kind {
                    let sources = state.watch_profile.receive_sources(network);
                    let previous = self
                        .selected
                        .as_ref()
                        .filter(|(_, profile)| profile == &state.watch_profile)
                        .map(|(index, _)| *index);
                    self.selected = next_source(&sources, previous)
                        .map(|index| (index, state.watch_profile.clone()));
                }
                self.message = None;
            }
            KeyCode::Char(c) if c.is_ascii_digit() && self.index.len() < 10 => {
                self.index.push(c);
                self.message = None;
            }
            KeyCode::Backspace => {
                self.index.pop();
                self.message = None;
            }
            KeyCode::Char('c' | 'C') => {
                self.message = Some(match self.address(state) {
                    Ok((_, address)) => match copy_address(&address) {
                        Ok(()) => (
                            false,
                            "Clipboard command succeeded for previous copy; verify pasted address"
                                .into(),
                        ),
                        Err(error) => (true, format!("Clipboard failed: {error}")),
                    },
                    Err(error) => (true, error),
                });
            }
            _ => {}
        }
    }

    pub(super) fn render(&self, frame: &mut Frame, area: Rect, state: &TuiState) {
        let lang = state.language;
        let mut lines = vec![
            Line::from(styled(lang.text("Verify the full address and index on your unlocked Pico before use.", "Vérifiez l'adresse entière et l'index sur votre Pico déverrouillé avant utilisation."), GOLD)),
            Line::from(styled(lang.text("An index may already have been used.", "Un index peut déjà avoir été utilisé."), GOLD)),
            Line::from(styled(format!("{}: {}", lang.text("Receive index", "Index de réception"), self.index), TEXT)),
        ];
        match self.address(state) {
            Ok((source, address)) => {
                lines.push(Line::from(styled(
                    format!(
                        "{} #{}: {}",
                        lang.text("Source", "Source"),
                        source.entry_index,
                        source.label
                    ),
                    MUTED,
                )));
                if source.assumed_account {
                    lines.push(Line::from(styled(
                        lang.text("Assumed BIP84 account key", "Clé de compte BIP84 supposée"),
                        GOLD,
                    )));
                }
                lines.push(Line::from(styled(
                    format!(
                        "{}: 0..{}",
                        lang.text("Tracked indices", "Index suivis"),
                        source.limit.saturating_sub(1)
                    ),
                    MUTED,
                )));
                lines.push(Line::from(bold(
                    lang.text("Receive address", "Adresse de réception"),
                    TEXT,
                )));
                lines.push(Line::from(styled(address, TEXT)));
            }
            Err(error) => {
                if let Some(network) = state.network_kind {
                    let sources = state.watch_profile.receive_sources(network);
                    if let Ok(source) = self.source(state, &sources) {
                        lines.push(Line::from(styled(
                            format!(
                                "{} #{}: {}",
                                lang.text("Source", "Source"),
                                source.entry_index,
                                source.label
                            ),
                            MUTED,
                        )));
                        lines.push(Line::from(styled(
                            format!(
                                "{}: 0..{}",
                                lang.text("Tracked indices", "Index suivis"),
                                source.limit.saturating_sub(1)
                            ),
                            MUTED,
                        )));
                    }
                }
                lines.push(Line::from(styled(error, GOLD)));
            }
        }
        if let Some((error, message)) = &self.message {
            lines.push(Line::from(styled(
                message,
                if *error { GOLD } else { GREEN },
            )));
        }
        frame.render_widget(
            Paragraph::new(lines)
                .block(panel(lang.text(" Receive ", " Recevoir ")))
                .wrap(Wrap { trim: false })
                .scroll((self.scroll, 0)),
            area,
        );
    }
}

fn next_source(
    sources: &[crate::watch_profile::ReceiveSource],
    selected: Option<usize>,
) -> Option<usize> {
    if sources.is_empty() {
        return None;
    }
    let next = selected
        .and_then(|id| sources.iter().position(|source| source.entry_index == id))
        .map_or(0, |position| (position + 1) % sources.len());
    Some(sources[next].entry_index)
}

fn copy_address(address: &str) -> Result<(), String> {
    let (program, args): (&str, &[&str]) = if std::env::var_os("WAYLAND_DISPLAY").is_some() {
        ("wl-copy", &[])
    } else if std::env::var_os("DISPLAY").is_some() {
        ("xclip", &["-selection", "clipboard"])
    } else {
        return Err("No graphical clipboard available".into());
    };
    copy_with(program, args, address)
}

fn copy_with(program: &str, args: &[&str], address: &str) -> Result<(), String> {
    let mut child = Command::new(program)
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| e.to_string())?;
    let write = child
        .stdin
        .take()
        .ok_or("Clipboard stdin unavailable")?
        .write_all(address.as_bytes());
    let status = child.wait().map_err(|e| e.to_string())?;
    write.map_err(|e| e.to_string())?;
    if status.success() {
        Ok(())
    } else {
        Err(format!("clipboard command exited with {status}"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clipboard_exit_status_is_checked() {
        assert!(copy_with("sh", &["-c", "cat >/dev/null"], "tb1-example").is_ok());
        assert!(copy_with("sh", &["-c", "exit 1"], "tb1-example").is_err());
        assert!(copy_with("no-such-clipboard-program", &[], "tb1-example").is_err());
    }

    #[test]
    fn duplicate_labels_cycle_by_entry_identity() {
        use crate::watch_profile::ReceiveSource;
        let sources = vec![
            ReceiveSource {
                entry_index: 2,
                label: "Pico".into(),
                limit: 20,
                assumed_account: false,
            },
            ReceiveSource {
                entry_index: 5,
                label: "Pico".into(),
                limit: 20,
                assumed_account: false,
            },
        ];
        assert_eq!(next_source(&sources, None), Some(2));
        assert_eq!(next_source(&sources, Some(2)), Some(5));
        assert_eq!(next_source(&sources, Some(5)), Some(2));
        let mut form = ReceiveForm::default();
        let mut state = TuiState::default();
        form.selected = Some((5, state.watch_profile.clone()));
        assert_eq!(form.source(&state, &sources).unwrap().entry_index, 5);
        state.watch_blocked = true;
        assert!(form.source(&state, &sources).is_err());
        assert!(
            ReceiveForm::default()
                .source(&TuiState::default(), &sources)
                .is_err()
        );
    }

    #[test]
    fn index_input_is_bounded_by_tracked_profile() {
        use crate::watch_profile::WatchRequest;
        let network = primitives::network::Network::Testnet4;
        let mut state = TuiState {
            network_kind: Some(network),
            ..Default::default()
        };
        state.watch_profile.add(WatchRequest {
            source: "wpkh([5c9e228d/84h/1h/0h]tpubDCZB6sR48s4T5Cr8qHUYSZEFCQMMHRg8AoVKVmvcAP5bRw7ArDKeoNwKAJujV3xCPkBvXH5ejSgbgyN6kREmF7sMd41NdbuHa8n1DZNxSMg/<0;1>/*)".into(),
            label: "Pico".into(), start_height: None,
        }, network).unwrap();
        let mut form = ReceiveForm::default();
        assert_eq!(
            form.address(&state).unwrap().1,
            "tb1qkvwu9g3k2pdxewfqr7syz89r3gj557l3uuf9r9"
        );
        form.key(KeyCode::Backspace, &state);
        form.key(KeyCode::Char('1'), &state);
        form.key(KeyCode::Char('9'), &state);
        assert!(form.address(&state).is_ok());
        form.key(KeyCode::Backspace, &state);
        form.key(KeyCode::Backspace, &state);
        form.key(KeyCode::Char('2'), &state);
        form.key(KeyCode::Char('0'), &state);
        assert!(form.address(&state).is_err());
        state.watch_blocked = true;
        assert!(form.address(&state).is_err());
    }

    #[test]
    fn no_source_fails_closed() {
        let state = TuiState {
            network_kind: Some(primitives::network::Network::Testnet4),
            ..Default::default()
        };
        assert!(ReceiveForm::default().address(&state).is_err());
    }
}
