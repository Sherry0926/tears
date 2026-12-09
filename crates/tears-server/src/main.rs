//! Tears server entry point.

use tears_core::{DEFAULT_TICK_INTERVAL, TickClock};
use tears_server::Config;
use tears_server::conn::{self, Shared};
use tokio::net::TcpListener;
use tokio::time::{MissedTickBehavior, interval};
use tracing::{info, warn};

#[tokio::main]
async fn main() -> std::io::Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()),
        )
        .init();

    let mut config = Config::default();
    if let Some(addr) = std::env::args().nth(1) {
        config.bind =
            addr.parse().map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidInput, e))?;
    }
    let listener = TcpListener::bind(config.bind).await?;
    info!(addr = %config.bind, version = conn::VERSION_NAME, "Tears listening");

    let shared = Shared::new(config);

    // Tick loop: M1 has no simulation yet, but it measures the 20 TPS budget.
    tokio::spawn(async move {
        let mut clock = TickClock::new(DEFAULT_TICK_INTERVAL);
        let mut timer = interval(DEFAULT_TICK_INTERVAL);
        timer.set_missed_tick_behavior(MissedTickBehavior::Delay);
        loop {
            timer.tick().await;
            let started = clock.begin();
            let report = clock.finish(started);
            if report.over_budget() {
                warn!(tick = report.number, "tick over budget");
            }
        }
    });

    tokio::select! {
        served = conn::serve(listener, shared) => served,
        _ = tokio::signal::ctrl_c() => {
            info!("shutting down");
            Ok(())
        }
    }
}
