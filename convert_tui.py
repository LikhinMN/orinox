import re
import os

def refactor():
    with open('src/main.rs', 'r') as f:
        content = f.read()

    # We will modify the loop in main()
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
    
    # 1. Extract the swarm event handler
    swarm_event_start = content.find('match event {\n                    SwarmEvent::ConnectionEstablished')
    swarm_event_end = content.find('                try_flush_pending_messages(&mut swarm, &mut state.pending_messages);')
    
    swarm_event_code = content[swarm_event_start:swarm_event_end].strip()
    # Replace continue with return in swarm event code
    swarm_event_code = swarm_event_code.replace('continue;', 'return;')
    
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
    let hello_payload = "".to_string(); 

    {swarm_event_code}
}}
"""

    new_content = before_loop + after_loop + handle_swarm_fn
    
    # FIX: `print_system` and `state.print_system` issues.
    # To avoid double replacement, we only replace exactly `print_system(`.
    # wait, there's `fn print_system` definition!
    # Let's remove `fn print_system`
    print_sys_def = """fn print_system(msg: &str) {
    println!("[system] {msg}");
}"""
    new_content = new_content.replace(print_sys_def, "")
    print_prompt_def = """fn print_prompt() {
    print!("> ");
    let _ = io::stdout().flush();
}"""
    new_content = new_content.replace(print_prompt_def, "")
    
    # Replace calls in `handle_input` and everywhere else
    # We want to replace `print_system(...)` with `state.print_system(...)`
    # But only if it doesn't already have `state.`
    new_content = re.sub(r'(?<!state\.)print_system\(&format!\((.*?)\)\);', r'state.print_system(&format!(\1));', new_content, flags=re.DOTALL)
    new_content = re.sub(r'(?<!state\.)print_system\((.*?)\);', r'state.print_system(\1);', new_content)
    
    # Replace println! and eprintln!
    # [you -> target]: msg
    new_content = re.sub(r'println!\("\[you → \{(.*?)\}\]: \{(.*?)\}"\)', r'state.print_message("you", &format!("DM → {}", \1), &\2);', new_content)
    
    # [you][topic]: msg
    new_content = re.sub(r'println!\("\[you\]\[\{(.*?)\}\]: \{(.*?)\}"\)', r'state.print_message("you", &\1, &\2);', new_content)
    
    # println!("[{sender}][{topic_label}]: {fallback}")
    new_content = re.sub(r'println!\("\[\{(.*?)\}\]\[\{(.*?)\}\]: \{(.*?)\}"\)', r'state.print_message(&\1, &\2, &\3);', new_content)
    
    # DM from sender
    new_content = re.sub(r'println!\("\{ts\}\[DM from \{(.*?)\}\]: \{(.*?)\}"\)', r'state.print_message(&\1, "DM", &\2);', new_content)
    new_content = re.sub(r'println!\("\[DM from \{(.*?)\}\]: \{(.*?)\}"\)', r'state.print_message(&\1, "DM", &\2);', new_content)
    
    # Normal from sender
    new_content = re.sub(r'println!\("\{ts\}\[\{(.*?)\}\]\[\{(.*?)\}\]: \{(.*?)\}"\)', r'state.print_message(&\1, &\2, &\3);', new_content)
    
    # Remove print_prompt calls
    new_content = new_content.replace('print_prompt();', '')
    
    # Replace eprintln! with state.print_system inside handle_input and handle_swarm_event
    # But wait, in main() before the loop, eprintln! should just print to stdout!
    # Since we only want to replace it inside handle_input and handle_swarm_event, let's use a regex on those functions specifically, or just assume eprintln! inside functions other than main should be changed.
    # Actually, eprintln! is fine to just leave as eprintln! if TUI isn't running. 
    # But wait, TUI is running during handle_input! So eprintln! will mess up the screen!
    # Let's replace `eprintln!` with `state.print_system` inside `handle_input`
    handle_input_start = new_content.find('fn handle_input(')
    if handle_input_start != -1:
        handle_input_end = new_content.find('pub fn try_flush_pending_messages', handle_input_start)
        handle_input_code = new_content[handle_input_start:handle_input_end]
        handle_input_code = re.sub(r'eprintln!\((.*?)\);', r'state.print_system(&format!(\1));', handle_input_code)
        new_content = new_content[:handle_input_start] + handle_input_code + new_content[handle_input_end:]
        
    # Same for try_flush_pending_messages
    flush_start = new_content.find('pub fn try_flush_pending_messages')
    if flush_start != -1:
        flush_end = new_content.find('pub fn handle_swarm_event', flush_start)
        if flush_end != -1:
            flush_code = new_content[flush_start:flush_end]
            flush_code = re.sub(r'eprintln!\((.*?)\);', r'println!(\1);', flush_code) # Wait, try_flush_pending_messages doesn't have state!
            new_content = new_content[:flush_start] + flush_code + new_content[flush_end:]
            
    # Remove unused imports
    new_content = new_content.replace('use std::io::{self, BufRead, BufReader, Write};', 'use std::io::{self, Write};')
    
    with open('src/main.rs', 'w') as f:
        f.write(new_content)
        
    print("Refactored main.rs")

if __name__ == '__main__':
    refactor()
