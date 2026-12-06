// Always use the Windows GUI subsystem so no blank console window opens alongside the app.
#![cfg_attr(target_os = "windows", windows_subsystem = "windows")]

fn main() {
    ai_harness_lib::run();
}
