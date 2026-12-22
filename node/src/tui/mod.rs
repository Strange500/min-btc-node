mod receive_form;
mod watch_form;

use std::{
    io::{self, Write},
    time::Duration,
};

use ratatui::{
    Frame,
    crossterm::{
        event::{
            self, DisableBracketedPaste, EnableBracketedPaste, Event, KeyCode, KeyEventKind,
            KeyModifiers,
        },
        execute,
    },
    layout::{Alignment, Constraint, Layout, Rect},
    style::{Color, Modifier, Style},
    text::{Line, Span, Text},
    widgets::{Block, Borders, Cell, LineGauge, Padding, Paragraph, Row, Table, TableState, Wrap},
};
use time::OffsetDateTime;
use tokio::sync::{mpsc::UnboundedSender, watch};

use crate::language::Language;
use crate::network::jobs::PeerMessage;
use crate::wallet::{ConfirmedActivity, WalletActivity};
use watch_form::WatchForm;

const BACKGROUND: Color = Color::Rgb(14, 19, 27);
const SURFACE: Color = Color::Rgb(23, 31, 43);
const SELECTED: Color = Color::Rgb(38, 51, 67);
const BORDER: Color = Color::Rgb(57, 72, 90);
const TEXT: Color = Color::Rgb(236, 241, 248);
const MUTED: Color = Color::Rgb(161, 177, 196);
const GOLD: Color = Color::Rgb(249, 191, 111);
const GREEN: Color = Color::Rgb(121, 227, 181);
const BLUE: Color = Color::Rgb(134, 196, 255);

#[derive(Clone, PartialEq, Eq)]
pub struct PaymentNotice {
    pub sequence: u64,
    pub count: usize,
    pub latest: ConfirmedActivity,
}

#[derive(Clone, Default, PartialEq, Eq)]
pub struct TuiState {
    pub language: Language,
    pub network: &'static str,
    pub network_kind: Option<primitives::network::Network>,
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
    pub required_filter_peers: usize,
    pub peer_limit: usize,
    pub persistence_issue: bool,
    pub network_error: Option<String>,
    pub balance_sats: Option<u64>,
    pub wallet_tx_count: u64,
    pub activity: Vec<WalletActivity>,
    pub last_received: Option<ConfirmedActivity>,
    pub connected_peers: Vec<(usize, String, String)>,
    pub logs: Vec<String>,
    pub watched_sources: Vec<String>,
    pub watch_profile: crate::watch_profile::WatchProfile,
    pub watch_message: Option<(bool, String)>,
    pub watch_blocked: bool,
    pub reorg_recovery: bool,
    pub payment_notice: Option<PaymentNotice>,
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
        let lang = self.language;
        if self.connected_peers.is_empty() {
            return if self.network_error.is_some() {
                (
                    lang.text("Connection unavailable", "Connexion indisponible"),
                    GOLD,
                )
            } else if self.headers_ready || self.best_height > 0 {
                (
                    lang.text("Waiting for a connection", "En attente de connexion"),
                    GOLD,
                )
            } else {
                (
                    lang.text("Connecting to the network", "Connexion au réseau"),
                    BLUE,
                )
            };
        }
        if !self.headers_ready {
            return (
                lang.text("Syncing block headers", "Synchronisation des en-têtes"),
                BLUE,
            );
        }
        if !self.tracking {
            return (
                lang.text("No addresses tracked", "Aucune adresse suivie"),
                MUTED,
            );
        }
        if self.watch_blocked {
            return (
                lang.text(
                    "Scan paused · could not save discovery",
                    "Analyse suspendue · sauvegarde impossible",
                ),
                GOLD,
            );
        }
        if self.reorg_recovery && !self.wallet_is_current() {
            return (
                lang.text(
                    "Recovering after a chain reorganization",
                    "Reprise après réorganisation de la chaîne",
                ),
                GOLD,
            );
        }
        if self.verifying_blocks {
            return (
                lang.text("Verifying payments", "Vérification des paiements"),
                BLUE,
            );
        }
        if !self.wallet_is_current() {
            return if self.filter_peers < self.required_filter_peers {
                (
                    lang.text(
                        "Waiting for independent filter peers",
                        "En attente de pairs de filtres indépendants",
                    ),
                    GOLD,
                )
            } else {
                (
                    lang.text("Scanning compact filters", "Analyse des filtres"),
                    BLUE,
                )
            };
        }
        if self.filters_total() == 0 {
            return (
                lang.text(
                    "Waiting for the starting block",
                    "En attente du bloc de départ",
                ),
                MUTED,
            );
        }
        (lang.text("Wallet up to date", "Portefeuille à jour"), GREEN)
    }
}

#[derive(Default, PartialEq, Eq)]
enum View {
    #[default]
    History,
    Transaction(WalletActivity),
    Network,
    Watch,
    Receive,
}

#[derive(Default)]
struct Dashboard {
    view: View,
    selected: usize,
    panel_scroll: u16,
    panel_scroll_limit: u16,
    watch_form: WatchForm,
    receive_form: receive_form::ReceiveForm,
}

impl Dashboard {
    fn handle_key(
        &mut self,
        key: KeyCode,
        state: &TuiState,
        sender: &UnboundedSender<PeerMessage>,
    ) -> bool {
        if self.view == View::Watch && key != KeyCode::Esc {
            self.watch_form.key(key, sender, state.network_kind);
            return true;
        }
        if self.view == View::Receive && key != KeyCode::Esc {
            self.receive_form.key(key, state);
            return true;
        }
        match key {
            KeyCode::Char('q' | 'Q') => return false,
            KeyCode::Esc => {
                if self.view == View::Watch {
                    self.watch_form.cancel();
                }
                self.view = View::History;
            }
            KeyCode::Char('a' | 'A') => self.view = View::Watch,
            KeyCode::Char('r' | 'R') => {
                self.receive_form.reset_scroll();
                self.view = View::Receive;
            }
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
        let lang = state.language;
        let area = frame.area();
        frame.render_widget(
            Block::default().style(Style::new().bg(BACKGROUND).fg(TEXT)),
            area,
        );
        let margin = u16::from(area.width >= 45);
        let area = area.inner(ratatui::layout::Margin::new(margin, 0));
        let wide = area.width >= 74;
        let short = area.height < 23;
        let summary_height = if matches!(self.view, View::Watch | View::Receive) {
            0
        } else if wide {
            5
        } else if short {
            6
        } else {
            10
        };
        let [header, summary, progress, history, footer] = Layout::vertical([
            Constraint::Length(if short { 1 } else { 2 }),
            Constraint::Length(summary_height),
            Constraint::Length(if matches!(self.view, View::Watch | View::Receive) {
                0
            } else {
                4
            }),
            Constraint::Min(2),
            Constraint::Length(1),
        ])
        .areas(area);

        let network = format!("  ·  {}", state.network);
        frame.render_widget(
            Paragraph::new(Line::from(vec![
                bold(lang.text("Bitcoin Wallet", "Portefeuille Bitcoin"), GOLD),
                styled(network, MUTED),
            ])),
            header,
        );
        if !matches!(self.view, View::Watch | View::Receive) {
            render_summary(frame, summary, state, wide, short);
            render_status(frame, progress, state);
        }
        match &self.view {
            View::Watch => self.watch_form.render(frame, history, state),
            View::Receive => self.receive_form.render(frame, history, state),
            View::History => self.render_history(frame, history, state),
            View::Transaction(activity) => {
                let (title, lines) = transaction_details(activity, state);
                self.panel_scroll_limit =
                    render_details(frame, history, title, lines, self.panel_scroll);
            }
            View::Network => {
                self.panel_scroll_limit = render_details(
                    frame,
                    history,
                    lang.text(" Network diagnostics ", " Réseau et diagnostic "),
                    network_details(state),
                    self.panel_scroll,
                );
            }
        }
        let shortcuts = match self.view {
            View::Receive => lang.text(
                "Tab Source  0-9 Index  Backspace  ↑↓ Scroll  C Copy  Esc Back",
                "Tab Source  0-9 Index  Retour arrière  ↑↓ Défiler  C Copier  Échap",
            ),
            View::Watch => lang.text(
                "F7 Pico PgUp/Dn Scroll  Tab Field  Enter Save  F5 Ports  F6 Select  Esc Back",
                "F7 Pico PgPr/Sv Défiler  Tab Champ  Entrée Sauver  F5 Ports  F6 Choisir  Échap",
            ),
            View::History if wide => lang.text(
                "↑↓ Browse   Enter Details   A Watch   R Receive   N Network   Q Quit",
                "↑↓ Parcourir   Entrée Détails   A Suivi   R Recevoir   N Réseau   Q Quitter",
            ),
            View::History => lang.text(
                "↑↓ Enter   A Watch   R Receive   N Net   Q Quit",
                "↑↓ Entrée   A Suivi   R Recevoir   N Réseau   Q Quit",
            ),
            _ if wide => lang.text(
                "Esc Back   ↑↓ Scroll   A Watch   N Network   Q Quit",
                "Échap Retour   ↑↓ Parcourir   A Suivi   N Réseau   Q Quitter",
            ),
            _ => lang.text(
                "Esc Back   ↑↓   A Watch   N Net   Q Quit",
                "Échap   ↑↓   A Suivi   N Réseau   Q Quit",
            ),
        };
        frame.render_widget(
            Paragraph::new(shortcuts).style(Style::new().fg(MUTED)),
            footer,
        );
    }

    fn render_history(&self, frame: &mut Frame, area: Rect, state: &TuiState) {
        let lang = state.language;
        let title = if state.wallet_tx_count > state.activity.len() as u64 {
            let count = state.activity.len();
            match lang {
                Language::En => format!(" History · last {count} transactions "),
                Language::Fr => format!(" Historique · {count} dernières opérations "),
            }
        } else {
            lang.text(" History ", " Historique ").to_string()
        };
        if state.activity.is_empty() {
            let message = if !state.tracking {
                lang.text(
                    "Press A to add an address or paste a Bitcoin URI.",
                    "Appuie sur A pour ajouter une adresse ou coller une URI Bitcoin.",
                )
            } else if !state.wallet_is_current() {
                lang.text(
                    "Confirmed payments will appear during the scan.",
                    "Les paiements confirmés apparaîtront pendant l’analyse.",
                )
            } else {
                lang.text(
                    "No confirmed payments in the scanned range.",
                    "Aucun paiement confirmé sur la période analysée.",
                )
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
        let mut headings = vec![Cell::from(lang.text("Activity", "Opération"))];
        if show_date {
            headings.push(Cell::from("Date (UTC)"));
        }
        headings.push(right_cell(
            lang.text("Amount (BTC)", "Montant (BTC)"),
            MUTED,
        ));
        let rows = state.activity.iter().rev().map(|activity| match activity {
            WalletActivity::Confirmed(entry) => {
                let net = entry.net_sats();
                let mut cells = vec![Cell::from(activity_label(net, lang))];
                if show_date {
                    cells.push(Cell::from(date(entry.timestamp, lang)));
                }
                cells.push(right_cell(
                    signed_btc(net, lang),
                    if net > 0 { GREEN } else { TEXT },
                ));
                Row::new(cells)
            }
            WalletActivity::Legacy(_) => {
                let mut cells = vec![Cell::from(
                    lang.text("Recorded transaction", "Transaction enregistrée"),
                )];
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
    let lang = state.language;
    let balance = state.balance_sats.map_or_else(
        || "—".to_string(),
        |sats| format!("{} BTC", btc(sats.into(), lang)),
    );
    let balance_note = match (
        state.tracking,
        state.balance_sats,
        state.wallet_is_current(),
    ) {
        (false, _, _) => lang.text("No addresses tracked", "Aucune adresse suivie"),
        (true, None, _) => lang.text("Waiting for verification", "En attente de vérification"),
        (true, Some(_), false) => lang.text(
            "Partial balance · scan in progress",
            "Solde provisoire · analyse en cours",
        ),
        _ => lang.text("Confirmed funds", "Fonds confirmés"),
    };
    let balance_lines = vec![
        Line::from(bold(balance, TEXT)),
        Line::from(styled(balance_note, MUTED)),
    ];
    let payment_lines = if let Some(entry) = &state.last_received {
        vec![
            Line::from(bold(
                format!("{} BTC", signed_btc(entry.net_sats(), lang)),
                GREEN,
            )),
            Line::from(styled(
                format!(
                    "{}  ·  {} {}",
                    date(entry.timestamp, lang),
                    lang.text("Block", "Bloc"),
                    entry.height
                ),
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
                    lang.text(
                        "Historical amount unavailable",
                        "Montant historique indisponible",
                    )
                } else {
                    lang.text(
                        "No incoming payments found",
                        "Aucun paiement reçu identifié",
                    )
                },
                MUTED,
            )),
        ]
    };

    if short && !wide {
        let lines = [
            Line::from(styled(
                lang.text("CONFIRMED BALANCE", "SOLDE CONFIRMÉ"),
                MUTED,
            )),
            balance_lines[0].clone(),
            balance_lines[1].clone(),
            Line::from(styled(
                lang.text("LATEST PAYMENT RECEIVED", "DERNIER PAIEMENT REÇU"),
                MUTED,
            )),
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
        Paragraph::new(balance_lines)
            .block(panel(lang.text(" Confirmed balance ", " Solde confirmé "))),
        balance_area,
    );
    frame.render_widget(
        Paragraph::new(payment_lines).block(panel(
            lang.text(" Latest payment received ", " Dernier paiement reçu "),
        )),
        payment_area,
    );
}

fn render_status(frame: &mut Frame, area: Rect, state: &TuiState) {
    let lang = state.language;
    let (label, color) = state.status();
    let mut caption = vec![bold(format!("● {label}"), color)];
    if area.width >= 55 {
        let count = state.connected_peers.len();
        caption.push(styled(
            format!(
                "  ·  {count} {}",
                if count == 1 {
                    lang.text("peer", "pair")
                } else {
                    lang.text("peers", "pairs")
                }
            ),
            MUTED,
        ));
    }
    let [headline, meter, save, notice] = Layout::vertical([Constraint::Length(1); 4]).areas(area);
    frame.render_widget(Paragraph::new(Line::from(caption)), headline);

    let (done, total, name) = if !state.headers_ready {
        (
            state.best_height,
            state.target_height,
            lang.text("Headers", "En-têtes"),
        )
    } else {
        (
            state.filters_checked,
            state.filters_total(),
            lang.text("Filters", "Filtres"),
        )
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
                "{} {}",
                lang.text(
                    "Last verified header · block",
                    "Dernier en-tête vérifié · bloc"
                ),
                state.best_height
            ))
            .style(Style::new().fg(MUTED)),
            meter,
        );
    } else if state.network_error.is_some() {
        frame.render_widget(
            Paragraph::new(lang.text(
                "Press N for network diagnostics",
                "N pour consulter le diagnostic",
            ))
            .style(Style::new().fg(MUTED)),
            meter,
        );
    }

    if state.persistence_issue {
        frame.render_widget(
            Paragraph::new(lang.text(
                "Saving unavailable · press N for diagnostics",
                "Sauvegarde indisponible · N pour le diagnostic",
            ))
            .style(Style::new().fg(GOLD)),
            save,
        );
    } else if let Some(height) = state.scanned_through {
        frame.render_widget(
            Paragraph::new(format!(
                "{} {height}",
                lang.text(
                    "Scan complete through block",
                    "Analyse terminée jusqu’au bloc"
                )
            ))
            .style(Style::new().fg(MUTED)),
            save,
        );
    }
    if let Some(payment) = &state.payment_notice {
        let amount = signed_btc(payment.latest.net_sats(), lang);
        let message = if payment.count == 1 {
            format!(
                "{} · {amount} BTC",
                lang.text("Payment confirmed", "Paiement confirmé")
            )
        } else {
            format!(
                "{} {} · {} {amount} BTC",
                payment.count,
                lang.text("payments confirmed", "paiements confirmés"),
                lang.text("latest", "dernier")
            )
        };
        frame.render_widget(Paragraph::new(bold(message, GREEN)), notice);
    }
}

fn transaction_details<'a>(
    activity: &'a WalletActivity,
    state: &TuiState,
) -> (&'static str, Vec<Line<'a>>) {
    let lang = state.language;
    match activity {
        WalletActivity::Confirmed(entry) => {
            let net = entry.net_sats();
            let confirmations = state.best_height.saturating_sub(entry.height) + 1;
            let unit = if confirmations == 1 {
                "confirmation"
            } else {
                "confirmations"
            };
            (
                activity_label(net, lang),
                vec![
                    Line::from(bold(
                        format!("{} BTC", signed_btc(net, lang)),
                        if net > 0 { GREEN } else { TEXT },
                    )),
                    Line::from(styled(
                        format!(
                            "{} {} · {} UTC",
                            lang.text("Confirmed · Block", "Confirmé · Bloc"),
                            entry.height,
                            date(entry.timestamp, lang)
                        ),
                        MUTED,
                    )),
                    Line::from(styled(format!("{confirmations} {unit}"), GREEN)),
                    Line::from(format!(
                        "{} {} BTC",
                        lang.text("Wallet credit", "Crédit au portefeuille"),
                        btc(entry.received_sats.into(), lang)
                    )),
                    Line::from(format!(
                        "{} {} BTC",
                        lang.text("Wallet debit", "Débit du portefeuille"),
                        btc(entry.spent_sats.into(), lang)
                    )),
                    Line::from(styled(
                        lang.text("Transaction ID", "Identifiant de transaction"),
                        MUTED,
                    )),
                    Line::from(entry.txid.as_str()),
                ],
            )
        }
        WalletActivity::Legacy(txid) => (
            lang.text("Recorded transaction", "Transaction enregistrée"),
            vec![
                Line::from(styled(
                    lang.text(
                        "This checkpoint has no amount or date for this transaction.",
                        "Ce point de reprise ne contient ni montant ni date.",
                    ),
                    MUTED,
                )),
                Line::from(styled(
                    lang.text("Transaction ID", "Identifiant de transaction"),
                    MUTED,
                )),
                Line::from(txid.strip_prefix("TX MATCH: ").unwrap_or(txid)),
            ],
        ),
    }
}

fn network_details(state: &TuiState) -> Vec<Line<'_>> {
    let lang = state.language;
    let mut lines = vec![
        Line::from(format!(
            "{} {} · {} {}",
            lang.text("Verified headers", "En-têtes vérifiés"),
            state.best_height,
            lang.text("Advertised height", "Hauteur annoncée"),
            if state.target_height == 0 {
                "—".to_string()
            } else {
                state.target_height.to_string()
            }
        )),
        Line::from(format!(
            "{} {} / {} · {} {}",
            lang.text("Connected peers", "Pairs connectés"),
            state.connected_peers.len(),
            state.peer_limit,
            lang.text("Compact filter peers", "Pairs compatibles avec les filtres"),
            state.filter_peers
        )),
    ];
    if let Some(error) = &state.network_error {
        lines.push(Line::from(styled(error, GOLD)));
    }
    for (_, address, status) in &state.connected_peers {
        lines.push(Line::from(styled(format!("{address}  ·  {status}"), MUTED)));
    }
    lines.push(Line::from(bold(
        lang.text("Recent log", "Journal récent"),
        TEXT,
    )));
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

fn activity_label(net: i128, lang: Language) -> &'static str {
    match net.cmp(&0) {
        std::cmp::Ordering::Greater => lang.text("Payment received", "Paiement reçu"),
        std::cmp::Ordering::Less => lang.text("Net outgoing", "Sortie nette"),
        std::cmp::Ordering::Equal => lang.text("Movement", "Mouvement"),
    }
}

fn btc(sats: i128, lang: Language) -> String {
    let separator = lang.text(".", ",");
    format!("{}{separator}{:08}", sats / 100_000_000, sats % 100_000_000)
}

fn signed_btc(sats: i128, lang: Language) -> String {
    match sats.cmp(&0) {
        std::cmp::Ordering::Greater => format!("+{}", btc(sats, lang)),
        std::cmp::Ordering::Less => format!("−{}", btc(-sats, lang)),
        std::cmp::Ordering::Equal => btc(0, lang),
    }
}

fn date(timestamp: u32, lang: Language) -> String {
    let date = OffsetDateTime::from_unix_timestamp(i64::from(timestamp))
        .expect("block timestamp fits time's supported range");
    match lang {
        Language::En => format!(
            "{:04}-{:02}-{:02}",
            date.year(),
            date.month() as u8,
            date.day()
        ),
        Language::Fr => format!(
            "{:02}/{:02}/{:04}",
            date.day(),
            date.month() as u8,
            date.year()
        ),
    }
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

pub async fn run_tui(
    mut state_rx: watch::Receiver<TuiState>,
    sender: UnboundedSender<PeerMessage>,
    bell: bool,
) -> io::Result<()> {
    let mut terminal = ratatui::try_init()?;
    let result = (|| {
        execute!(io::stdout(), EnableBracketedPaste)?;
        let mut seen_notice = 0;
        let mut dashboard = Dashboard::default();
        let mut state = state_rx.borrow_and_update().clone();
        let mut redraw = true;
        loop {
            if dashboard.watch_form.poll(&sender) {
                redraw = true;
            }
            if dashboard.receive_form.poll() {
                redraw = true;
            }
            if state_rx.has_changed().unwrap_or(false) {
                state = state_rx.borrow_and_update().clone();
                if matches!(&dashboard.view, View::Transaction(activity) if !state.activity.contains(activity))
                {
                    dashboard.view = View::History;
                }
                if let Some(notice) = &state.payment_notice {
                    if notice.sequence > seen_notice {
                        seen_notice = notice.sequence;
                        if bell {
                            let mut stdout = io::stdout().lock();
                            stdout.write_all(b"\x07")?;
                            stdout.flush()?;
                        }
                    }
                }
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
                        if key.modifiers.contains(KeyModifiers::CONTROL)
                            && key.code == KeyCode::Char('c')
                        {
                            return Ok(());
                        }
                        if !dashboard.handle_key(key.code, &state, &sender) {
                            return Ok(());
                        }
                        redraw = true;
                    }
                    Event::Paste(value) if dashboard.view == View::Watch => {
                        dashboard.watch_form.insert(value.trim());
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
    let paste_disabled = execute!(io::stdout(), DisableBracketedPaste);
    let restored = ratatui::try_restore();
    result.and(paste_disabled).and(restored)
}
