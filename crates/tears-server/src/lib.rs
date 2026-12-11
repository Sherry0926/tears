//! Tears server runtime: networking, login state machine and the flat world.

pub mod blocks_data;
pub mod conn;
pub mod interact;
pub mod play;
pub mod registries;
pub mod state;
pub mod tags;
pub mod tags_data;
pub mod world;

use std::net::SocketAddr;

/// Static server settings. Nothing is read from disk yet.
#[derive(Debug, Clone)]
pub struct Config {
    /// Address to listen on.
    pub bind: SocketAddr,
    /// Maximum simultaneous TCP connections, including status pings.
    pub max_connections: usize,
    /// Maximum players shown in the server list and enforced at login.
    pub max_players: usize,
    /// Message of the day.
    pub motd: String,
    /// Radius (in chunks) of the area kept loaded around each player.
    pub view_distance: u8,
    /// Packets of at least this many bytes are compressed; `None` disables compression.
    pub compression_threshold: Option<usize>,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            bind: SocketAddr::from(([0, 0, 0, 0], 25565)),
            max_connections: 256,
            max_players: 20,
            motd: "A Tears server".to_owned(),
            view_distance: 4,
            compression_threshold: Some(256),
        }
    }
}
