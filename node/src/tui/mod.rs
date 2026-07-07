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
use std::sync::{Arc, Mutex};
use tokio::sync::mpsc::UnboundedReceiver;

use crate::chain::ChainState;
use crate::events::NodeEvent;

pub struct AppState {
    pub peers: Vec<(String, String)>,
    pub logs: Vec<String>,
    pub txs: Vec<String>,
    pub tx_count: u64,
}

impl AppState {
    pub fn new() -> Self {
        Self {
            peers: Vec::new(),
            logs: Vec::new(),
            txs: Vec::new(),
            tx_count: 0,
        }
    }

    pub fn handle_event(&mut self, event: NodeEvent) {
        match event {
            NodeEvent::LogInfo(msg) | NodeEvent::LogError(msg) | NodeEvent::LogWarn(msg) => {
                self.logs.push(msg);
                if self.logs.len() > 100 {
                    self.logs.remove(0);
                }
            }
            NodeEvent::PeerConnected { idx, addr } => {
                if idx >= self.peers.len() {
                    self.peers.resize(idx + 1, ("".to_string(), "Déconnecté ❌".to_string()));
                }
                self.peers[idx] = (addr, "Connecté 🤝".to_string());
            }
            NodeEvent::PeerDisconnected { idx } => {
                if idx < self.peers.len() {
                    self.peers[idx].1 = "Déconnecté ❌".to_string();
                }
            }
            NodeEvent::PeerStatusUpdate { idx, status } => {
                if idx < self.peers.len() {
                    self.peers[idx].1 = status;
                }
            }
            NodeEvent::NewTransaction(msg) => {
                self.tx_count += 1;
                self.txs.push(msg);
                if self.txs.len() > 100 {
                    self.txs.remove(0);
                }
            }
            NodeEvent::ChainUpdated { .. } => {
                // Handled in drawing using ChainState reference
            }
        }
    }
}

pub async fn run_tui(
    chain_state: Arc<Mutex<ChainState>>,
    mut event_rx: UnboundedReceiver<NodeEvent>,
) -> Result<(), io::Error> {
    enable_raw_mode()?;
    let mut stdout = io::stdout();
    execute!(stdout, EnterAlternateScreen)?;
    let backend = CrosstermBackend::new(stdout);
    let mut terminal = Terminal::new(backend)?;

    let mut state = AppState::new();

    loop {
        // Drain events
        while let Ok(event) = event_rx.try_recv() {
            state.handle_event(event);
        }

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

            let (best_height, best_hash, target_height) = {
                let chain = chain_state.lock().unwrap();
                (chain.best_block_height, chain.best_block_hash, chain.target_height)
            };
            let tx_count = state.tx_count;

            let mut hash_hex = String::with_capacity(64);
            for byte in best_hash.iter().rev() {
                hash_hex.push_str(&format!("{:02x}", byte));
            }

            let chain_text = format!("Hauteur: {} | Cible: {} | Txs Vues: {} | Dernier Hash: {}", best_height, target_height, tx_count, hash_hex);
            let chain_block = Paragraph::new(chain_text)
                .block(Block::default().title(" État de la Chaîne ").borders(Borders::ALL).style(Style::default().fg(Color::Cyan)));
            f.render_widget(chain_block, header_chunks[1]);

            let ratio = if target_height > 0 {
                (best_height as f64 / target_height as f64).min(1.0)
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
            for (addr, status) in &state.peers {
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
