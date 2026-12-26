use std::process::ExitCode;

use mandrake_server::bot_client::{CliParseResult, parse_cli_args, run};

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let config = match parse_cli_args(&args) {
        Ok(CliParseResult::Help(text)) => {
            println!("{text}");
            return ExitCode::SUCCESS;
        }
        Ok(CliParseResult::Run(cfg)) => *cfg,
        Err(err) => {
            eprintln!("error: {err}");
            return ExitCode::from(1);
        }
    };

    tracing_subscriber::fmt()
        .with_writer(std::io::stdout)
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .init();

    let outcome = run(config);
    if outcome.exit_code == mandrake_server::bot_client::BotExitCode::Ok {
        tracing::info!(
            "mandrake-bot: exiting cleanly ({}, games={})",
            outcome.reason,
            outcome.games_played
        );
    } else {
        tracing::error!(
            "mandrake-bot: exiting with code {} ({}, games={}, oos={})",
            outcome.exit_code.code(),
            outcome.reason,
            outcome.games_played,
            outcome.out_of_sync
        );
    }
    outcome.exit_code.into()
}
