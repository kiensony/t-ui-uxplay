use crate::{
    dacp::Command,
    state::{SEEK_TOLERANCE, Track},
};
use anyhow::Result;
use image::{DynamicImage, ImageFormat};
use std::{
    io::Cursor,
    sync::{Arc, mpsc},
    time::{Duration, Instant},
};
use tokio::sync::watch;

#[cfg_attr(target_os = "linux", path = "media/linux.rs")]
#[cfg_attr(target_os = "macos", path = "media/macos.rs")]
#[cfg_attr(windows, path = "media/windows.rs")]
#[cfg(any(target_os = "linux", target_os = "macos", windows))]
mod platform;

#[cfg(any(windows, test))]
mod recovery;

const PLAYBACK_STALL: Duration = Duration::from_secs(3);
const COMMAND_QUEUE_CAPACITY: usize = 16;

#[derive(Default)]
pub struct Playback {
    previous: Option<(u32, u32, Instant)>,
    advanced_at: Option<Instant>,
}

impl Playback {
    pub fn progress(&mut self, position: u32, duration: u32, at: Instant) {
        if self.previous.is_some_and(|(previous, length, sampled_at)| {
            duration == length
                && position > previous
                && Duration::from_secs(u64::from(position - previous))
                    <= at.saturating_duration_since(sampled_at) + SEEK_TOLERANCE
        }) {
            self.advanced_at = Some(at);
        }
        self.previous = Some((position, duration, at));
    }

    pub fn is_playing(&self, now: Instant, last_audio: Option<Instant>) -> bool {
        self.advanced_at
            .max(last_audio)
            .is_some_and(|at| now.saturating_duration_since(at) < PLAYBACK_STALL)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Target {
    pub stream: u64,
    pub sender: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Event {
    pub target: Target,
    pub command: Command,
}

#[derive(Clone)]
pub struct Artwork {
    pub revision: u64,
    pub image: Arc<DynamicImage>,
}

impl PartialEq for Artwork {
    fn eq(&self, other: &Self) -> bool {
        self.revision == other.revision
    }
}

impl Artwork {
    fn png(&self) -> Option<Vec<u8>> {
        let mut bytes = Cursor::new(Vec::new());
        self.image.write_to(&mut bytes, ImageFormat::Png).ok()?;
        Some(bytes.into_inner())
    }
}

#[derive(Clone, PartialEq)]
pub struct Snapshot {
    pub target: Target,
    pub track: Track,
    pub artwork: Option<Artwork>,
    pub playing: bool,
    pub can_control: bool,
}

impl Snapshot {
    fn controls(&self) -> Option<Target> {
        self.can_control.then_some(self.target)
    }

    fn metadata_changed(&self, previous: Option<&Self>) -> bool {
        previous.is_none_or(|old| old.track != self.track || old.artwork != self.artwork)
    }
}

pub struct Client {
    updates: watch::Sender<Option<Snapshot>>,
    events: mpsc::Receiver<Event>,
    diagnostic: watch::Receiver<Option<String>>,
}

impl Client {
    pub fn publish(&self, snapshot: Option<Snapshot>) {
        self.updates.send_if_modified(|current| {
            if *current == snapshot {
                return false;
            }
            *current = snapshot;
            true
        });
    }

    pub fn events(&self) -> impl Iterator<Item = Event> + '_ {
        self.events.try_iter().take(COMMAND_QUEUE_CAPACITY)
    }

    pub fn diagnostic(&self) -> Option<String> {
        self.diagnostic.borrow().clone()
    }
}

struct Source {
    updates: watch::Receiver<Option<Snapshot>>,
    events: mpsc::SyncSender<Event>,
    #[cfg(any(windows, test))]
    diagnostic: watch::Sender<Option<String>>,
}

fn channel() -> (Client, Source) {
    let (updates, feed) = watch::channel(None);
    let (actions, events) = mpsc::sync_channel(COMMAND_QUEUE_CAPACITY);
    let (_report, diagnostic) = watch::channel(None);
    (
        Client {
            updates,
            events,
            diagnostic,
        },
        Source {
            updates: feed,
            events: actions,
            #[cfg(any(windows, test))]
            diagnostic: _report,
        },
    )
}

pub fn run(terminal: impl FnOnce(Client) -> Result<()> + Send + 'static) -> Result<()> {
    let (client, source) = channel();
    #[cfg(target_os = "macos")]
    return platform::run(terminal, client, source);

    #[cfg(not(target_os = "macos"))]
    {
        #[cfg(any(target_os = "linux", windows))]
        let worker = std::thread::Builder::new()
            .name("native-media".into())
            .spawn(move || platform::run(source))
            .ok();
        #[cfg(not(any(target_os = "linux", windows)))]
        drop(source);

        let result = terminal(client);
        #[cfg(any(target_os = "linux", windows))]
        if let Some(worker) = worker {
            let _ = worker.join();
        }
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    #[test]
    fn repeated_progress_does_not_keep_a_paused_stream_playing() {
        let now = Instant::now();
        let mut playback = Playback::default();
        playback.progress(18, 60, now);
        assert!(!playback.is_playing(now, None));
        playback.progress(19, 60, now + Duration::from_secs(1));
        assert!(playback.is_playing(now + Duration::from_secs(1), None));
        playback.progress(19, 60, now + Duration::from_secs(3));
        assert!(!playback.is_playing(now + Duration::from_secs(4), None));

        playback.progress(12, 60, now + Duration::from_secs(5));
        assert!(!playback.is_playing(now + Duration::from_secs(5), None));
        playback.progress(13, 60, now + Duration::from_secs(6));
        assert!(playback.is_playing(now + Duration::from_secs(6), None));
    }

    #[test]
    fn recent_pcm_detects_playback_without_progress_including_silent_audio() {
        let now = Instant::now();
        let playback = Playback::default();
        assert!(playback.is_playing(now + Duration::from_millis(2999), Some(now)));
        assert!(!playback.is_playing(now + Duration::from_secs(3), Some(now)));
        assert!(playback.is_playing(
            now + Duration::from_secs(4),
            Some(now + Duration::from_secs(4))
        ));
    }

    #[test]
    fn a_forward_seek_does_not_restart_the_playback_clock() {
        let now = Instant::now();
        let mut playback = Playback::default();
        playback.progress(10, 120, now);
        playback.progress(70, 120, now + Duration::from_secs(1));
        assert!(!playback.is_playing(now + Duration::from_secs(1), None));
        playback.progress(71, 120, now + Duration::from_secs(2));
        assert!(playback.is_playing(now + Duration::from_secs(2), None));
    }
}
