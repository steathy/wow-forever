//! WoWForeverLauncher.exe. Everything lives in the library; see `launcher::run`.
#![windows_subsystem = "windows"]
#![allow(non_snake_case)] // the exe is named WoWForeverLauncher

fn main() {
    let args: Vec<std::ffi::OsString> = std::env::args_os().skip(1).collect();
    std::process::exit(launcher::run(&args));
}
