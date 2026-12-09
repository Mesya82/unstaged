#![cfg_attr(all(windows, not(test)), windows_subsystem = "windows")]

mod app;
mod app_data;
mod languages;
mod repository;
mod review_notes;

fn main() {
    app::run(std::env::args_os().nth(1).map(Into::into));
}
