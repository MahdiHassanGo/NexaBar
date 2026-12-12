mod app;
mod audio;
mod cleaner;
mod clipboard;
mod fmt;
mod hotkey;
mod prefs;
mod screenshot;
mod sys_monitor;
mod theme;
mod ui;
mod updater;

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.iter().any(|a| a == "--cli-clean") {
        let dry_run = args.iter().any(|a| a == "--dry-run");
        let include_trash = args.iter().any(|a| a == "--include-trash");
        std::process::exit(cleaner::run_terminal_cli(dry_run, include_trash));
    }
    app::run();
}
