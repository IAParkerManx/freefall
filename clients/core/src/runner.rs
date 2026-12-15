//! The command line both client binaries share.
//!
//! ```text
//! freefall-windows [--fake] [--brain ws://127.0.0.1:8765/v1/session] [--text "..."]
//!                  [--mode dry-run|background|drive] [--private NAME] [--display N]
//!                  [--seconds N] [--list]
//! ```
//!
//! Dry-run is the default. `--fake` uses the fake backends (fixture frame,
//! scripted accessibility tree, input recorder): nothing on this machine is
//! captured or touched. Without `--fake` the OS backends are used. Drive mode
//! posts real input, so it asks the user at the terminal first and is refused
//! when no one is there to answer. A headless client denies every
//! confirmation.

use std::io::{BufRead, IsTerminal, Write};
use std::time::{Duration, Instant};

use crate::backend::Backends;
use crate::fakes;
use crate::privacy::{CaptureScope, TargetBinding};
use crate::protocol::{BrainEvent, DEFAULT_BRAIN_URL, Mode};
use crate::safety::Decision;
use crate::session::{Client, ClientConfig};
use crate::transport::WsTransport;

#[derive(Debug, Clone, PartialEq)]
pub struct Args {
    pub brain: String,
    pub text: Option<String>,
    pub mode: Mode,
    pub private: Option<String>,
    pub display: u32,
    pub fake: bool,
    pub seconds: u64,
    /// Print the displays and exit.
    pub list: bool,
}

pub fn parse_args(args: &[String]) -> Result<Args, String> {
    let mut a = Args {
        brain: DEFAULT_BRAIN_URL.into(),
        text: None,
        mode: Mode::DryRun,
        private: None,
        display: 1,
        fake: false,
        seconds: 30,
        list: false,
    };
    let mut it = args.iter();
    while let Some(flag) = it.next() {
        let mut value = || it.next().cloned().ok_or(format!("{flag} needs a value"));
        match flag.as_str() {
            "--brain" => a.brain = value()?,
            "--text" => a.text = Some(value()?),
            "--mode" => a.mode = Mode::parse(&value()?).ok_or("mode is dry-run, background or drive")?,
            "--private" => a.private = Some(value()?),
            "--display" => a.display = value()?.parse().ok().filter(|d| *d > 0).ok_or("display is a number from 1")?,
            "--seconds" => a.seconds = value()?.parse().map_err(|_| "seconds must be a number")?,
            "--fake" => a.fake = true,
            "--list" => a.list = true,
            "--help" | "-h" => return Err(USAGE.into()),
            other => return Err(format!("unknown argument {other}\n{USAGE}")),
        }
    }
    if a.mode == Mode::Background && a.private.is_none() {
        return Err("background mode acts on one app: name it with --private".into());
    }
    if a.mode == Mode::Drive && a.fake {
        return Err("drive mode posts real input; it does not run with --fake".into());
    }
    Ok(a)
}

pub const USAGE: &str = "usage: [--fake] [--brain URL] [--text TEXT] [--mode dry-run|background|drive] \
[--private NAME] [--display N] [--seconds N] [--list]

  dry-run     plan every action, post nothing (default)
  background  act on the app named by --private through accessibility and
              window messages, without your pointer
  drive       move your real mouse and keyboard; asks you first
  --private   capture and read only this app (executable name or window title)
  Esc twice stops everything; touching the mouse or keyboard pauses the agent.";

/// The fake app instance `--private` binds to in fake runs.
pub const FAKE_TARGET: TargetBinding = TargetBinding { pid: 4242, start_time: 1 };

/// Ask at the terminal before drive mode. Only an interactive user can say yes.
fn drive_consent() -> bool {
    if !std::io::stdin().is_terminal() {
        eprintln!("drive mode needs your consent at an interactive terminal");
        return false;
    }
    eprintln!("DRIVE mode moves your mouse and types on this computer. Esc twice stops it.");
    eprint!("Type 'drive' to continue: ");
    let _ = std::io::stderr().flush();
    let mut answer = String::new();
    std::io::stdin().lock().read_line(&mut answer).is_ok() && answer.trim() == "drive"
}

pub fn main(client_name: &str, real: fn() -> Result<Backends, String>) -> i32 {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let a = match parse_args(&args) {
        Ok(a) => a,
        Err(e) => {
            eprintln!("{e}");
            return 2;
        }
    };
    let backends = if a.fake {
        fakes::backends(a.private.as_ref().map(|_| FAKE_TARGET)).0
    } else {
        match real() {
            Ok(b) => b,
            Err(e) => {
                eprintln!("{e}");
                return 2;
            }
        }
    };
    if a.list {
        for d in backends.capture.displays() {
            println!("display {}: {}x{} at {},{} (scale {})", d.id, d.width_pt, d.height_pt, d.origin[0], d.origin[1], d.scale);
        }
        return 0;
    }
    let consent = a.mode == Mode::Drive && drive_consent();
    if a.mode == Mode::Drive && !consent {
        eprintln!("not starting drive mode");
        return 2;
    }
    match run(client_name, &a, backends, consent) {
        Ok(lines) => {
            for l in lines {
                println!("{l}");
            }
            0
        }
        Err(e) => {
            eprintln!("error: {e}");
            1
        }
    }
}

/// Connect, send one request, answer the brain until the task ends or time is up.
pub fn run(client_name: &str, a: &Args, mut backends: Backends, drive_consent: bool) -> Result<Vec<String>, String> {
    let mut cfg = ClientConfig::new(client_name);
    cfg.mode = a.mode;
    cfg.drive_consent = drive_consent;
    cfg.scope = CaptureScope::FullScreen { display: a.display };
    if let Some(name) = &a.private {
        let binding = if a.fake {
            FAKE_TARGET
        } else {
            backends.probe.find(name).ok_or(format!("no running app with a visible window matches {name:?}"))?
        };
        cfg.scope = CaptureScope::Private { display: a.display, binding, name: name.clone() };
    }
    let mut monitor = backends.monitor.take();
    let t = WsTransport::connect(&a.brain, Duration::from_secs(5))?;
    let mut c = Client::new(cfg, t, backends);
    let created = c.start(Duration::from_secs(5))?;
    let mut out = vec![format!("session {} with {}", created.session, created.brain)];
    c.capture_once()?;
    if let Some(text) = &a.text {
        c.send_text(text)?;
    }
    let deadline = Instant::now() + Duration::from_secs(a.seconds);
    let mut last_frame = Instant::now();
    let mut ended = a.text.is_none();
    while Instant::now() < deadline && !ended {
        if let Some(m) = monitor.as_mut() {
            for e in m.poll() {
                if c.on_user_event(e)? == Decision::KillAll {
                    out.push("stopped: Esc pressed twice".into());
                    ended = true;
                }
            }
        }
        if ended || c.stopped() {
            break;
        }
        if let Some(BrainEvent::TaskUpdated(t)) = c.pump(Duration::from_millis(100))?
            && matches!(t.state.as_str(), "done" | "stopped")
        {
            ended = true;
        }
        if last_frame.elapsed() >= Duration::from_secs(1) {
            c.capture_once()?;
            last_frame = Instant::now();
        }
    }
    for r in &c.results {
        out.push(format!("{} ok={} {}", r.cmd_id, r.ok, r.error.clone().unwrap_or_default()));
    }
    out.extend(c.said.iter().map(|s| format!("say: {s}")));
    out.extend(c.log.iter().map(|s| format!("note: {s}")));
    if !ended {
        out.push("timed out before the task ended".into());
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(v: &[&str]) -> Vec<String> {
        v.iter().map(|x| x.to_string()).collect()
    }

    #[test]
    fn dry_run_is_the_default_and_drive_never_fakes() {
        let a = parse_args(&s(&["--fake", "--text", "hi"])).unwrap();
        assert_eq!((a.mode, a.fake, a.brain.as_str(), a.display), (Mode::DryRun, true, DEFAULT_BRAIN_URL, 1));
        assert!(parse_args(&s(&["--fake", "--mode", "drive"])).is_err());
        assert_eq!(parse_args(&s(&["--mode", "drive"])).unwrap().mode, Mode::Drive);
        assert!(parse_args(&s(&["--mode", "background"])).is_err(), "background needs a target");
        assert!(parse_args(&s(&["--display", "0"])).is_err());
        assert_eq!(parse_args(&s(&["--display", "2"])).unwrap().display, 2);
        assert!(parse_args(&s(&["--mode"])).is_err());
        assert!(parse_args(&s(&["--bogus"])).is_err());
        assert_eq!(parse_args(&s(&["--mode", "background", "--private", "FixtureApp"])).unwrap().private.as_deref(), Some("FixtureApp"));
    }
}
