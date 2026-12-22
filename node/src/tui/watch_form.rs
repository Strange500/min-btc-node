use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
    mpsc::{self, Receiver, TryRecvError},
};

use ratatui::{
    Frame,
    crossterm::event::KeyCode,
    layout::Rect,
    text::Line,
    widgets::{Paragraph, Wrap},
};
use tokio::sync::mpsc::UnboundedSender;

use super::{GOLD, GREEN, MUTED, TEXT, TuiState, bold, panel, styled};
use crate::{network::jobs::PeerMessage, pico_usb, watch_profile::WatchRequest};

enum UsbResult {
    Ports(Result<Vec<String>, pico_usb::PicoUsbError>),
    Descriptor(Result<String, pico_usb::PicoUsbError>, String, u32),
}

pub(super) struct WatchForm {
    fields: [String; 4],
    field: usize,
    error: bool,
    ports: Vec<String>,
    next_port: usize,
    pending: Option<Receiver<UsbResult>>,
    cancelled: Option<Arc<AtomicBool>>,
    usb_message: Option<(&'static str, &'static str)>,
    scroll: u16,
    scroll_limit: u16,
    follow_field: bool,
    last_watch_message: Option<(bool, String)>,
}

impl Default for WatchForm {
    fn default() -> Self {
        Self {
            fields: Default::default(),
            field: 0,
            error: false,
            ports: Vec::new(),
            next_port: 0,
            pending: None,
            cancelled: None,
            usb_message: None,
            scroll: 0,
            scroll_limit: 0,
            follow_field: false,
            last_watch_message: None,
        }
    }
}

impl WatchForm {
    pub fn insert(&mut self, input: &str) {
        let field = &mut self.fields[self.field];
        let limit: usize = [4096, 80, 10, 256][self.field];
        let remaining = limit.saturating_sub(field.chars().count());
        field.extend(input.chars().filter(|ch| !ch.is_control()).take(remaining));
        self.error = false;
    }

    pub fn key(
        &mut self,
        key: KeyCode,
        sender: &UnboundedSender<PeerMessage>,
        network: Option<primitives::network::Network>,
    ) {
        match key {
            KeyCode::PageUp => {
                self.scroll = self.scroll.saturating_sub(1);
                self.follow_field = false;
            }
            KeyCode::PageDown => {
                self.scroll = self.scroll.saturating_add(1).min(self.scroll_limit);
                self.follow_field = false;
            }
            KeyCode::Tab | KeyCode::BackTab | KeyCode::Up | KeyCode::Down | KeyCode::F(6) => {
                self.follow_field = true
            }
            KeyCode::F(5) | KeyCode::F(7) | KeyCode::Enter => {
                self.scroll = 0;
                self.follow_field = false;
            }
            _ => {}
        }
        match key {
            KeyCode::F(5) | KeyCode::F(7) if self.pending.is_none() => self.error = false,
            KeyCode::Enter => self.usb_message = None,
            _ => {}
        }
        match key {
            KeyCode::F(5) if self.pending.is_none() => {
                let (tx, rx) = mpsc::channel();
                self.pending = Some(rx);
                self.usb_message = Some((
                    "Searching for serial ports...",
                    "Recherche des ports série...",
                ));
                std::thread::spawn(move || {
                    let _ = tx.send(UsbResult::Ports(pico_usb::ports()));
                });
            }
            KeyCode::F(6) if !self.ports.is_empty() && self.pending.is_none() => {
                self.fields[3] = self.ports[self.next_port % self.ports.len()].clone();
                self.field = 3;
                self.next_port = (self.next_port + 1) % self.ports.len();
            }
            KeyCode::F(7) if self.pending.is_none() => {
                let height = if self.fields[2].trim().is_empty() {
                    Some(1)
                } else {
                    self.fields[2].trim().parse::<u32>().ok().filter(|&n| n > 0)
                };
                if !matches!(
                    network,
                    Some(
                        primitives::network::Network::Testnet4
                            | primitives::network::Network::Signet
                            | primitives::network::Network::Regtest
                    )
                ) {
                    self.usb_message = Some((
                        "Select Testnet4, Signet or Regtest before importing from Pico",
                        "Sélectionne Testnet4, Signet ou Regtest avant l’import Pico",
                    ));
                } else if self.fields[3].trim().is_empty() || height.is_none() {
                    self.usb_message = Some((
                        "Enter a USB port and valid start block",
                        "Saisis un port USB et un bloc de départ valide",
                    ));
                } else {
                    let port = self.fields[3].trim().to_owned();
                    let label = self.fields[1].clone();
                    let height = height.unwrap();
                    let (tx, rx) = mpsc::channel();
                    self.pending = Some(rx);
                    self.usb_message = Some((
                        "Unlock Pico and approve export (up to 5 minutes)",
                        "Déverrouille le Pico et approuve l’export (5 minutes max.)",
                    ));
                    let cancelled = Arc::new(AtomicBool::new(false));
                    self.cancelled = Some(cancelled.clone());
                    std::thread::spawn(move || {
                        let _ = tx.send(UsbResult::Descriptor(
                            pico_usb::export_descriptor(&port, &cancelled),
                            label,
                            height,
                        ));
                    });
                }
            }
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
                        self.fields[0].clear();
                    }
                } else {
                    self.error = true;
                }
            }
            _ => {}
        }
    }

    pub fn cancel(&mut self) {
        if let Some(cancelled) = self.cancelled.take() {
            cancelled.store(true, Ordering::Relaxed);
        }
        self.pending = None;
        self.usb_message = None;
    }

    pub fn poll(&mut self, sender: &UnboundedSender<PeerMessage>) -> bool {
        let Some(rx) = &self.pending else {
            return false;
        };
        let result = match rx.try_recv() {
            Ok(result) => result,
            Err(TryRecvError::Empty) => return false,
            Err(TryRecvError::Disconnected) => {
                self.pending = None;
                self.usb_message = Some(("USB operation failed; retry", "Échec USB ; réessaie"));
                self.scroll = 0;
                self.follow_field = false;
                return true;
            }
        };
        self.pending = None;
        self.cancelled = None;
        self.scroll = 0;
        self.follow_field = false;
        match result {
            UsbResult::Ports(Ok(ports)) => {
                self.ports = ports;
                self.next_port = 0;
                if self.ports.is_empty() {
                    self.usb_message = Some((
                        "No serial ports found; enter a port or retry",
                        "Aucun port série trouvé ; saisis un port ou réessaie",
                    ));
                } else {
                    self.fields[3] = self.ports[0].clone();
                    self.next_port = 1 % self.ports.len();
                    self.usb_message = Some((
                        "F6 selects another port; F7 imports",
                        "F6 choisit un autre port ; F7 importe",
                    ));
                }
            }
            UsbResult::Ports(Err(_)) => {
                self.usb_message = Some((
                    "Port search failed; enter a port or retry",
                    "Recherche des ports échouée ; saisis un port ou réessaie",
                ))
            }
            UsbResult::Descriptor(Ok(source), label, height) => {
                self.usb_message = if sender
                    .send(PeerMessage::WatchRequested(WatchRequest {
                        source,
                        label,
                        start_height: Some(height),
                    }))
                    .is_ok()
                {
                    Some((
                        "Export submitted; check saved sources",
                        "Export transmis ; vérifie les sources enregistrées",
                    ))
                } else {
                    Some(("Node unavailable; retry", "Nœud indisponible ; réessaie"))
                };
            }
            UsbResult::Descriptor(Err(pico_usb::PicoUsbError::WrongPort), _, _) => {
                self.usb_message = Some((
                    "No Pico protocol on this port; select another and retry",
                    "Aucun protocole Pico sur ce port ; choisis-en un autre et réessaie",
                ))
            }
            UsbResult::Descriptor(Err(pico_usb::PicoUsbError::DeviceRejected), _, _) => {
                self.usb_message = Some((
                    "Pico rejected export; unlock and retry",
                    "Export refusé par le Pico ; déverrouille et réessaie",
                ))
            }
            UsbResult::Descriptor(Err(_), _, _) => {
                self.usb_message = Some((
                    "Pico export failed or timed out; check connection and retry",
                    "Échec ou délai d’export Pico ; vérifie la connexion et réessaie",
                ))
            }
        }
        true
    }

    pub fn render(&mut self, frame: &mut Frame, area: Rect, state: &TuiState) {
        let lang = state.language;
        let prompts = [
            lang.text(
                "Address, Bitcoin URI or descriptor",
                "Adresse, URI Bitcoin ou descripteur",
            ),
            lang.text("Name (optional)", "Nom (facultatif)"),
            lang.text("Start block (default 1)", "Bloc de départ (1 par défaut)"),
            lang.text("Pico USB port (optional)", "Port USB Pico (facultatif)"),
        ];
        let mut lines = Vec::new();
        if self.last_watch_message != state.watch_message {
            self.last_watch_message = state.watch_message.clone();
            if state.watch_message.is_some() {
                self.scroll = 0;
                self.follow_field = false;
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
        }
        if let Some((en, fr)) = self.usb_message {
            lines.push(Line::from(styled(lang.text(en, fr), GOLD)));
        }
        if let Some((error, message)) = &state.watch_message {
            lines.push(Line::from(styled(
                message,
                if *error { GOLD } else { GREEN },
            )));
        }
        let width = area.width.saturating_sub(4);
        let mut field_start = 0;
        match state.network_kind {
            Some(primitives::network::Network::Signet) => lines.push(Line::from(styled(
                lang.text("Pico cannot attest the chain; select and verify Signet separately.", "Le Pico ne peut pas attester la chaîne ; sélectionne et vérifie Signet séparément."), GOLD,
            ))),
            Some(primitives::network::Network::Regtest) => lines.push(Line::from(styled(
                lang.text("Pico firmware without regtest mode shows tb1, not bcrt1. Before use, match the full bcrt1 address and index on the device.", "Sans mode regtest, le Pico affiche tb1 et non bcrt1. Avant utilisation, comparez l’adresse bcrt1 complète et l’index sur l’appareil."), GOLD,
            ))),
            _ => {}
        }
        for (index, prompt) in prompts.iter().enumerate() {
            if index == self.field {
                field_start = Paragraph::new(lines.clone())
                    .wrap(Wrap { trim: false })
                    .line_count(width);
            }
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
        let paragraph = Paragraph::new(lines)
            .block(panel(lang.text(" Watch list ", " Liste de suivi ")))
            .wrap(Wrap { trim: false });
        self.scroll_limit = paragraph
            .line_count(width)
            .saturating_sub(usize::from(area.height))
            .min(u16::MAX as usize) as u16;
        if self.follow_field {
            self.scroll = field_start.min(u16::MAX as usize) as u16;
            self.follow_field = false;
        }
        self.scroll = self.scroll.min(self.scroll_limit);
        frame.render_widget(paragraph.scroll((self.scroll, 0)), area);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn approved_export_is_forwarded_to_watch_request() {
        let (sender, mut receiver) = tokio::sync::mpsc::unbounded_channel();
        let (tx, rx) = mpsc::channel();
        let mut form = WatchForm::default();
        form.pending = Some(rx);
        tx.send(UsbResult::Descriptor(
            Ok("test descriptor".into()),
            "Pico".into(),
            42,
        ))
        .unwrap();
        assert!(form.poll(&sender));
        let PeerMessage::WatchRequested(request) = receiver.try_recv().unwrap() else {
            panic!("expected watch request")
        };
        assert_eq!(request.source, "test descriptor");
        assert_eq!(request.label, "Pico");
        assert_eq!(request.start_height, Some(42));
    }

    #[test]
    fn failed_export_never_sends_watch_request() {
        let (sender, mut receiver) = tokio::sync::mpsc::unbounded_channel();
        let (tx, rx) = mpsc::channel();
        let mut form = WatchForm::default();
        form.pending = Some(rx);
        tx.send(UsbResult::Descriptor(
            Err(pico_usb::PicoUsbError::DeviceRejected),
            "Pico".into(),
            1,
        ))
        .unwrap();
        assert!(form.poll(&sender));
        assert!(receiver.try_recv().is_err());
        assert!(form.pending.is_none());
    }

    #[test]
    fn pico_export_network_gate() {
        use primitives::network::Network;
        let (sender, mut receiver) = tokio::sync::mpsc::unbounded_channel();
        for network in [None, Some(Network::Mainnet)] {
            let mut form = WatchForm::default();
            form.fields[3] = "/dev/example".into();
            form.key(KeyCode::F(7), &sender, network);
            assert!(form.pending.is_none());
            assert!(form.usb_message.unwrap().0.contains("Select Testnet4"));
        }
        for network in [Network::Testnet4, Network::Signet, Network::Regtest] {
            let mut form = WatchForm::default();
            form.key(KeyCode::F(7), &sender, Some(network));
            assert!(form.pending.is_none());
            assert!(form.usb_message.unwrap().0.contains("USB port"));
        }
        assert!(receiver.try_recv().is_err());
    }
    #[test]
    fn import_renders_network_warnings() {
        use primitives::network::Network;
        use ratatui::{Terminal, backend::TestBackend};
        for (network, expected) in [
            (Network::Signet, "Pico cannot attest the chain"),
            (Network::Regtest, "Pico firmware without regtest mode"),
        ] {
            let state = TuiState {
                network_kind: Some(network),
                ..Default::default()
            };
            let mut form = WatchForm::default();
            let mut terminal = Terminal::new(TestBackend::new(140, 16)).unwrap();
            terminal
                .draw(|frame| form.render(frame, frame.area(), &state))
                .unwrap();
            let buffer = terminal.backend().buffer();
            let text: String = (0..16)
                .flat_map(|y| (0..140).map(move |x| buffer[(x, y)].symbol()))
                .collect();
            assert!(text.contains(expected), "{text}");
        }
    }

    #[test]
    fn short_terminal_reaches_fields_warnings_and_status() {
        use primitives::network::Network;
        use ratatui::{Terminal, backend::TestBackend};
        let network = Some(Network::Regtest);
        let mut state = TuiState {
            network_kind: network,
            ..Default::default()
        };
        let (sender, _) = tokio::sync::mpsc::unbounded_channel();
        let mut form = WatchForm::default();
        let mut terminal = Terminal::new(TestBackend::new(24, 8)).unwrap();
        let screen = |terminal: &Terminal<TestBackend>| -> String {
            let buf = terminal.backend().buffer();
            (0..8)
                .flat_map(|y| (0..24).map(move |x| buf[(x, y)].symbol()))
                .collect()
        };
        terminal.draw(|f| form.render(f, f.area(), &state)).unwrap();
        assert!(screen(&terminal).contains("Pico firmware"));
        for _ in 0..3 {
            form.key(KeyCode::Tab, &sender, network);
            terminal.draw(|f| form.render(f, f.area(), &state)).unwrap();
        }
        assert_eq!(form.field, 3);
        assert!(
            screen(&terminal).contains("Pico USB port"),
            "{}",
            screen(&terminal)
        );
        form.key(KeyCode::Char('x'), &sender, network);
        terminal.draw(|f| form.render(f, f.area(), &state)).unwrap();
        assert!(screen(&terminal).contains('x'));
        form.fields[3].clear();
        form.key(KeyCode::F(7), &sender, network);
        terminal.draw(|f| form.render(f, f.area(), &state)).unwrap();
        assert!(
            screen(&terminal).contains("Enter a USB port"),
            "{}",
            screen(&terminal)
        );
        form.key(KeyCode::Enter, &sender, network);
        terminal.draw(|f| form.render(f, f.area(), &state)).unwrap();
        assert!(
            screen(&terminal).contains("Enter a source"),
            "{}",
            screen(&terminal)
        );
        form.key(KeyCode::F(7), &sender, network);
        terminal.draw(|f| form.render(f, f.area(), &state)).unwrap();
        assert!(screen(&terminal).contains("Enter a USB port"));
        form.usb_message = None;
        state.watch_message = Some((true, "Save failed".into()));
        terminal.draw(|f| form.render(f, f.area(), &state)).unwrap();
        assert!(screen(&terminal).contains("Save failed"));
        state.watch_message = None;
        terminal.draw(|f| form.render(f, f.area(), &state)).unwrap();
        for _ in 0..100 {
            form.key(KeyCode::PageDown, &sender, network);
            terminal.draw(|f| form.render(f, f.area(), &state)).unwrap();
        }
        assert_eq!(form.scroll, form.scroll_limit);
        let (tx, rx) = mpsc::channel();
        form.pending = Some(rx);
        tx.send(UsbResult::Descriptor(
            Err(pico_usb::PicoUsbError::DeviceRejected),
            "Pico".into(),
            1,
        ))
        .unwrap();
        assert!(form.poll(&sender));
        terminal.draw(|f| form.render(f, f.area(), &state)).unwrap();
        assert!(screen(&terminal).contains("Pico rejected"));
        form.usb_message = None;
        terminal.draw(|f| form.render(f, f.area(), &state)).unwrap();
        for _ in 0..100 {
            form.key(KeyCode::PageUp, &sender, network);
            terminal.draw(|f| form.render(f, f.area(), &state)).unwrap();
        }
        assert_eq!(form.scroll, 0);
        assert!(screen(&terminal).contains("Pico firmware"));
    }

    #[test]
    fn cancel_drops_late_approval() {
        let (sender, mut receiver) = tokio::sync::mpsc::unbounded_channel();
        let (tx, rx) = mpsc::channel();
        let cancelled = Arc::new(AtomicBool::new(false));
        let mut form = WatchForm::default();
        form.pending = Some(rx);
        form.cancelled = Some(cancelled.clone());
        form.cancel();
        assert!(cancelled.load(Ordering::Relaxed));
        assert!(
            tx.send(UsbResult::Descriptor(Ok("late".into()), "Pico".into(), 1))
                .is_err()
        );
        assert!(!form.poll(&sender));
        assert!(receiver.try_recv().is_err());
    }
}
