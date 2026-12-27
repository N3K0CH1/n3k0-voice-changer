//! Native CLI helper for controlling a running N3K0 Voice Changer instance.
//!
//! Examples (Wayland compositor shortcuts, Stream Deck, shell scripts):
//!   n3k0vc-ctl status
//!   n3k0vc-ctl toggle
//!   n3k0vc-ctl bypass toggle
//!   n3k0vc-ctl monitor toggle
//!   n3k0vc-ctl mute toggle
//!   n3k0vc-ctl flashsr toggle
//!   n3k0vc-ctl pcnsf on|off|toggle
//!   n3k0vc-ctl mode fem|masc|toggle
//!   n3k0vc-ctl preset Light|Medium|Strong
//!   n3k0vc-ctl persona on|off|toggle
//!   n3k0vc-ctl hud toggle
//!   n3k0vc-ctl workspace 0..5
//!   n3k0vc-ctl focus

use std::process::ExitCode;

use n3k0_ipc::{run_ctl_command, ControlCommand};

const HELP: &str = "\
n3k0vc-ctl — control a running N3K0 Voice Changer instance

Usage:
  n3k0vc-ctl status
  n3k0vc-ctl toggle | start | stop
  n3k0vc-ctl bypass [on|off|toggle]
  n3k0vc-ctl monitor [on|off|toggle]
  n3k0vc-ctl mute [on|off|toggle]
  n3k0vc-ctl flashsr [on|off|toggle]
  n3k0vc-ctl pcnsf [on|off|toggle]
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
    if let Err(err) = cmd.parse::<ControlCommand>() {
        eprintln!("Error: {err}");
        return ExitCode::FAILURE;
    }
    match run_ctl_command(&cmd, 1200) {
        Ok(resp) => {
            println!("{resp}");
            ExitCode::SUCCESS
        }
        Err(err) => {
            if let Some((json_line, _)) = err.split_once('\n') {
                println!("{json_line}");
            } else {
                eprintln!("Error: {err}");
            }
            ExitCode::FAILURE
        }
    }
}
