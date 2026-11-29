use std::process::ExitCode;

use warp_snapit::cli::{Action, USAGE};

fn main() -> ExitCode {
    install_panic_hook();

    let action = match warp_snapit::cli::parse(std::env::args_os().skip(1)) {
        Ok(action) => action,
        Err(error) => {
            eprintln!("warp-snapit: {error}\n\n{USAGE}");
            return ExitCode::from(2);
        }
    };

    match action {
        Action::Help => {
            println!("{USAGE}");
            ExitCode::SUCCESS
        }
        Action::Version => {
            // The same version line the About screen shows: one format for a
            // support report, whatever the user pasted.
            // The product name, not the binary stem: the family's About list
            // parses this line and prints it back as the support line, and
            // every other member answers with its displayed name.
            println!(
                "SnapIt {} ({}) · {}",
                env!("CARGO_PKG_VERSION"),
                env!("WARP_SUITE_COMMIT"),
                env!("WARP_SUITE_CHANNEL")
            );
            ExitCode::SUCCESS
        }
        Action::Run(cli) => run(cli),
    }
}

/// Writes a panic to `snapit.log` before the process aborts.
///
/// The panic can come from the window proc, a hook thread or the engine, where
/// there is no console and nobody watching stderr; the log file is the only
/// field diagnostic the app has. Installed before `Config::load`, so a panic in
/// the settings/first-run path is covered too.
///
/// The default hook still runs afterwards: it names the panic on stderr and
/// keeps the usual unwinding/abort behaviour, so this only adds the file line
/// and does not change what a panic does.
fn install_panic_hook() {
    let default = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        warp_snapit::log::line(&format!("panic: {info}"));
        default(info);
    }));
}

#[cfg(windows)]
fn run(cli: warp_snapit::cli::Cli) -> ExitCode {
    match warp_snapit::run(cli) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("warp-snapit: {error:#}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(not(windows))]
fn run(_cli: warp_snapit::cli::Cli) -> ExitCode {
    eprintln!("warp-snapit: the SnapIt engine is Windows-only.");
    ExitCode::FAILURE
}
