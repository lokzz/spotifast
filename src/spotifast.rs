//! Spotifast desktop command.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod entrypoint;

fn main() -> eframe::Result<()> {
    // Detach from the launch console before it can hold the focus a shot
    // window no longer takes.
    #[cfg(all(windows, feature = "demo"))]
    entrypoint::detach_shot_console();
    entrypoint::run()
}
