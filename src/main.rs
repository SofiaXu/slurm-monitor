mod app;
mod slurm;
mod ui;

use std::io::{self, IsTerminal};
use std::process::ExitCode;
use std::time::Duration;

use clap::Parser;
use crossterm::event::{Event, EventStream};
use futures_util::StreamExt;
use ratatui::DefaultTerminal;
use tokio::signal::unix::{SignalKind, signal};
use tokio::sync::{mpsc, watch};
use tokio::time::{MissedTickBehavior, interval};

use app::App;
use slurm::Update;

#[derive(Parser)]
#[command(version, about)]
struct Args {
    /// Seconds between Slurm samples
    #[arg(
        long,
        value_name = "SECONDS",
        default_value_t = slurm::DEFAULT_INTERVAL,
        value_parser = clap::value_parser!(u32).range(i64::from(slurm::MIN_INTERVAL)..),
    )]
    interval: u32,
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> ExitCode {
    let args = Args::parse();
    match run(args.interval).await {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("slurm-monitor: {error}");
            ExitCode::FAILURE
        }
    }
}

async fn run(seconds: u32) -> io::Result<()> {
    if !io::stdin().is_terminal() || !io::stdout().is_terminal() {
        return Err(io::Error::other("an interactive terminal is required"));
    }

    let (control, settings) = watch::channel(Some(seconds));
    let user = slurm::current_user(settings.clone())
        .await
        .map_err(io::Error::other)?;
    let mut interrupt = signal(SignalKind::interrupt())?;
    let mut terminate = signal(SignalKind::terminate())?;
    let mut hangup = signal(SignalKind::hangup())?;
    let mut terminal = ratatui::try_init().inspect_err(|_| {
        let _ = ratatui::try_restore();
    })?;
    let (updates, mut incoming) = mpsc::unbounded_channel();
    let mut app = App::new(user.clone(), seconds);
    let sampler = tokio::spawn(slurm::sample(user, settings, updates));

    let result = tokio::select! {
        _ = interrupt.recv() => Ok(()),
        _ = terminate.recv() => Ok(()),
        _ = hangup.recv() => Ok(()),
        result = run_ui(&mut terminal, &mut app, &control, &mut incoming) => result,
    };

    let _ = control.send(None);
    drop(terminal);
    let restored = ratatui::try_restore();
    let finished = sampler.await;
    result?;
    restored?;
    finished.map_err(io::Error::other)
}

async fn run_ui(
    terminal: &mut DefaultTerminal,
    app: &mut App,
    control: &watch::Sender<Option<u32>>,
    incoming: &mut mpsc::UnboundedReceiver<Update>,
) -> io::Result<()> {
    let mut events = EventStream::new();
    let mut clock = interval(Duration::from_secs(1));
    clock.set_missed_tick_behavior(MissedTickBehavior::Skip);

    loop {
        terminal.draw(|frame| ui::draw(frame, app))?;
        tokio::select! {
            event = events.next() => match event {
                Some(Ok(Event::Key(key))) => {
                    let previous_interval = app.interval;
                    if !app.handle_key(key) {
                        return Ok(());
                    }
                    if app.interval != previous_interval {
                        let _ = control.send(Some(app.interval));
                    }
                }
                Some(Ok(_)) => {}
                Some(Err(error)) => return Err(error),
                None => return Err(io::Error::other("terminal input ended")),
            },
            update = incoming.recv() => match update {
                Some(update) => app.apply(update),
                None => return Err(io::Error::other("Slurm sampler stopped")),
            },
            _ = clock.tick() => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn interval_defaults_to_ten_and_enforces_the_query_minimum() {
        assert_eq!(Args::try_parse_from(["monitor"]).unwrap().interval, 10);
        assert_eq!(
            Args::try_parse_from(["monitor", "--interval", "5"])
                .unwrap()
                .interval,
            5
        );
        assert!(Args::try_parse_from(["monitor", "--interval", "4"]).is_err());
        assert!(Args::try_parse_from(["monitor", "--interval", "5.5"]).is_err());
    }
}
