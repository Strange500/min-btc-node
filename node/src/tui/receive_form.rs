use std::{
    io::Write,
    process::{Command, Stdio},
    sync::mpsc::{self, Receiver, TryRecvError},
    thread,
    time::{Duration, Instant},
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
    scroll_limit: u16,
    pending: Option<Receiver<Result<(), String>>>,
}

impl Default for ReceiveForm {
    fn default() -> Self {
        Self {
            index: "0".into(),
            selected: None,
            message: None,
            scroll: 0,
            scroll_limit: 0,
            pending: None,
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
            KeyCode::Down => self.scroll = self.scroll.saturating_add(1).min(self.scroll_limit),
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
                if self.pending.is_none() {
                    self.message = None;
                }
            }
            KeyCode::Char(c) if c.is_ascii_digit() && self.index.len() < 10 => {
                self.index.push(c);
                if self.pending.is_none() {
                    self.message = None;
                }
            }
            KeyCode::Backspace => {
                self.index.pop();
                if self.pending.is_none() {
                    self.message = None;
                }
            }
            KeyCode::Char('c' | 'C') if self.pending.is_none() => match self.address(state) {
                Ok((_, address)) => self.start_copy(address),
                Err(error) => self.message = Some((true, error)),
            },
            _ => {}
        }
    }

    fn start_copy(&mut self, address: String) {
        let (sender, receiver) = mpsc::channel();
        match thread::Builder::new()
            .name("clipboard".into())
            .spawn(move || {
                let _ = sender.send(copy_address(&address));
            }) {
            Ok(_) => {
                self.pending = Some(receiver);
                self.message = Some((false, "Clipboard copy pending".into()));
            }
            Err(error) => self.message = Some((true, format!("Clipboard failed: {error}"))),
        }
    }

    pub(super) fn poll(&mut self) -> bool {
        let Some(pending) = &self.pending else {
            return false;
        };
        let result = match pending.try_recv() {
            Ok(result) => result,
            Err(TryRecvError::Empty) => return false,
            Err(TryRecvError::Disconnected) => Err("Clipboard worker stopped".into()),
        };
        self.pending = None;
        self.message = Some(match result {
            Ok(()) => (
                false,
                "Clipboard command succeeded for previous copy; verify pasted address".into(),
            ),
            Err(error) => (true, format!("Clipboard failed: {error}")),
        });
        true
    }

    pub(super) fn reset_scroll(&mut self) {
        self.scroll = 0;
    }

    pub(super) fn render(&mut self, frame: &mut Frame, area: Rect, state: &TuiState) {
        let lang = state.language;
        let mut lines = Vec::new();
        match state.network_kind {
            Some(primitives::network::Network::Regtest) => {
                lines.push(Line::from(styled(lang.text("Regtest host address is bcrt1; current Pico firmware displays tb1, so full addresses cannot be verified against it.", "L'adresse hôte regtest est bcrt1 ; le Pico actuel affiche tb1 : la comparaison complète est impossible."), GOLD)));
                lines.push(Line::from(styled(lang.text("Full verification requires Pico firmware with a regtest bcrt1 mode, unavailable on current firmware.", "La vérification complète exige un mode bcrt1 regtest, absent du micrologiciel Pico actuel."), GOLD)));
            }
            Some(primitives::network::Network::Signet) => {
                lines.push(Line::from(styled(lang.text("Verify the full address and index on your unlocked Pico before use.", "Vérifiez l'adresse entière et l'index sur votre Pico déverrouillé avant utilisation."), GOLD)));
                lines.push(Line::from(styled(lang.text("Pico cannot attest the chain; select and verify Signet separately.", "Le Pico ne peut pas attester la chaîne ; sélectionnez et vérifiez Signet séparément."), GOLD)));
            }
            _ => lines.push(Line::from(styled(lang.text("Verify the full address and index on your unlocked Pico before use.", "Vérifiez l'adresse entière et l'index sur votre Pico déverrouillé avant utilisation."), GOLD))),
        }
        lines.push(Line::from(styled(
            lang.text(
                "An index may already have been used.",
                "Un index peut déjà avoir été utilisé.",
            ),
            GOLD,
        )));
        lines.push(Line::from(styled(
            format!(
                "{}: {}",
                lang.text("Receive index", "Index de réception"),
                self.index
            ),
            TEXT,
        )));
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
        let paragraph = Paragraph::new(lines)
            .block(panel(lang.text(" Receive ", " Recevoir ")))
            .wrap(Wrap { trim: false });
        let inner = area.width.saturating_sub(4);
        let height = paragraph.line_count(inner);
        self.scroll_limit = height
            .saturating_sub(usize::from(area.height))
            .min(u16::MAX as usize) as u16;
        self.scroll = self.scroll.min(self.scroll_limit);
        frame.render_widget(paragraph.scroll((self.scroll, 0)), area);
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
    copy_with(program, args, address, Duration::from_secs(3))
}

fn copy_with(program: &str, args: &[&str], address: &str, timeout: Duration) -> Result<(), String> {
    // Addresses fit in an empty pipe, so this write cannot wait for the reader.
    if address.len() > 128 {
        return Err("Clipboard input too long".into());
    }
    let mut child = Command::new(program)
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| e.to_string())?;
    let started = Instant::now();
    let write = child
        .stdin
        .take()
        .ok_or("Clipboard stdin unavailable")
        .and_then(|mut input| {
            input
                .write_all(address.as_bytes())
                .map_err(|_| "Clipboard write failed")
        });
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                write.map_err(str::to_owned)?;
                return if status.success() {
                    Ok(())
                } else {
                    Err(format!("clipboard command exited with {status}"))
                };
            }
            Ok(None) if started.elapsed() < timeout => thread::sleep(Duration::from_millis(10)),
            result => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(match result {
                    Err(error) => error.to_string(),
                    _ => "clipboard command timed out".into(),
                });
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clipboard_exit_status_is_checked() {
        let timeout = Duration::from_secs(1);
        assert!(copy_with("sh", &["-c", "cat >/dev/null"], "tb1-example", timeout).is_ok());
        assert!(copy_with("sh", &["-c", "exit 1"], "tb1-example", timeout).is_err());
        assert!(copy_with("no-such-clipboard-program", &[], "tb1-example", timeout).is_err());
    }

    #[test]
    fn hanging_clipboard_times_out() {
        let started = Instant::now();
        let result = copy_with(
            "sh",
            &["-c", "exec sleep 10"],
            "tb1-example",
            Duration::from_millis(100),
        );
        assert!(result.unwrap_err().contains("timed out"));
        assert!(started.elapsed() < Duration::from_secs(2));
    }

    #[test]
    fn pending_copy_does_not_block_input_and_reports_completion() {
        let (sender, receiver) = mpsc::channel();
        let mut form = ReceiveForm::default();
        form.pending = Some(receiver);
        form.message = Some((false, "pending".into()));
        assert!(!form.poll());
        form.key(KeyCode::Backspace, &TuiState::default());
        assert!(form.index.is_empty());
        assert!(form.message.as_ref().unwrap().1.contains("pending"));
        sender.send(Ok(())).unwrap();
        assert!(form.poll());
        assert!(form.pending.is_none());
        assert!(form.message.as_ref().unwrap().1.contains("succeeded"));
    }

    #[test]
    fn network_verification_limits_are_rendered() {
        use primitives::network::Network;
        use ratatui::{Terminal, backend::TestBackend};
        for (network, expected) in [
            (Network::Signet, "Pico cannot attest the chain"),
            (Network::Regtest, "current Pico firmware displays tb1"),
        ] {
            let state = TuiState {
                network_kind: Some(network),
                ..Default::default()
            };
            let mut form = ReceiveForm::default();
            let mut terminal = Terminal::new(TestBackend::new(140, 16)).unwrap();
            terminal
                .draw(|frame| form.render(frame, frame.area(), &state))
                .unwrap();
            let buffer = terminal.backend().buffer();
            let text: String = (0..16)
                .flat_map(|y| (0..140).map(move |x| buffer[(x, y)].symbol()))
                .collect();
            assert!(text.contains(expected), "{text}");
            if network == Network::Regtest {
                assert!(text.contains("regtest bcrt1 mode"));
                assert!(!text.contains("Verify the full address and index"));
            }
        }
    }

    #[test]
    fn indexed_receive_uses_selected_test_network() {
        use crate::watch_profile::WatchRequest;
        use primitives::network::Network;
        for (network, prefix) in [(Network::Signet, "tb1"), (Network::Regtest, "bcrt1")] {
            let mut state = TuiState {
                network_kind: Some(network),
                ..Default::default()
            };
            state.watch_profile.add(WatchRequest {
                source: "wpkh([5c9e228d/84h/1h/0h]tpubDCZB6sR48s4T5Cr8qHUYSZEFCQMMHRg8AoVKVmvcAP5bRw7ArDKeoNwKAJujV3xCPkBvXH5ejSgbgyN6kREmF7sMd41NdbuHa8n1DZNxSMg/<0;1>/*)".into(),
                label: "Pico".into(), start_height: None,
            }, network).unwrap();
            let mut form = ReceiveForm::default();
            let first = form.address(&state).unwrap().1;
            assert!(first.starts_with(prefix));
            form.key(KeyCode::Backspace, &state);
            form.key(KeyCode::Char('1'), &state);
            let second = form.address(&state).unwrap().1;
            assert!(second.starts_with(prefix));
            assert_ne!(first, second);
            form.index = "20".into();
            assert!(form.address(&state).is_err());
        }
    }

    #[test]
    fn small_terminal_scrolls_through_full_address_and_clamps() {
        use crate::watch_profile::WatchRequest;
        use ratatui::{Terminal, backend::TestBackend};
        let network = primitives::network::Network::Testnet4;
        let mut state = TuiState {
            network_kind: Some(network),
            ..Default::default()
        };
        state.watch_profile.add(WatchRequest {
            source: "wpkh([5c9e228d/84h/1h/0h]tpubDCZB6sR48s4T5Cr8qHUYSZEFCQMMHRg8AoVKVmvcAP5bRw7ArDKeoNwKAJujV3xCPkBvXH5ejSgbgyN6kREmF7sMd41NdbuHa8n1DZNxSMg/<0;1>/*)".into(),
            label: "Pico".into(), start_height: None,
        }, network).unwrap();
        let address = "tb1qkvwu9g3k2pdxewfqr7syz89r3gj557l3uuf9r9";
        let mut found = String::new();
        let mut form = ReceiveForm::default();
        let mut terminal = Terminal::new(TestBackend::new(24, 8)).unwrap();
        for _ in 0..100 {
            terminal
                .draw(|frame| form.render(frame, frame.area(), &state))
                .unwrap();
            let buf = terminal.backend().buffer();
            for y in 1..7 {
                let row: String = (2..22).map(|x| buf[(x, y)].symbol()).collect();
                let row = row.trim();
                if !row.is_empty() && address[found.len()..].starts_with(row) {
                    found.push_str(row);
                }
            }
            form.key(KeyCode::Down, &state);
        }
        assert_eq!(found, address);
        assert_eq!(form.scroll, form.scroll_limit);
        assert!(form.scroll_limit < 100);
        form.reset_scroll();
        assert_eq!(form.scroll, 0);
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
