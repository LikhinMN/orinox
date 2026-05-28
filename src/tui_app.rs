use crossterm::{
    event::{self, Event as CrosstermEvent, EventStream, KeyCode},
    execute,
    terminal::{disable_raw_mode, enable_raw_mode, EnterAlternateScreen, LeaveAlternateScreen},
};
use futures::StreamExt;
use ratatui::{backend::CrosstermBackend, Terminal};
use std::{collections::HashSet, io};
use libp2p::swarm::SwarmEvent;
use tui_input::backend::crossterm::EventHandler;

use crate::swarm::{OrinoxSwarm, OrinoxBehaviourEvent};
use crate::state::{ChatState, PendingMessage};
use crate::ui;
use crate::behaviour::{GOSSIPSUB_TOPIC, MdnsEvent};
use libp2p::gossipsub;

// We will pass in a function pointer for handle_input to avoid circular dependencies if it's in main.
pub async fn run_tui<F>(
    swarm: &mut OrinoxSwarm,
    state: &mut ChatState,
    mut handle_input_fn: F,
) -> Result<(), Box<dyn std::error::Error>>
where
    F: FnMut(&str, &mut OrinoxSwarm, &mut ChatState) -> bool, // returns false if exit
{
    enable_raw_mode()?;
    let mut stdout = io::stdout();
    execute!(stdout, EnterAlternateScreen)?;
    let backend = CrosstermBackend::new(stdout);
    let mut terminal = Terminal::new(backend)?;

    let mut event_stream = EventStream::new();
    let mut input = tui_input::Input::default();
    
    // Timer for pending messages
    let mut retry_interval = tokio::time::interval(std::time::Duration::from_millis(500));
    retry_interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    
    // Local known peers
    let mut known_peers = HashSet::new();

    let mut should_quit = false;

    while !should_quit {
        terminal.draw(|f| {
            let mut peers: Vec<String> = known_peers.iter().map(|p| state.display_name(p)).collect();
            peers.sort();
            ui::render(
                f,
                &state.messages,
                &input,
                &state.current_topic_name,
                &state.joined_topics,
                &peers,
                &state.local_username,
            );
        })?;

        tokio::select! {
            // Handle crossterm events
            crossterm_event = event_stream.next() => {
                if let Some(Ok(event)) = crossterm_event {
                    match event {
                        CrosstermEvent::Key(key) => {
                            if key.code == KeyCode::Enter {
                                let text = input.value().to_string();
                                input.reset();
                                if !text.trim().is_empty() {
                                    if !handle_input_fn(&text, swarm, state) {
                                        should_quit = true;
                                    }
                                }
                            } else if key.code == KeyCode::Esc {
                                should_quit = true;
                            } else {
                                input.handle_event(&CrosstermEvent::Key(key));
                            }
                        }
                        _ => {}
                    }
                }
            }
            
            // Handle swarm events
            event = swarm.select_next_some() => {
                crate::handle_swarm_event(event, swarm, state, &mut known_peers);
            }
            
            // Handle retries
            _ = retry_interval.tick(), if !state.pending_messages.is_empty() => {
                crate::try_flush_pending_messages(swarm, state);
            }
        }
    }

    disable_raw_mode()?;
    execute!(
        terminal.backend_mut(),
        LeaveAlternateScreen
    )?;
    terminal.show_cursor()?;

    Ok(())
}
