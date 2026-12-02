use super::{Event, Snapshot, Source};
use std::{
    fmt::Display,
    sync::mpsc::SyncSender,
    time::{Duration, Instant},
};

const FIRST_RETRY: Duration = Duration::from_millis(250);
const MAX_RETRY: Duration = Duration::from_secs(8);

// The shell can reject cover art while accepting playback, buttons, and text.
// Retain the encoded stream and retry only the optional display update.
pub(super) struct ThumbnailPublication<T> {
    thumbnail: Option<T>,
    next_attempt: Option<Instant>,
    delay: Duration,
}

impl<T> Default for ThumbnailPublication<T> {
    fn default() -> Self {
        Self {
            thumbnail: None,
            next_attempt: None,
            delay: FIRST_RETRY,
        }
    }
}

impl<T> ThumbnailPublication<T> {
    pub(super) fn replace(&mut self, thumbnail: Option<T>, now: Instant) {
        self.thumbnail = thumbnail;
        self.next_attempt = Some(now);
        self.delay = FIRST_RETRY;
    }

    pub(super) fn tick<E>(
        &mut self,
        now: Instant,
        publish: impl FnOnce(&T) -> Result<(), E>,
    ) -> Option<Result<(), E>> {
        if now < self.next_attempt? {
            return None;
        }
        let result = self.thumbnail.as_ref().map_or(Ok(()), publish);
        if result.is_ok() {
            self.thumbnail = None;
            self.next_attempt = None;
        } else {
            self.next_attempt = Some(now + self.delay);
            self.delay = (self.delay * 2).min(MAX_RETRY);
        }
        Some(result)
    }
}

pub(super) trait Session {
    type Error: Display;

    fn apply(
        &mut self,
        next: Option<&Snapshot>,
        previous: Option<&Snapshot>,
        events: &SyncSender<Event>,
    ) -> Result<(), Self::Error>;
}

pub(super) struct Recovery<S> {
    pub(super) session: Option<S>,
    published: Option<Snapshot>,
    retry_at: Option<Instant>,
    delay: Duration,
}

impl<S> Default for Recovery<S> {
    fn default() -> Self {
        Self {
            session: None,
            published: None,
            retry_at: None,
            delay: FIRST_RETRY,
        }
    }
}

impl<S: Session> Recovery<S> {
    // Return false as soon as the terminal drops the publisher, even during backoff.
    pub(super) fn tick(
        &mut self,
        source: &mut Source,
        now: Instant,
        open: impl FnOnce() -> Result<S, S::Error>,
    ) -> bool {
        let Ok(changed) = source.updates.has_changed() else {
            return false;
        };
        if self.retry_at.is_some_and(|at| now < at) || (self.session.is_some() && !changed) {
            return true;
        }

        match self.publish(source, open) {
            Ok(()) => {
                if self.retry_at.take().is_some() {
                    source.diagnostic.send_replace(None);
                }
                self.delay = FIRST_RETRY;
            }
            Err(error) => {
                self.session = None;
                self.published = None;
                source
                    .diagnostic
                    .send_replace(Some(format!("Windows media controls: {error}")));
                self.retry_at = Some(now + self.delay);
                self.delay = (self.delay * 2).min(MAX_RETRY);
            }
        }
        true
    }

    fn publish(
        &mut self,
        source: &mut Source,
        open: impl FnOnce() -> Result<S, S::Error>,
    ) -> Result<(), S::Error> {
        let session = match &mut self.session {
            Some(session) => session,
            None => self.session.insert(open()?),
        };
        // A new session needs a full replay even when the failed update was already read.
        let latest = source.updates.borrow_and_update().clone();
        session.apply(latest.as_ref(), self.published.as_ref(), &source.events)?;
        self.published = latest;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::media::{Target, channel};

    #[derive(Default)]
    struct Player {
        applied: Vec<(Option<Target>, Option<Target>)>,
        fail_update: bool,
    }

    impl Session for Player {
        type Error = &'static str;

        fn apply(
            &mut self,
            next: Option<&Snapshot>,
            previous: Option<&Snapshot>,
            _: &SyncSender<Event>,
        ) -> Result<(), Self::Error> {
            if self.fail_update {
                return Err("update failed");
            }
            self.applied
                .push((next.map(|s| s.target), previous.map(|s| s.target)));
            Ok(())
        }
    }

    fn song(stream: u64) -> Snapshot {
        Snapshot {
            target: Target { stream, sender: 2 },
            track: Default::default(),
            artwork: None,
            playing: true,
            can_control: true,
        }
    }

    #[test]
    fn retries_initialization_and_replays_the_latest_snapshot_after_a_failed_update() {
        let (client, mut source) = channel();
        let mut worker = Recovery::<Player>::default();
        let now = Instant::now();
        client.publish(Some(song(1)));
        worker.tick(&mut source, now, || Err("init failed"));
        assert!(client.diagnostic().unwrap().contains("init failed"));
        client.publish(Some(song(2)));
        worker.tick(&mut source, now, || panic!("retry before deadline"));
        let later = now + Duration::from_secs(60);
        worker.tick(&mut source, later, || Ok(Player::default()));
        let player = worker.session.as_mut().unwrap();
        assert_eq!(player.applied, [(Some(song(2).target), None)]);
        assert!(client.diagnostic().is_none());
        player.fail_update = true;
        client.publish(Some(song(3)));
        worker.tick(&mut source, later, || {
            panic!("session should still be active")
        });
        assert!(client.diagnostic().unwrap().contains("update failed"));
        assert!(worker.session.is_none());
        worker.tick(&mut source, later + Duration::from_secs(60), || {
            Ok(Player::default())
        });
        assert_eq!(
            worker.session.unwrap().applied,
            [(Some(song(3).target), None)]
        );
        assert!(client.diagnostic().is_none());
    }

    #[test]
    fn disconnection_during_backoff_cancels_retry() {
        let (client, mut source) = channel();
        let mut worker = Recovery::<Player>::default();
        let now = Instant::now();
        assert!(worker.tick(&mut source, now, || Err("init failed")));
        drop(client);
        assert!(!worker.tick(&mut source, now, || panic!("retry after shutdown")));
    }

    #[test]
    fn thumbnail_retries_without_new_metadata_and_discards_superseded_artwork() {
        let mut thumbnail = ThumbnailPublication::default();
        let now = Instant::now();
        thumbnail.replace(Some("first"), now);
        assert_eq!(thumbnail.tick(now, |_| Err("busy")), Some(Err("busy")));
        assert_eq!(
            thumbnail.tick(now, |_| panic!("early retry")),
            None::<Result<(), ()>>
        );
        let next = now + Duration::from_millis(250);
        assert_eq!(
            thumbnail.tick(next, |cover| {
                assert_eq!(*cover, "first");
                Ok::<_, ()>(())
            }),
            Some(Ok(()))
        );
        assert_eq!(
            thumbnail.tick(next, |_| panic!("republished accepted cover")),
            None::<Result<(), ()>>
        );
        thumbnail.replace(Some("second"), next);
        assert_eq!(thumbnail.tick(next, |_| Err("busy")), Some(Err("busy")));
        thumbnail.replace(Some("third"), next);
        assert_eq!(
            thumbnail.tick(next, |cover| {
                assert_eq!(*cover, "third");
                Err("busy")
            }),
            Some(Err("busy"))
        );
        thumbnail.replace(None, next);
        assert_eq!(
            thumbnail.tick(next, |_| panic!("published obsolete cover")),
            Some(Ok::<_, ()>(()))
        );
        assert_eq!(
            thumbnail.tick(next + Duration::from_secs(8), |_| panic!(
                "revived obsolete cover"
            )),
            None::<Result<(), ()>>
        );
    }

    #[test]
    fn repeated_failures_back_off_to_a_cap_and_recovery_resets_the_delay() {
        let (client, mut source) = channel();
        let mut worker = Recovery::<Player>::default();
        let mut at = Instant::now();
        for millis in [250, 500, 1000, 2000, 4000, 8000, 8000] {
            let mut attempted = false;
            worker.tick(&mut source, at, || {
                attempted = true;
                Err("init failed")
            });
            assert!(attempted);
            at += Duration::from_millis(millis);
            worker.tick(&mut source, at - Duration::from_millis(1), || {
                panic!("early retry")
            });
        }
        worker.tick(&mut source, at, || Ok(Player::default()));
        worker.session.as_mut().unwrap().fail_update = true;
        client.publish(Some(song(1)));
        worker.tick(&mut source, at, || panic!("active session"));
        client.publish(None);
        worker.tick(&mut source, at + Duration::from_millis(250), || {
            Ok(Player::default())
        });
        assert_eq!(worker.session.unwrap().applied, [(None, None)]);
        assert!(client.diagnostic().is_none());
    }
}
