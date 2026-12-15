use std::{io, time::Duration};

use ratatui::{
    Frame,
    crossterm::event::{self, Event, KeyCode, KeyEventKind},
    layout::{Alignment, Constraint, Layout, Rect},
    style::{Color, Modifier, Style},
    text::{Line, Span, Text},
    widgets::{Block, Borders, Cell, LineGauge, Padding, Paragraph, Row, Table, TableState, Wrap},
};
use time::OffsetDateTime;
use tokio::sync::watch;

use crate::wallet::{ConfirmedActivity, WalletActivity};

const BACKGROUND: Color = Color::Rgb(14, 19, 27);
const SURFACE: Color = Color::Rgb(23, 31, 43);
const SELECTED: Color = Color::Rgb(38, 51, 67);
const BORDER: Color = Color::Rgb(57, 72, 90);
const TEXT: Color = Color::Rgb(236, 241, 248);
const MUTED: Color = Color::Rgb(161, 177, 196);
const GOLD: Color = Color::Rgb(249, 191, 111);
const GREEN: Color = Color::Rgb(121, 227, 181);
const BLUE: Color = Color::Rgb(134, 196, 255);

#[derive(Clone, Default, PartialEq, Eq)]
pub struct TuiState {
    pub network: &'static str,
    pub best_height: u32,
    pub target_height: u32,
    pub tracking: bool,
    pub headers_ready: bool,
    pub scan_started: bool,
    pub scan_from: u32,
    pub scanned_through: Option<u32>,
    pub filters_checked: u32,
    pub verifying_blocks: bool,
    pub filter_peers: usize,
    pub peer_limit: usize,
    pub persistence_issue: bool,
    pub network_error: Option<String>,
    pub balance_sats: Option<u64>,
    pub wallet_tx_count: u64,
    pub activity: Vec<WalletActivity>,
    pub last_received: Option<ConfirmedActivity>,
    pub connected_peers: Vec<(usize, String, String)>,
    pub logs: Vec<String>,
}

impl TuiState {
    fn filters_total(&self) -> u32 {
        self.best_height
            .saturating_sub(self.scan_from.saturating_sub(1))
    }

    fn wallet_is_current(&self) -> bool {
        self.headers_ready
            && self.scan_started
            && (self.filters_total() == 0 || self.scanned_through == Some(self.best_height))
    }

    fn status(&self) -> (&'static str, Color) {
        if self.connected_peers.is_empty() {
            return if self.network_error.is_some() {
                ("Connexion indisponible", GOLD)
            } else if self.headers_ready || self.best_height > 0 {
                ("En attente de connexion", GOLD)
            } else {
                ("Connexion au réseau", BLUE)
            };
        }
        if !self.headers_ready {
            return ("Synchronisation des en-têtes", BLUE);
        }
        if !self.tracking {
            return ("Aucune adresse suivie", MUTED);
        }
        if self.verifying_blocks {
            return ("Vérification des paiements", BLUE);
        }
        if !self.wallet_is_current() {
            return if self.filter_peers == 0 {
                ("En attente d’un pair compatible", GOLD)
            } else {
                ("Analyse des filtres", BLUE)
            };
        }
        if self.filters_total() == 0 {
            return ("En attente du bloc de départ", MUTED);
        }
        ("Portefeuille à jour", GREEN)
    }
}

#[derive(Default, PartialEq, Eq)]
enum View {
    #[default]
    History,
    Transaction(WalletActivity),
    Network,
}

#[derive(Default)]
struct Dashboard {
    view: View,
    selected: usize,
    panel_scroll: u16,
    panel_scroll_limit: u16,
}

impl Dashboard {
    fn handle_key(&mut self, key: KeyCode, state: &TuiState) -> bool {
        match key {
            KeyCode::Char('q' | 'Q') => return false,
            KeyCode::Esc => self.view = View::History,
            KeyCode::Char('n' | 'N') => {
                self.view = if self.view == View::Network {
                    View::History
                } else {
                    View::Network
                };
                self.panel_scroll = 0;
            }
            KeyCode::Up if self.view != View::History => {
                self.panel_scroll = self.panel_scroll.saturating_sub(1);
            }
            KeyCode::Down if self.view != View::History => {
                self.panel_scroll = self
                    .panel_scroll
                    .saturating_add(1)
                    .min(self.panel_scroll_limit);
            }
            KeyCode::Up if self.view == View::History => {
                self.selected = self.selected.saturating_sub(1);
            }
            KeyCode::Down if self.view == View::History => {
                self.selected = (self.selected + 1).min(state.activity.len().saturating_sub(1));
            }
            KeyCode::Enter => {
                if self.view == View::History {
                    if let Some(activity) = state.activity.iter().rev().nth(self.selected) {
                        self.panel_scroll = 0;
                        self.view = View::Transaction(activity.clone());
                    }
                }
            }
            _ => {}
        }
        true
    }

    fn render(&mut self, frame: &mut Frame, state: &TuiState) {
        let area = frame.area();
        frame.render_widget(
            Block::default().style(Style::new().bg(BACKGROUND).fg(TEXT)),
            area,
        );
        let margin = u16::from(area.width >= 45);
        let area = area.inner(ratatui::layout::Margin::new(margin, 0));
        let wide = area.width >= 74;
        let short = area.height < 23;
        let summary_height = if wide {
            5
        } else if short {
            6
        } else {
            10
        };
        let [header, summary, progress, history, footer] = Layout::vertical([
            Constraint::Length(if short { 1 } else { 2 }),
            Constraint::Length(summary_height),
            Constraint::Length(3),
            Constraint::Min(2),
            Constraint::Length(1),
        ])
        .areas(area);

        let network = format!("  ·  {}", state.network);
        frame.render_widget(
            Paragraph::new(Line::from(vec![
                bold("Portefeuille Bitcoin", GOLD),
                styled(network, MUTED),
            ])),
            header,
        );
        render_summary(frame, summary, state, wide, short);
        render_status(frame, progress, state);
        match &self.view {
            View::History => self.render_history(frame, history, state),
            View::Transaction(activity) => {
                let (title, lines) = transaction_details(activity);
                self.panel_scroll_limit =
                    render_details(frame, history, title, lines, self.panel_scroll);
            }
            View::Network => {
                self.panel_scroll_limit = render_details(
                    frame,
                    history,
                    " Réseau et diagnostic ",
                    network_details(state),
                    self.panel_scroll,
                );
            }
        }
        let shortcuts = if self.view != View::History {
            if wide {
                "Échap Retour   ↑↓ Parcourir   N Réseau   Q Quitter"
            } else {
                "Échap Retour   ↑↓   N Réseau   Q Quitter"
            }
        } else if wide {
            "↑↓ Parcourir   Entrée Détails   N Réseau   Q Quitter"
        } else {
            "↑↓   Entrée Détails   N Réseau   Q Quitter"
        };
        frame.render_widget(
            Paragraph::new(shortcuts).style(Style::new().fg(MUTED)),
            footer,
        );
    }

    fn render_history(&self, frame: &mut Frame, area: Rect, state: &TuiState) {
        let title = if state.wallet_tx_count > state.activity.len() as u64 {
            format!(
                " Historique · {} dernières opérations ",
                state.activity.len()
            )
        } else {
            " Historique ".to_string()
        };
        if state.activity.is_empty() {
            let message = if !state.tracking {
                "Ajoutez une adresse avec --address pour suivre vos paiements."
            } else if !state.wallet_is_current() {
                "Les paiements confirmés apparaîtront pendant l’analyse."
            } else {
                "Aucun paiement confirmé sur la période analysée."
            };
            frame.render_widget(
                Paragraph::new(message)
                    .block(panel(title))
                    .style(Style::new().fg(MUTED))
                    .wrap(Wrap { trim: true }),
                area,
            );
            return;
        }

        let show_date = area.width >= 58;
        let widths = if show_date {
            vec![
                Constraint::Fill(1),
                Constraint::Length(12),
                Constraint::Length(18),
            ]
        } else {
            vec![Constraint::Fill(1), Constraint::Length(16)]
        };
        let mut headings = vec![Cell::from("Opération")];
        if show_date {
            headings.push(Cell::from("Date (UTC)"));
        }
        headings.push(right_cell("Montant (BTC)", MUTED));
        let rows = state.activity.iter().rev().map(|activity| match activity {
            WalletActivity::Confirmed(entry) => {
                let net = entry.net_sats();
                let mut cells = vec![Cell::from(activity_label(net))];
                if show_date {
                    cells.push(Cell::from(date(entry.timestamp)));
                }
                cells.push(right_cell(
                    signed_btc(net),
                    if net > 0 { GREEN } else { TEXT },
                ));
                Row::new(cells)
            }
            WalletActivity::Legacy(_) => {
                let mut cells = vec![Cell::from("Transaction enregistrée")];
                if show_date {
                    cells.push(Cell::from("—"));
                }
                cells.push(right_cell("—", MUTED));
                Row::new(cells)
            }
        });
        let table = Table::new(rows, widths)
            .block(panel(title))
            .header(Row::new(headings).style(Style::new().fg(MUTED)))
            .row_highlight_style(Style::new().bg(SELECTED).add_modifier(Modifier::BOLD))
            .highlight_symbol("› ");
        let mut table_state =
            TableState::default().with_selected(self.selected.min(state.activity.len() - 1));
        frame.render_stateful_widget(table, area, &mut table_state);
    }
}

fn render_summary(frame: &mut Frame, area: Rect, state: &TuiState, wide: bool, short: bool) {
    let balance = state.balance_sats.map_or_else(
        || "—".to_string(),
        |sats| format!("{} BTC", btc(sats.into())),
    );
    let balance_note = match (
        state.tracking,
        state.balance_sats,
        state.wallet_is_current(),
    ) {
        (false, _, _) => "Aucune adresse suivie",
        (true, None, _) => "En attente de vérification",
        (true, Some(_), false) => "Solde provisoire · analyse en cours",
        _ => "Fonds confirmés",
    };
    let balance_lines = vec![
        Line::from(bold(balance, TEXT)),
        Line::from(styled(balance_note, MUTED)),
    ];
    let payment_lines = if let Some(entry) = &state.last_received {
        vec![
            Line::from(bold(format!("{} BTC", signed_btc(entry.net_sats())), GREEN)),
            Line::from(styled(
                format!("{}  ·  Bloc {}", date(entry.timestamp), entry.height),
                MUTED,
            )),
        ]
    } else {
        vec![
            Line::from(bold("—", MUTED)),
            Line::from(styled(
                if state
                    .activity
                    .iter()
                    .any(|entry| matches!(entry, WalletActivity::Legacy(_)))
                {
                    "Montant historique indisponible"
                } else {
                    "Aucun paiement reçu identifié"
                },
                MUTED,
            )),
        ]
    };

    if short && !wide {
        let lines = [
            Line::from(styled("SOLDE CONFIRMÉ", MUTED)),
            balance_lines[0].clone(),
            balance_lines[1].clone(),
            Line::from(styled("DERNIER PAIEMENT REÇU", MUTED)),
            payment_lines[0].clone(),
            payment_lines[1].clone(),
        ];
        frame.render_widget(
            Paragraph::new(Text::from(lines.to_vec())).style(Style::new().bg(SURFACE)),
            area,
        );
        return;
    }

    let [balance_area, payment_area] = if wide {
        Layout::horizontal([Constraint::Fill(1), Constraint::Fill(1)])
            .spacing(1)
            .areas(area)
    } else {
        Layout::vertical([Constraint::Length(5), Constraint::Length(5)]).areas(area)
    };
    frame.render_widget(
        Paragraph::new(balance_lines).block(panel(" Solde confirmé ")),
        balance_area,
    );
    frame.render_widget(
        Paragraph::new(payment_lines).block(panel(" Dernier paiement reçu ")),
        payment_area,
    );
}

fn render_status(frame: &mut Frame, area: Rect, state: &TuiState) {
    let (label, color) = state.status();
    let mut caption = vec![bold(format!("● {label}"), color)];
    if area.width >= 55 {
        let count = state.connected_peers.len();
        caption.push(styled(
            format!("  ·  {count} pair{}", if count == 1 { "" } else { "s" }),
            MUTED,
        ));
    }
    let [headline, meter, save] = Layout::vertical([Constraint::Length(1); 3]).areas(area);
    frame.render_widget(Paragraph::new(Line::from(caption)), headline);

    let (done, total, name) = if !state.headers_ready {
        (state.best_height, state.target_height, "En-têtes")
    } else {
        (state.filters_checked, state.filters_total(), "Filtres")
    };
    if total > 0 && (!state.wallet_is_current() || state.tracking) {
        let progress = format!("{name}  {done} / {total}");
        frame.render_widget(
            LineGauge::default()
                .filled_style(Style::new().fg(color))
                .unfilled_style(Style::new().fg(BORDER))
                .ratio((f64::from(done) / f64::from(total)).min(1.0))
                .label(styled(progress, MUTED)),
            meter,
        );
    } else if state.best_height > 0 {
        frame.render_widget(
            Paragraph::new(format!(
                "Dernier en-tête vérifié · bloc {}",
                state.best_height
            ))
            .style(Style::new().fg(MUTED)),
            meter,
        );
    } else if state.network_error.is_some() {
        frame.render_widget(
            Paragraph::new("N pour consulter le diagnostic").style(Style::new().fg(MUTED)),
            meter,
        );
    }

    if state.persistence_issue {
        frame.render_widget(
            Paragraph::new("Sauvegarde indisponible · N pour le diagnostic")
                .style(Style::new().fg(GOLD)),
            save,
        );
    } else if let Some(height) = state.scanned_through {
        frame.render_widget(
            Paragraph::new(format!("Analyse terminée jusqu’au bloc {height}"))
                .style(Style::new().fg(MUTED)),
            save,
        );
    }
}

fn transaction_details(activity: &WalletActivity) -> (&'static str, Vec<Line<'_>>) {
    match activity {
        WalletActivity::Confirmed(entry) => {
            let net = entry.net_sats();
            (
                activity_label(net),
                vec![
                    Line::from(bold(
                        format!("{} BTC", signed_btc(net)),
                        if net > 0 { GREEN } else { TEXT },
                    )),
                    Line::from(styled(
                        format!(
                            "Confirmé · Bloc {} · {} UTC",
                            entry.height,
                            date(entry.timestamp)
                        ),
                        MUTED,
                    )),
                    Line::from(format!(
                        "Crédit au portefeuille : {} BTC",
                        btc(entry.received_sats.into())
                    )),
                    Line::from(format!(
                        "Débit du portefeuille : {} BTC",
                        btc(entry.spent_sats.into())
                    )),
                    Line::from(styled("Identifiant de transaction", MUTED)),
                    Line::from(entry.txid.as_str()),
                ],
            )
        }
        WalletActivity::Legacy(txid) => (
            "Transaction enregistrée",
            vec![
                Line::from(styled(
                    "Ce point de reprise ne contient ni montant ni date.",
                    MUTED,
                )),
                Line::from(styled("Identifiant de transaction", MUTED)),
                Line::from(txid.strip_prefix("TX MATCH: ").unwrap_or(txid)),
            ],
        ),
    }
}

fn network_details(state: &TuiState) -> Vec<Line<'_>> {
    let mut lines = vec![
        Line::from(format!(
            "En-têtes vérifiés : {} · Hauteur annoncée : {}",
            state.best_height,
            if state.target_height == 0 {
                "—".to_string()
            } else {
                state.target_height.to_string()
            }
        )),
        Line::from(format!(
            "Pairs connectés : {} / {} · Compatibles avec les filtres : {}",
            state.connected_peers.len(),
            state.peer_limit,
            state.filter_peers
        )),
    ];
    if let Some(error) = &state.network_error {
        lines.push(Line::from(styled(error, GOLD)));
    }
    for (_, address, status) in &state.connected_peers {
        lines.push(Line::from(styled(format!("{address}  ·  {status}"), MUTED)));
    }
    lines.push(Line::from(bold("Journal récent", TEXT)));
    lines.extend(
        state
            .logs
            .iter()
            .rev()
            .map(|log| Line::from(styled(log, MUTED))),
    );
    lines
}

fn render_details(
    frame: &mut Frame,
    area: Rect,
    title: &str,
    lines: Vec<Line<'_>>,
    scroll: u16,
) -> u16 {
    let border = panel(format!(" {} ", title.trim()));
    let inner = border.inner(area);
    let columns = usize::from(inner.width.max(1));
    let rows: usize = lines
        .iter()
        .map(|line| line.width().max(1).div_ceil(columns))
        .sum();
    let limit = rows.saturating_sub(usize::from(inner.height)) as u16;
    frame.render_widget(
        Paragraph::new(lines)
            .block(border)
            .scroll((scroll.min(limit), 0))
            .wrap(Wrap { trim: false }),
        area,
    );
    limit
}

fn panel(title: impl Into<Line<'static>>) -> Block<'static> {
    Block::default()
        .title(title)
        .borders(Borders::ALL)
        .border_style(Style::new().fg(BORDER))
        .title_style(Style::new().fg(TEXT))
        .style(Style::new().bg(SURFACE).fg(TEXT))
        .padding(Padding::horizontal(1))
}

fn activity_label(net: i128) -> &'static str {
    match net.cmp(&0) {
        std::cmp::Ordering::Greater => "Paiement reçu",
        std::cmp::Ordering::Less => "Sortie nette",
        std::cmp::Ordering::Equal => "Mouvement",
    }
}

fn btc(sats: i128) -> String {
    format!("{},{:08}", sats / 100_000_000, sats % 100_000_000)
}

fn signed_btc(sats: i128) -> String {
    match sats.cmp(&0) {
        std::cmp::Ordering::Greater => format!("+{}", btc(sats)),
        std::cmp::Ordering::Less => format!("−{}", btc(-sats)),
        std::cmp::Ordering::Equal => btc(0),
    }
}

fn date(timestamp: u32) -> String {
    let date = OffsetDateTime::from_unix_timestamp(i64::from(timestamp))
        .expect("block timestamp fits time's supported range");
    format!(
        "{:02}/{:02}/{}",
        date.day(),
        date.month() as u8,
        date.year()
    )
}

fn right_cell(value: impl Into<String>, color: Color) -> Cell<'static> {
    Cell::from(
        Text::from(value.into())
            .alignment(Alignment::Right)
            .style(Style::new().fg(color)),
    )
}

fn styled<'a>(value: impl Into<std::borrow::Cow<'a, str>>, color: Color) -> Span<'a> {
    Span::styled(value, Style::new().fg(color))
}

fn bold<'a>(value: impl Into<std::borrow::Cow<'a, str>>, color: Color) -> Span<'a> {
    Span::styled(value, Style::new().fg(color).add_modifier(Modifier::BOLD))
}

pub async fn run_tui(mut state_rx: watch::Receiver<TuiState>) -> io::Result<()> {
    let mut terminal = ratatui::try_init()?;
    let result = (|| {
        let mut dashboard = Dashboard::default();
        let mut state = state_rx.borrow_and_update().clone();
        let mut redraw = true;
        loop {
            if state_rx.has_changed().unwrap_or(false) {
                state = state_rx.borrow_and_update().clone();
                dashboard.selected = dashboard
                    .selected
                    .min(state.activity.len().saturating_sub(1));
                redraw = true;
            }
            if redraw {
                terminal.draw(|frame| dashboard.render(frame, &state))?;
                redraw = false;
            }
            if event::poll(Duration::from_millis(100))? {
                match event::read()? {
                    Event::Key(key) if key.kind != KeyEventKind::Release => {
                        if !dashboard.handle_key(key.code, &state) {
                            return Ok(());
                        }
                        redraw = true;
                    }
                    Event::Resize(..) => {
                        terminal.clear()?;
                        redraw = true;
                    }
                    _ => {}
                }
            }
        }
    })();
    let restored = ratatui::try_restore();
    result.and(restored)
}
