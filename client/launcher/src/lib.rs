//! WoW Forever launcher: the 127.0.0.1 login relay and the server-key write of `client/play.ps1`, behind a small
//! window with saved settings, a tray icon and Windows startup.
use std::ffi::OsString;

pub mod check;
pub mod detect;
pub mod display;
pub mod keys;
pub mod relay;
pub mod session;
pub mod settings;
#[cfg(test)]
pub(crate) mod testutil;
pub mod winutil;
pub mod wtf;

/// The login portal name the client is started with. It must resolve to 127.0.0.1 on this PC.
pub const PORTAL: &str = "trinity.actual.battle.net";
/// The relay's local ports: login (bnet) and login REST.
pub const LOCAL_LOGIN_PORT: u16 = 1119;
pub const LOCAL_REST_PORT: u16 = 8081;
/// The server's public key (stock TrinityCore) and its region group; settings.ini can override both.
pub const DEFAULT_PUBLIC_KEY: &str = "02596F0D0C061A8B30745988FD72C59E29EC367FB0F341F28E0F08D037BAFC69";
pub const DEFAULT_REGION_GROUP: u32 = 8;

/// Runs the launcher with the command-line arguments (without the exe name). Returns the exit code.
pub fn run(_args: &[OsString]) -> i32 {
    0
}
