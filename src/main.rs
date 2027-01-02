mod atomic_write;
mod cli;
mod commands;
mod config;
mod context;
mod db;
mod factory;
mod history;
mod oauth;
mod output;
mod project;
mod report;
mod secrets;

use anyhow::Result;
use clap::Parser;
use cli::{Cli, Commands};
use context::Context;
use output::OutputFormat;

fn main() -> Result<()> {
    let cli = Cli::parse();
    let cfg = config::load()?;

    let output = cli.output.unwrap_or(match cfg.default.output.as_str() {
        "json" => OutputFormat::Json,
        "table" => OutputFormat::Table,
        _ => OutputFormat::Plain,
    });

    let ctx = Context::new(output, cli.profile, cfg);

    let tracked_command = match &cli.command {
        Commands::Http(_) => Some("http"),
        Commands::Check(_) => Some("check"),
        Commands::Monitor(_) => Some("monitor"),
        Commands::Play(_) => Some("play"),
        Commands::Task(_) => Some("task"),
        Commands::Ssh(_) => Some("ssh"),
        Commands::Db(_) => Some("db"),
        Commands::Systemd(_) => Some("systemd"),
        Commands::Cron(_) => Some("cron"),
        Commands::Deploy(_) => Some("deploy"),
        Commands::Fleet(_) => Some("fleet"),
        Commands::Mail(_) => Some("mail"),
        Commands::Security(_) => Some("security"),
        _ => None,
    };
    let tracked_playbook = match &cli.command {
        Commands::Play(args) => args.file.as_deref().and_then(|file| {
            std::path::Path::new(file)
                .file_name()
                .and_then(|name| name.to_str())
                .map(str::to_owned)
        }),
        _ => None,
    };
    let started = std::time::Instant::now();
    let result = match cli.command {
        Commands::Info(args) => commands::info::run(args, &ctx),
        Commands::Echo(args) => commands::echo::run(args, &ctx),
        Commands::Json(args) => commands::json::run(args, &ctx),
        Commands::Env(args) => commands::env::run(args, &ctx),
        Commands::Http(args) => commands::http::run(args, &ctx),
        Commands::Jobs(args) => commands::jobs::run(args, &ctx),
        Commands::Check(args) => commands::check::run(args, &ctx),
        Commands::Monitor(args) => commands::monitor::run(args, &ctx),
        Commands::OAuth(args) => commands::oauth::run(args, &ctx),
        Commands::Run(args) => commands::run::run(args, &ctx),
        Commands::Play(args) => commands::play::run(args, &ctx),
        Commands::Factory(args) => commands::factory::run(args),
        Commands::Task(args) => commands::task::run(args, &ctx),
        Commands::Git(args) => commands::git::run(args, &ctx),
        Commands::Scaffold(args) => commands::scaffold::run(args, &ctx),
        Commands::Config(args) => commands::config::run(args, &ctx),
        Commands::Completions(args) => commands::completions::run(args, &ctx),
        Commands::Server(args) => commands::server::run(args, &ctx),
        Commands::Ssh(args) => commands::ssh::run(args, &ctx),
        Commands::Mcp(args) => commands::mcp::run(args, &ctx),
        Commands::Doctor(args) => commands::doctor::run(args, &ctx),
        Commands::Report(args) => commands::report::run(args, &ctx),
        Commands::Db(args) => commands::db::run(args, &ctx),
        Commands::Gh(args) => commands::gh::run(args, &ctx),
        Commands::Systemd(args) => commands::systemd::run(args, &ctx),
        Commands::Cron(args) => commands::cron::run(args, &ctx),
        Commands::Logs(args) => commands::logs::run(args, &ctx),
        Commands::Ps(args) => commands::ps::run(args, &ctx),
        Commands::Fs(args) => commands::fs::run(args, &ctx),
        Commands::Deploy(args) => commands::deploy::run(args, &ctx),
        Commands::Fleet(args) => commands::fleet::run(args, &ctx),
        Commands::Stat(args) => commands::stat::run(args, &ctx),
        Commands::Group(args) => commands::group::run(args, &ctx),
        Commands::Mail(args) => commands::mail::run(args, &ctx),
        Commands::Vault(args) => commands::vault::run(args, &ctx),
        Commands::Web(args) => commands::web::run(args, &ctx),
        Commands::History(args) => commands::history::run(args, &ctx),
        Commands::Security(args) => commands::security::run(args, &ctx),
    };
    if let Some(command) = tracked_command
        && let Err(error) = history::record(
            command,
            result.is_ok(),
            started.elapsed(),
            tracked_playbook.as_deref(),
        )
    {
        eprintln!("tooler: could not record command history: {error:#}");
    }
    result
}
