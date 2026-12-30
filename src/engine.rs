//! Joins the microphone, the room and the game's push-to-talk key; works without the window.
use crate::{
    audio::{self, Audio, Frame, Inbox},
    config::Config,
    keys::{Key, Ptt},
    net::{self, Friend, RoomCode, Status, Targets},
};
use anyhow::{Context, Result};
use std::{
    sync::{
        Arc, Mutex, MutexGuard, PoisonError,
        atomic::{AtomicBool, AtomicU64, Ordering::Relaxed},
    },
    thread,
    time::{Duration, Instant},
};
use tokio::{
    runtime::Runtime,
    sync::{mpsc, watch},
    task::JoinHandle,
    time,
};

struct Room {
    outgoing: mpsc::Sender<(Targets, Frame)>,
    status: watch::Receiver<Status>,
}

/// What the audio callback and the push-to-talk thread read.
struct Live {
    config: Config,
    room: Option<Room>,
}

struct Shared {
    live: Mutex<Live>,
    inbox: Arc<Inbox>,
    /// Whom the last microphone frame was sent to.
    talking: AtomicU64,
    stop: AtomicBool,
}

impl Shared {
    fn live(&self) -> MutexGuard<'_, Live> {
        self.live.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Sends a microphone frame to the friends whose keys are held.
    fn on_frame(&self, frame: &Frame) {
        let live = self.live();
        let targets = match &live.room {
            Some(room) => targets(&live.config, &room.status.borrow().friends, |key| {
                key.held()
            }),
            None => 0,
        };
        self.talking.store(targets, Relaxed);
        if targets != 0
            && let Some(room) = &live.room
        {
            // A full queue means that the network is behind; late voice is useless.
            let _ = room.outgoing.try_send((targets, *frame));
        }
    }

    /// Holds the game's key while friends speak, until the app stops.
    fn watch_friends(&self) {
        let mut ptt: Option<(Key, Ptt)> = None;
        while !self.stop.load(Relaxed) {
            let (key, my_volume) = {
                let Live { config, room } = &*self.live();
                let mut volumes = [100; net::ROOM_SIZE];
                for friend in room.iter().flat_map(|r| r.status.borrow().friends.clone()) {
                    volumes[friend.slot] = config.volume(&friend.name);
                }
                self.inbox.set_volumes(volumes);
                let my_volume = if config.mute_me {
                    config.my_volume
                } else {
                    100
                };
                (config.game_ptt, my_volume)
            };
            if ptt.as_ref().map(|(key, _)| *key) != key {
                // The old key is released before the new one is used.
                drop(ptt.take());
                ptt = key.map(|key| (key, Ptt::new(key)));
            }
            let friends_speaking = self.inbox.active() != 0;
            let only_me = match &mut ptt {
                Some((_, ptt)) => ptt.tick(friends_speaking, Instant::now()),
                None => !friends_speaking,
            };
            self.inbox
                .set_mic_volume(if only_me { 100 } else { my_volume });
            thread::sleep(Duration::from_millis(5));
        }
    }
}

fn targets(config: &Config, friends: &[Friend], held: impl Fn(Key) -> bool) -> Targets {
    if friends.is_empty() {
        return 0;
    }
    if held(config.talk_to_all) {
        return net::EVERYONE;
    }
    friends
        .iter()
        .filter(|f| config.friends.get(&f.name).is_some_and(|key| held(*key)))
        .fold(0, |all, f| all | 1 << f.slot)
}

/// Who is talking right now, as text; `None` = nobody.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Voices {
    /// The friends I talk through.
    pub mine: Option<String>,
    /// The friends who talk through me.
    pub friends: Option<String>,
}

fn names(friends: &[Friend], who: Targets) -> Option<String> {
    let names: Vec<_> = friends
        .iter()
        .filter(|f| who & 1 << f.slot != 0)
        .map(|f| f.name.as_str())
        .collect();
    match names.len() {
        0 => None,
        n if n > 1 && n == friends.len() => Some("everyone".into()),
        _ => Some(names.join(", ")),
    }
}

pub struct Engine {
    shared: Arc<Shared>,
    audio: Option<Audio>,
    /// The current room's task, or the last one while it is still leaving.
    room_task: Option<JoinHandle<()>>,
    friends_thread: Option<thread::JoinHandle<()>>,
    runtime: Runtime,
}

impl Engine {
    pub fn new(config: Config) -> Result<Self> {
        let shared = Arc::new(Shared {
            live: Mutex::new(Live { config, room: None }),
            inbox: Arc::new(Inbox::new(net::ROOM_SIZE)),
            talking: AtomicU64::new(0),
            stop: AtomicBool::new(false),
        });
        let friends_thread = {
            let shared = shared.clone();
            thread::Builder::new()
                .name("friends".into())
                .spawn(move || shared.watch_friends())?
        };
        Ok(Self {
            shared,
            audio: None,
            room_task: None,
            friends_thread: Some(friends_thread),
            runtime: Runtime::new().context("Could not start the network")?,
        })
    }

    /// Applies new keys at once. A new microphone needs `start_audio`, a new name needs `enter`.
    pub fn set_config(&self, config: Config) {
        self.shared.live().config = config;
    }

    pub fn start_audio(&mut self) -> Result<()> {
        self.audio = None;
        let (mic, output) = {
            let config = &self.shared.live().config;
            (config.mic.clone(), config.output.clone())
        };
        let shared = self.shared.clone();
        self.audio = Some(audio::start(
            &mic,
            &output,
            self.shared.inbox.clone(),
            move |frame| shared.on_frame(frame),
        )?);
        Ok(())
    }

    pub fn audio_works(&self) -> bool {
        self.audio.as_ref().is_some_and(|audio| !audio.failed())
    }

    pub fn enter(&mut self, room: RoomCode) {
        self.leave();
        let (status_tx, status) = watch::channel(Status::default());
        // 200 ms of voice.
        let (outgoing, outgoing_rx) = mpsc::channel(20);
        let name = self.shared.live().config.name.clone();
        let inbox = self.shared.inbox.clone();
        let previous = self.room_task.take();
        self.room_task = Some(self.runtime.spawn(async move {
            if let Some(previous) = previous {
                let _ = previous.await;
            }
            if let Err(e) = net::run(room, name, outgoing_rx, inbox, status_tx.clone()).await {
                status_tx.send_replace(Status {
                    problem: Some(format!("{e:#}")),
                    ..Status::default()
                });
            }
        }));
        self.shared.live().room = Some(Room { outgoing, status });
    }

    pub fn leave(&self) {
        self.shared.live().room = None;
    }

    /// `None` outside a room.
    pub fn status(&self) -> Option<Status> {
        let live = self.shared.live();
        live.room.as_ref().map(|room| room.status.borrow().clone())
    }

    pub fn voices(&self) -> Voices {
        let friends = self.status().unwrap_or_default().friends;
        let talking = self.shared.talking.load(Relaxed);
        Voices {
            mine: names(&friends, if self.audio_works() { talking } else { 0 }),
            friends: names(&friends, self.shared.inbox.active()),
        }
    }
}

impl Drop for Engine {
    fn drop(&mut self) {
        self.audio = None;
        self.leave();
        self.shared.stop.store(true, Relaxed);
        // The thread releases the game's key.
        if let Some(thread) = self.friends_thread.take() {
            let _ = thread.join();
        }
        if let Some(task) = self.room_task.take() {
            let _ = self
                .runtime
                .block_on(async { time::timeout(Duration::from_secs(3), task).await });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn room() -> [Friend; 3] {
        [(0, "Alice"), (3, "Bob"), (5, "Bob")].map(|(slot, name)| Friend {
            slot,
            name: name.into(),
            ping: None,
        })
    }

    #[test]
    fn voices_are_named() {
        assert_eq!(names(&room(), 0), None);
        assert_eq!(names(&room(), 1 << 9), None, "left the room");
        assert_eq!(names(&room(), 1 | 1 << 3).as_deref(), Some("Alice, Bob"));
        assert_eq!(names(&room(), net::EVERYONE).as_deref(), Some("everyone"));
        assert_eq!(names(&room()[..1], net::EVERYONE).as_deref(), Some("Alice"));
    }

    #[test]
    fn targets_follow_the_held_keys() {
        let bob: Key = "F9".parse().unwrap();
        let mut config = Config::default();
        config.friends.insert("Bob".into(), bob);
        config.friends.insert("Offline".into(), bob);
        let room = room();
        assert_eq!(targets(&config, &room, |_| false), 0);
        assert_eq!(targets(&config, &room, |k| k == bob), 1 << 3 | 1 << 5);
        assert_eq!(targets(&config, &room, |k| k == Key::F8), net::EVERYONE);
        assert_eq!(targets(&config, &room, |_| true), net::EVERYONE);
        assert_eq!(targets(&config, &[], |_| true), 0);
    }
}
