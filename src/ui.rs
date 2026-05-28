use chrono::TimeZone;
use ratatui::{
    Frame,
    layout::{Constraint, Direction, Layout},
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::{Block, Borders, List, ListItem, Paragraph},
};
use std::collections::HashSet;
use tui_input::Input;

pub struct DisplayMessage {
    pub timestamp: Option<i64>,
    pub sender: String,
    pub topic: String,
    pub content: String,
    pub is_system: bool,
}

pub fn render(
    f: &mut Frame,
    messages: &[DisplayMessage],
    input: &Input,
    current_topic: &str,
    joined_topics: &HashSet<String>,
    peers: &[String],
    local_name: &str,
) {
    let size = f.size();

    // Main layout: left sidebar (rooms/peers), right main (chat/input)
    let chunks = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([Constraint::Percentage(20), Constraint::Percentage(80)].as_ref())
        .split(size);

    let left_chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Percentage(50), Constraint::Percentage(50)].as_ref())
        .split(chunks[0]);

    let right_chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Min(3), Constraint::Length(3)].as_ref())
        .split(chunks[1]);

    // 1. Rooms List (top left)
    let mut rooms_list: Vec<_> = joined_topics.iter().collect();
    rooms_list.sort();
    let rooms: Vec<ListItem> = rooms_list
        .into_iter()
        .map(|r| {
            let style = if r == current_topic {
                Style::default()
                    .fg(Color::Yellow)
                    .add_modifier(Modifier::BOLD)
            } else {
                Style::default()
            };
            ListItem::new(Line::from(Span::styled(r.clone(), style)))
        })
        .collect();

    let rooms_widget =
        List::new(rooms).block(Block::default().borders(Borders::ALL).title("Rooms"));
    f.render_widget(rooms_widget, left_chunks[0]);

    // 2. Peers List (bottom left)
    let peers_items: Vec<ListItem> = peers
        .iter()
        .map(|p| ListItem::new(Line::from(p.clone())))
        .collect();
    let peers_widget = List::new(peers_items).block(
        Block::default()
            .borders(Borders::ALL)
            .title(format!("Peers ({})", peers.len())),
    );
    f.render_widget(peers_widget, left_chunks[1]);

    // 3. Messages List (top right)
    let msg_items: Vec<ListItem> = messages
        .iter()
        .map(|m| {
            let ts = if let Some(ms) = m.timestamp {
                let utc = chrono::Utc
                    .timestamp_millis_opt(ms)
                    .single()
                    .unwrap_or_else(chrono::Utc::now);
                let local = utc.with_timezone(&chrono::Local);
                format!("[{}] ", local.format("%H:%M"))
            } else {
                "".to_string()
            };

            if m.is_system {
                ListItem::new(Line::from(vec![
                    Span::styled(ts, Style::default().fg(Color::DarkGray)),
                    Span::styled("[system] ", Style::default().fg(Color::Red)),
                    Span::raw(m.content.clone()),
                ]))
            } else {
                let is_dm = m.topic.starts_with("dm-");
                let sender_color = if m.sender == local_name {
                    Color::Green
                } else {
                    Color::Cyan
                };

                let prefix = if is_dm {
                    format!("[DM: {}] ", m.sender)
                } else {
                    format!("[{}][{}] ", m.sender, m.topic)
                };

                ListItem::new(Line::from(vec![
                    Span::styled(ts, Style::default().fg(Color::DarkGray)),
                    Span::styled(prefix, Style::default().fg(sender_color)),
                    Span::raw(m.content.clone()),
                ]))
            }
        })
        .collect();

    // Scroll to bottom manually (simplistic approach: just slice to what fits)
    let messages_height = right_chunks[0].height.saturating_sub(2) as usize;
    let start_idx = if msg_items.len() > messages_height {
        msg_items.len() - messages_height
    } else {
        0
    };
    let visible_msg_items = msg_items[start_idx..].to_vec();

    let messages_widget = List::new(visible_msg_items).block(
        Block::default()
            .borders(Borders::ALL)
            .title(format!("Chat ({})", current_topic)),
    );
    f.render_widget(messages_widget, right_chunks[0]);

    // 4. Input Box (bottom right)
    let input_widget = Paragraph::new(input.value())
        .style(Style::default().fg(Color::Yellow))
        .block(
            Block::default()
                .borders(Borders::ALL)
                .title("Input (/help)"),
        );
    f.render_widget(input_widget, right_chunks[1]);

    // Make the cursor visible
    f.set_cursor(
        right_chunks[1].x + input.visual_cursor() as u16 + 1,
        right_chunks[1].y + 1,
    );
}
