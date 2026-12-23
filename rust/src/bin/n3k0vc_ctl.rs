//! Native CLI helper for controlling a running N3K0 Voice Changer v4.0 instance.
//!
//! Examples (Wayland compositor shortcuts, Stream Deck, shell scripts):
//!   n3k0vc-ctl status
//!   n3k0vc-ctl toggle
//!   n3k0vc-ctl bypass toggle
//!   n3k0vc-ctl monitor toggle
//!   n3k0vc-ctl mute toggle
//!   n3k0vc-ctl flashsr toggle
//!   n3k0vc-ctl mode fem|masc|toggle
//!   n3k0vc-ctl preset Light|Medium|Strong
//!   n3k0vc-ctl persona on|off|toggle
//!   n3k0vc-ctl hud toggle
//!   n3k0vc-ctl workspace 0..5
//!   n3k0vc-ctl focus

use std::process::ExitCode;

use n3k0_studio::integrations::send_ipc_command;

const HELP: &str = "\
n3k0vc-ctl — control a running N3K0 Voice Changer instance

Usage:
  n3k0vc-ctl status
  n3k0vc-ctl toggle | start | stop
  n3k0vc-ctl bypass [on|off|toggle]
  n3k0vc-ctl monitor [on|off|toggle]
  n3k0vc-ctl mute [on|off|toggle]
  n3k0vc-ctl flashsr [on|off|toggle]
  n3k0vc-ctl mode fem|masc|toggle
  n3k0vc-ctl preset <Light|Medium|Strong|CustomName>
  n3k0vc-ctl persona [on|off|toggle]
  n3k0vc-ctl hud [on|off|toggle]
  n3k0vc-ctl workspace <0-5>
  n3k0vc-ctl focus";

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.is_empty() || args[0] == "-h" || args[0] == "--help" {
        println!("{HELP}");
        return ExitCode::SUCCESS;
    }
    let cmd = args.join(" ").trim().to_string();
    if cmd.is_empty() {
        println!("{HELP}");
        return ExitCode::FAILURE;
    }
    match send_ipc_command(&cmd, 1200) {
        None => {
            eprintln!("Error: N3K0 Voice Changer is not running.");
            ExitCode::FAILURE
        }
        Some(resp) => {
            if resp.is_empty() {
                eprintln!("Error: empty or timed-out IPC response from N3K0 Voice Changer.");
                return ExitCode::FAILURE;
            }
            println!("{resp}");
            if let Ok(val) = serde_json::from_str::<serde_json::Value>(&resp) {
                if val.get("ok").and_then(|v| v.as_bool()) == Some(false) {
                    return ExitCode::FAILURE;
                }
            }
            ExitCode::SUCCESS
        }
    }
}
