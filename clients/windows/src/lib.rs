//! Freefall client for Windows.
//!
//! The session, protocol, safety and privacy rules come from
//! `freefall-client-core`. This crate adds the Windows backends:
//!
//! - capture: GDI. Full screen: BitBlt of the chosen monitor. Private mode:
//!   PrintWindow of each top-level window of the bound process (pid plus
//!   creation time), composited onto black and masked; no window, no frame.
//! - accessibility: UI Automation, scoped to the target's windows ([`uia`]).
//! - input: background mode acts on the target only, through UIA patterns
//!   (Invoke, Toggle, Value, focus) and window messages ([`messages`]),
//!   without the pointer; drive mode uses SendInput ([`keys`]).
//! - Esc twice and user takeover: low-level keyboard and mouse hooks.
//!
//! The pure parts (key tables, messages, images, UIA mapping) are tested on
//! any OS; the Win32 parts in `win` build on Windows only.

pub mod image;
pub mod keys;
pub mod messages;
pub mod target;
pub mod uia;
#[cfg(windows)]
pub mod win;

use freefall_client_core::backend::Backends;

pub const CLIENT_NAME: &str = "freefall-windows/0.1";

/// The Windows backends: real on Windows, an error elsewhere (use `--fake`).
pub fn real_backends() -> Result<Backends, String> {
    #[cfg(windows)]
    {
        win::backends()
    }
    #[cfg(not(windows))]
    {
        Err("the real Windows backends run on Windows only; run with --fake".into())
    }
}
