use ratatui::{
    backend::CrosstermBackend,
    crossterm::{
        event::{self, Event as CrosstermEvent, KeyCode},
        execute,
        terminal::{disable_raw_mode, enable_raw_mode, EnterAlternateScreen, LeaveAlternateScreen},
    },
    layout::{Constraint, Direction, Layout},
    style::{Color, Style},
    widgets::{Block, Borders, Gauge, List, ListItem, Paragraph},
    Terminal,
};
use std::{io, time::Duration};
use tokio::sync::watch;

#[derive(Clone, Default)]
pub struct TuiState {
    pub best_height: u32,
    pub target_height: u32,
    pub best_hash: [u8; 32],
    pub tx_count: u64,
    pub connected_peers: Vec<(usize, String, String)>,
    pub logs: Vec<String>,
    pub txs: Vec<String>,
    pub utxos: Vec<Utxo>,
}

#[derive(Clone)]
pub struct Utxo {
    pub txid: [u8; 32],
    pub index: u32,
    pub value: u64,
}

pub async fn run_tui(mut state_rx: watch::Receiver<TuiState>) -> Result<(), io::Error> {
    enable_raw_mode()?;
    let mut stdout = io::stdout();
    execute!(stdout, EnterAlternateScreen)?;
    let backend = CrosstermBackend::new(stdout);
    let mut terminal = Terminal::new(backend)?;

    loop {
        // We only wait for a state change OR keyboard input polling timeout
        let state = state_rx.borrow_and_update().clone();

        terminal.draw(|f| {
            let chunks = Layout::default()
                .direction(Direction::Vertical)
                .margin(1)
                .constraints([
                    Constraint::Length(3),      // Header row
                    Constraint::Length(3),      // Gauge
                    Constraint::Length(7),      // Peers
                    Constraint::Percentage(50), // Txs
                    Constraint::Percentage(50), // Logs
                ].as_ref())
                .split(f.area());

            let header_chunks = Layout::default()
                .direction(Direction::Horizontal)
                .constraints([Constraint::Percentage(20), Constraint::Percentage(80)])
                .split(chunks[0]);

            let logo = Paragraph::new(" ₿ MINI-NODE")
                .block(Block::default().borders(Borders::ALL).style(Style::default().fg(Color::LightYellow)));
            f.render_widget(logo, header_chunks[0]);

            let mut hash_hex = String::with_capacity(64);
            for byte in state.best_hash.iter().rev() {
                hash_hex.push_str(&format!("{:02x}", byte));
            }

            let total_satoshis: u64 = state.utxos.iter().map(|u| u.value).sum();
            let btc_balance = total_satoshis as f64 / 100_000_000.0;

            let chain_text = format!("Hauteur: {} | Cible: {} | Solde: {:.8} BTC ({} UTXOs) | Txs: {}", 
                state.best_height, state.target_height, btc_balance, state.utxos.len(), state.tx_count);
            let chain_block = Paragraph::new(chain_text)
                .block(Block::default().title(" État de la Chaîne & Portefeuille ").borders(Borders::ALL).style(Style::default().fg(Color::Cyan)));
            f.render_widget(chain_block, header_chunks[1]);

            let ratio = if state.target_height > 0 {
                (state.best_height as f64 / state.target_height as f64).min(1.0)
            } else {
                0.0
            };
            let gauge = Gauge::default()
                .block(Block::default().title(" Synchronisation ").borders(Borders::ALL))
                .gauge_style(Style::default().fg(Color::Green))
                .ratio(ratio)
                .label(format!("{:.2}%", ratio * 100.0));
            f.render_widget(gauge, chunks[1]);

            let mut peer_items = Vec::new();
            for (_, addr, status) in &state.connected_peers {
                if !addr.is_empty() {
                    peer_items.push(ListItem::new(format!("{:20} | {}", addr, status)));
                }
            }
            let peers_list = List::new(peer_items)
                .block(Block::default().title(" Pairs Connectés ").borders(Borders::ALL).style(Style::default().fg(Color::Cyan)));
            f.render_widget(peers_list, chunks[2]);

            let mut tx_items = Vec::new();
            for tx in state.txs.iter().rev() {
                tx_items.push(ListItem::new(tx.clone()));
                tx_items.push(ListItem::new("─".repeat(40))); // Separator
            }
            let txs_list = List::new(tx_items)
                .block(Block::default().title(" Transactions Live ").borders(Borders::ALL).style(Style::default().fg(Color::Magenta)));
            f.render_widget(txs_list, chunks[3]);

            let mut log_items = Vec::new();
            for log in state.logs.iter().rev() {
                log_items.push(ListItem::new(log.clone()));
            }
            let logs_list = List::new(log_items)
                .block(Block::default().title(" Logs Réseau ").borders(Borders::ALL).style(Style::default().fg(Color::DarkGray)));
            f.render_widget(logs_list, chunks[4]);
        })?;

        if event::poll(Duration::from_millis(100))? {
            if let CrosstermEvent::Key(key) = event::read()? {
                if key.code == KeyCode::Char('q') {
                    break;
                }
            }
        }
    }

    disable_raw_mode()?;
    execute!(terminal.backend_mut(), LeaveAlternateScreen)?;
    terminal.show_cursor()?;

    Ok(())
}
