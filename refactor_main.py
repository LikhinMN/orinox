import re

def refactor():
    with open('src/main.rs', 'r') as f:
        content = f.read()

    # 1. Extract the swarm event handler
    swarm_event_start = content.find('match event {\n                    SwarmEvent::ConnectionEstablished')
    swarm_event_end = content.find('                try_flush_pending_messages(&mut swarm, &mut state.pending_messages);')
    
    if swarm_event_start == -1 or swarm_event_end == -1:
        print("Could not find swarm event match block")
        return
        
    swarm_event_code = content[swarm_event_start:swarm_event_end].strip()
    
    # 2. Extract handle_input
    handle_input_start = content.find('fn handle_input(')
    handle_input_end = content.find('\nfn main_')
    if handle_input_end == -1:
        handle_input_end = content.find('\n#[tokio::main]')
        
    if handle_input_start == -1 or handle_input_end == -1:
        print("Could not find handle_input")
        return

    # 3. We will modify the loop in main()
    loop_start = content.find('    loop {\n        tokio::select! {')
    loop_end = content.rfind('}\n') # end of main
    if loop_start == -1:
        print("Could not find loop start")
        return
        
    before_loop = content[:loop_start]
    
    # Remove the standard stdin setup
    stdin_setup = """    let stdin = io::stdin();
    let mut stdin_lines = BufReader::new(stdin).lines();
    let mut stdin_closed = false;
    let mut known_peers = HashSet::new();
    let mut retry_interval = time::interval(Duration::from_millis(500));
    retry_interval.set_missed_tick_behavior(MissedTickBehavior::Delay);
    print_system(&format!(
        "Commands: /name, /peers, /join, /leave, /current, /rooms, /alias, /aliases, /dm, /send, /history, /ban, /unban, /bans, /exit"
    ));
    print_prompt();"""
    
    before_loop = before_loop.replace(stdin_setup, "")
    
    after_loop = """
    state.print_system("Commands: /name, /peers, /join, /leave, /current, /rooms, /alias, /aliases, /dm, /send, /history, /ban, /unban, /bans, /exit");
    
    if let Err(e) = crate::tui_app::run_tui(&mut swarm, &mut state, |text, s, st| {
        match handle_input(text, s, st) {
            InputAction::Exit => false,
            InputAction::Continue => true,
        }
    }).await {
        eprintln!("TUI Error: {}", e);
    }
}
"""
    
    handle_swarm_fn = f"""
pub fn handle_swarm_event(
    event: libp2p::swarm::SwarmEvent<crate::swarm::OrinoxBehaviourEvent>,
    swarm: &mut crate::swarm::OrinoxSwarm,
    state: &mut crate::state::ChatState,
    known_peers: &mut std::collections::HashSet<libp2p::PeerId>,
) {{
    let local_peer_id = state.local_peer_id;
    let chat_topic_hash = state.current_topic.hash();
    let mut hello_published = false;
    let chat_topic = state.current_topic.clone();
    // Reconstruct the hello payload if needed, or pass it in. For simplicity:
    let hello_payload = "".to_string(); 

    {swarm_event_code}
}}
"""

    new_content = before_loop + after_loop + handle_swarm_fn
    
    # Let's replace the print statements inside new_content
    # print_system(&format!(...))
    new_content = re.sub(r'print_system\(&format!\((.*?)\)\);', r'state.print_system(&format!(\1));', new_content, flags=re.DOTALL)
    # print_system(...)
    new_content = re.sub(r'print_system\((.*?)\);', r'state.print_system(\1);', new_content)
    
    # println!("[you -> target]: msg")
    new_content = re.sub(r'println!\("\[you → \{(.*?)\}\]: \{(.*?)\}"\)', r'state.print_message("you", &format!("DM → {}", \1), &\2);', new_content)
    
    # println!("[you][topic]: msg")
    new_content = re.sub(r'println!\("\[you\]\[\{(.*?)\}\]: \{(.*?)\}"\)', r'state.print_message("you", &\1, &\2);', new_content)
    
    # println!("[{sender}][{topic_label}]: {fallback}")
    new_content = re.sub(r'println!\("\[\{(.*?)\}\]\[\{(.*?)\}\]: \{(.*?)\}"\)', r'state.print_message(&\1, &\2, &\3);', new_content)
    
    # println!("{ts}[DM from {}]: {}", ...)
    new_content = re.sub(r'println!\("\{ts\}\[DM from \{(.*?)\}\]: \{(.*?)\}"\)', r'state.print_message(&\1, "DM", &\2);', new_content)
    new_content = re.sub(r'println!\("\[DM from \{(.*?)\}\]: \{(.*?)\}"\)', r'state.print_message(&\1, "DM", &\2);', new_content)
    
    # println!("{ts}[{username}][{topic}]: {message}")
    new_content = re.sub(r'println!\("\{ts\}\[\{(.*?)\}\]\[\{(.*?)\}\]: \{(.*?)\}"\)', r'state.print_message(&\1, &\2, &\3);', new_content)
    
    # Remove print_prompt calls
    new_content = new_content.replace('print_prompt();', '')
    
    with open('src/main.rs', 'w') as f:
        f.write(new_content)
        
    print("Refactored main.rs")

if __name__ == '__main__':
    refactor()
