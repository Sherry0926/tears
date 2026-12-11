//! Server-wide state shared by every connection.

use std::sync::atomic::AtomicUsize;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use tokio::sync::broadcast;

use crate::Config;
use crate::world::{self, World};

/// A player who has finished joining.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Player {
    /// Entity id assigned at join.
    pub entity: i32,
    /// Offline-mode UUID.
    pub uuid: [u8; 16],
    /// Username.
    pub name: String,
}

/// Something every connected player may need to hear about.
#[derive(Debug, Clone)]
pub enum Event {
    /// A player joined and should appear in the player list.
    Join(Arc<Player>),
    /// The player with this UUID left.
    Leave([u8; 16]),
    /// A chat line, already formatted for display.
    Chat(Arc<str>),
    /// A block changed. `origin` is the entity id of the player who caused it.
    Block {
        /// Entity id of the player who made the edit.
        origin: i32,
        /// Block X.
        x: i32,
        /// Block Y.
        y: i32,
        /// Block Z.
        z: i32,
        /// New block state id.
        state: u16,
    },
}

/// State shared by all connections.
#[derive(Debug)]
pub struct Shared {
    /// Server settings.
    pub config: Config,
    /// Players currently reserved or in the play state (for the player cap).
    pub online: AtomicUsize,
    /// The light data that ends every chunk packet.
    pub light_tail: Vec<u8>,
    world: Mutex<World>,
    /// Source of entity ids.
    pub next_entity: AtomicUsize,
    players: Mutex<Vec<Arc<Player>>>,
    events: broadcast::Sender<Event>,
}

impl Shared {
    /// Builds shared state, encoding the flat chunk once.
    #[must_use]
    pub fn new(config: Config) -> Arc<Self> {
        let (events, _) = broadcast::channel(256);
        Arc::new(Self {
            config,
            online: AtomicUsize::new(0),
            light_tail: world::light_tail(),
            world: Mutex::new(World::new()),
            next_entity: AtomicUsize::new(1),
            players: Mutex::new(Vec::new()),
            events,
        })
    }

    /// Locks the world. Keep the guard short: no `.await` while holding it.
    pub fn world(&self) -> MutexGuard<'_, World> {
        // Edits are applied atomically per block, so a poisoned lock is still consistent.
        self.world.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn players(&self) -> MutexGuard<'_, Vec<Arc<Player>>> {
        // A panic while holding this lock cannot leave the list half-updated.
        self.players.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Subscribes to events. Do this *before* [`Shared::add_player`] so no join is missed.
    #[must_use]
    pub fn subscribe(&self) -> broadcast::Receiver<Event> {
        self.events.subscribe()
    }

    /// Registers `player`, announces the join, and returns everyone online (including them).
    ///
    /// Returns `None`, changing nothing, if a player with the same UUID is already online.
    pub fn add_player(&self, player: Arc<Player>) -> Option<Vec<Arc<Player>>> {
        let snapshot = {
            let mut list = self.players();
            if list.iter().any(|p| p.uuid == player.uuid) {
                return None;
            }
            list.push(Arc::clone(&player));
            list.clone()
        };
        let _ = self.events.send(Event::Join(player));
        Some(snapshot)
    }

    /// Removes a player and announces that they left.
    pub fn remove_player(&self, uuid: [u8; 16]) {
        self.players().retain(|p| p.uuid != uuid);
        let _ = self.events.send(Event::Leave(uuid));
    }

    /// Sends a chat line to everyone.
    pub fn broadcast_chat(&self, line: &str) {
        let _ = self.events.send(Event::Chat(line.into()));
    }

    /// Tells every connection that a block changed.
    pub fn announce_block(&self, origin: i32, x: i32, y: i32, z: i32, state: u16) {
        let _ = self.events.send(Event::Block { origin, x, y, z, state });
    }

    /// Number of players in the play state.
    #[must_use]
    pub fn player_count(&self) -> usize {
        self.players().len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn player(n: u8) -> Arc<Player> {
        Arc::new(Player { entity: i32::from(n), uuid: [n; 16], name: format!("p{n}") })
    }

    #[test]
    fn join_leave_and_snapshot() {
        let s = Shared::new(Config::default());
        let mut rx = s.subscribe();
        let snap = s.add_player(player(1)).unwrap();
        assert_eq!(snap.len(), 1);
        let snap = s.add_player(player(2)).unwrap();
        assert_eq!(snap.len(), 2);
        assert_eq!(s.player_count(), 2);
        assert!(s.add_player(player(2)).is_none(), "duplicate uuid");
        s.remove_player([1; 16]);
        assert_eq!(s.player_count(), 1);
        assert!(matches!(rx.try_recv(), Ok(Event::Join(p)) if p.entity == 1));
        assert!(matches!(rx.try_recv(), Ok(Event::Join(p)) if p.entity == 2));
        assert!(matches!(rx.try_recv(), Ok(Event::Leave(u)) if u == [1; 16]));
    }

    #[test]
    fn chat_reaches_subscribers() {
        let s = Shared::new(Config::default());
        let mut rx = s.subscribe();
        s.broadcast_chat("<a> hi");
        assert!(matches!(rx.try_recv(), Ok(Event::Chat(m)) if &*m == "<a> hi"));
    }
}
