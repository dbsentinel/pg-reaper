// Prevents additional console window on Windows in release AND debug.
#![cfg_attr(target_os = "windows", windows_subsystem = "windows")]

fn main() {
    pg_reaper_lib::run()
}
