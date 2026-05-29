use crossterm::{
    event::{Event as CrosstermEvent, EventStream, KeyCode},
    execute,
    terminal::{EnterAlternateScreen, LeaveAlternateScreen, disable_raw_mode, enable_raw_mode},
};
use futures::StreamExt;
use libp2p::swarm::SwarmEvent;
use ratatui::{Terminal, backend::CrosstermBackend};
use std::{collections::HashSet, io};
use tui_input::backend::crossterm::EventHandler;

use crate::behaviour::OrinoxBehaviourEvent;
use crate::state::ChatState;
use crate::swarm::OrinoxSwarm;
use crate::ui;

// We will pass in a function pointer for handle_input to avoid circular dependencies if it's in main.
pub async fn run_tui<F, G, H>(
    swarm: &mut OrinoxSwarm,
    state: &mut ChatState,
    mut handle_input_fn: F,
    mut handle_swarm_event_fn: G,
    mut try_flush_pending_messages_fn: H,
) -> Result<(), Box<dyn std::error::Error>>
where
    F: FnMut(&str, &mut OrinoxSwarm, &mut ChatState) -> bool,
    G: FnMut(
        SwarmEvent<OrinoxBehaviourEvent>,
        &mut OrinoxSwarm,
        &mut ChatState,
        &mut HashSet<libp2p::PeerId>,
    ),
    H: FnMut(&mut OrinoxSwarm, &mut ChatState),
{
    enable_raw_mode()?;
    let mut stdout = io::stdout();
    execute!(stdout, EnterAlternateScreen)?;
    let backend = CrosstermBackend::new(stdout);
    let mut terminal = Terminal::new(backend)?;

    let mut event_stream = EventStream::new();
    let mut input = tui_input::Input::default();
    let mut in_progress_input = String::new();

    // Timer for pending messages
    let mut retry_interval = tokio::time::interval(std::time::Duration::from_millis(500));
    retry_interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);

    // Local known peers
    let mut known_peers = HashSet::new();

    let mut should_quit = false;

    while !should_quit {
        terminal.draw(|f| {
            let mut peers: Vec<String> =
                known_peers.iter().map(|p| state.display_name(p)).collect();
            peers.sort();
            ui::render(
                f,
                &state.messages,
                &input,
                &state.current_topic_name,
                &state.joined_topics,
                &peers,
                &state.local_username,
                state.scroll_offset,
            );
        })?;

        tokio::select! {
            // Handle crossterm events
            crossterm_event = event_stream.next() => {
                if let Some(Ok(event)) = crossterm_event {
                    match event {
                        CrosstermEvent::Key(key) => {
                            match key.code {
                                KeyCode::Enter => {
                                    let text = input.value().to_string();
                                    input.reset();
                                    state.scroll_offset = 0;
                                    state.history_index = None;
                                    in_progress_input.clear();
                                    if !text.trim().is_empty() {
                                        // Save to input history (prevent consecutive duplicates)
                                        if state.input_history.is_empty() || state.input_history.last() != Some(&text) {
                                            state.input_history.push(text.clone());
                                        }
                                        if !handle_input_fn(&text, swarm, state) {
                                            should_quit = true;
                                        }
                                    }
                                }
                                KeyCode::Esc => {
                                    should_quit = true;
                                }
                                KeyCode::PageUp => {
                                    state.scroll_offset = state.scroll_offset.saturating_add(5);
                                }
                                KeyCode::PageDown => {
                                    state.scroll_offset = state.scroll_offset.saturating_sub(5);
                                }
                                KeyCode::Up => {
                                    if !state.input_history.is_empty() {
                                        match state.history_index {
                                            None => {
                                                in_progress_input = input.value().to_string();
                                                let new_idx = state.input_history.len() - 1;
                                                state.history_index = Some(new_idx);
                                                input = tui_input::Input::new(state.input_history[new_idx].clone());
                                            }
                                            Some(idx) => {
                                                if idx > 0 {
                                                    let new_idx = idx - 1;
                                                    state.history_index = Some(new_idx);
                                                    input = tui_input::Input::new(state.input_history[new_idx].clone());
                                                }
                                            }
                                        }
                                    }
                                }
                                KeyCode::Down => {
                                    if let Some(idx) = state.history_index {
                                        if idx < state.input_history.len() - 1 {
                                            let new_idx = idx + 1;
                                            state.history_index = Some(new_idx);
                                            input = tui_input::Input::new(state.input_history[new_idx].clone());
                                        } else {
                                            state.history_index = None;
                                            input = tui_input::Input::new(in_progress_input.clone());
                                        }
                                    }
                                }
                                _ => {
                                    input.handle_event(&CrosstermEvent::Key(key));
                                }
                            }
                        }
                        _ => {}
                    }
                }
            }

            // Handle swarm events
            event = swarm.select_next_some() => {
                handle_swarm_event_fn(event, swarm, state, &mut known_peers);
            }

            // Handle retries
            _ = retry_interval.tick(), if !state.pending_messages.is_empty() => {
                try_flush_pending_messages_fn(swarm, state);
            }
        }
    }

    disable_raw_mode()?;
    execute!(terminal.backend_mut(), LeaveAlternateScreen)?;
    terminal.show_cursor()?;

    Ok(())
}
