#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

fn main() {
    use ai_agent_hud_lib::provider::claude::{
        claude_cli_action, restore_collector, run_collector_from_stdio, ClaudeCliAction,
        ClaudeIntegrationPaths, RestoreOutcome,
    };

    let arguments: Vec<_> = std::env::args_os().skip(1).collect();
    match claude_cli_action(&arguments) {
        ClaudeCliAction::Application => ai_agent_hud_lib::run(),
        ClaudeCliAction::Collect => {
            let exit_code = ClaudeIntegrationPaths::production()
                .map(|paths| run_collector_from_stdio(&paths))
                .unwrap_or(1);
            std::process::exit(exit_code);
        }
        ClaudeCliAction::Restore => {
            let exit_code = ClaudeIntegrationPaths::production()
                .and_then(|paths| restore_collector(&paths))
                .map(|outcome| match outcome {
                    RestoreOutcome::Restored | RestoreOutcome::NotInstalled => 0,
                    RestoreOutcome::UserModified => 1,
                })
                .unwrap_or(1);
            std::process::exit(exit_code);
        }
    }
}
