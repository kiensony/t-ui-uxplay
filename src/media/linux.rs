use super::{Artwork, Command, Event, Snapshot, Source};
use mpris_server::{Metadata, PlaybackStatus, Player, TrackId};
use reqwest::Url;
use std::{cell::Cell, io::Write, rc::Rc, sync::mpsc::SyncSender, time::Duration};
use tempfile::NamedTempFile;
use tokio::{
    runtime::Builder,
    task::{JoinHandle, LocalSet},
    time::timeout,
};

const BUS_TIMEOUT: Duration = Duration::from_secs(2);

pub(super) fn run(mut source: Source) {
    let Ok(runtime) = Builder::new_current_thread().enable_time().build() else {
        return;
    };
    let bus_suffix = format!("t_ui_uxplay.instance{}", std::process::id());
    LocalSet::new().block_on(&runtime, async {
        let mut active: Option<Published> = None;
        while source.updates.changed().await.is_ok() {
            let update = source.updates.borrow_and_update().clone();
            if active.as_ref().is_some_and(|old| {
                update.as_ref().map(|new| new.target.stream) != Some(old.snapshot.target.stream)
            }) && let Some(old) = active.take()
            {
                old.close().await;
            }
            let Some(snapshot) = update else { continue };
            if let Some(published) = &mut active {
                if !matches!(
                    timeout(BUS_TIMEOUT, published.update(snapshot)).await,
                    Ok(Ok(()))
                ) && let Some(old) = active.take()
                {
                    old.close().await;
                }
            } else if let Ok(Ok(player)) = timeout(
                BUS_TIMEOUT,
                Published::open(&bus_suffix, &source.events, snapshot),
            )
            .await
            {
                active = Some(player);
            }
        }
        if let Some(old) = active {
            old.close().await;
        }
    });
}

struct Published {
    player: Player,
    runner: JoinHandle<()>,
    target: Rc<Cell<Option<super::Target>>>,
    snapshot: Snapshot,
    artwork: Option<NamedTempFile>,
    track_number: u64,
}

impl Published {
    async fn open(
        bus_suffix: &str,
        events: &SyncSender<Event>,
        snapshot: Snapshot,
    ) -> anyhow::Result<Self> {
        let artwork = snapshot.artwork.as_ref().and_then(save_artwork);
        let player = Player::builder(bus_suffix)
            .identity("t-ui-uxplay")
            .metadata(metadata(&snapshot, artwork.as_ref(), 1)?)
            .playback_status(playback_status(snapshot.playing))
            .can_play(snapshot.can_control)
            .can_pause(snapshot.can_control)
            .can_go_next(snapshot.can_control)
            .can_go_previous(snapshot.can_control)
            .build()
            .await?;
        let target = Rc::new(Cell::new(snapshot.controls()));
        let callback = |command| {
            let target = target.clone();
            let events = events.clone();
            move |_: &Player| {
                if let Some(target) = target.get() {
                    let _ = events.try_send(Event { target, command });
                }
            }
        };
        player.connect_play(callback(Command::Play));
        player.connect_pause(callback(Command::Pause));
        player.connect_play_pause(callback(Command::PlayPause));
        player.connect_next(callback(Command::Next));
        player.connect_previous(callback(Command::Previous));
        let runner = tokio::task::spawn_local(player.run());
        Ok(Self {
            player,
            runner,
            target,
            snapshot,
            artwork,
            track_number: 1,
        })
    }

    async fn update(&mut self, next: Snapshot) -> anyhow::Result<()> {
        if self.snapshot.controls() != next.controls() {
            self.target.set(next.controls());
        }
        if self.snapshot.can_control != next.can_control {
            // MPRIS CanControl is constant for the service. The individual
            // capabilities tell clients when DACP is available.
            self.player.set_can_play(next.can_control).await?;
            self.player.set_can_pause(next.can_control).await?;
            self.player.set_can_go_next(next.can_control).await?;
            self.player.set_can_go_previous(next.can_control).await?;
        }
        if self.snapshot.playing != next.playing {
            self.player
                .set_playback_status(playback_status(next.playing))
                .await?;
        }
        if next.metadata_changed(Some(&self.snapshot)) {
            if self.snapshot.track != next.track {
                self.track_number += 1;
            }
            let changed_artwork = (next.artwork != self.snapshot.artwork)
                .then(|| next.artwork.as_ref().and_then(save_artwork));
            let artwork = changed_artwork.as_ref().unwrap_or(&self.artwork);
            self.player
                .set_metadata(metadata(&next, artwork.as_ref(), self.track_number)?)
                .await?;
            if let Some(artwork) = changed_artwork {
                self.artwork = artwork;
            }
        }
        self.snapshot = next;
        Ok(())
    }

    async fn close(self) {
        self.target.set(None);
        self.runner.abort();
        let _ = self.runner.await;
    }
}

fn playback_status(playing: bool) -> PlaybackStatus {
    if playing {
        PlaybackStatus::Playing
    } else {
        PlaybackStatus::Paused
    }
}

fn save_artwork(artwork: &Artwork) -> Option<NamedTempFile> {
    let bytes = artwork.png()?;
    let mut file = tempfile::Builder::new()
        .prefix("t-ui-uxplay-")
        .suffix(".png")
        .tempfile()
        .ok()?;
    file.write_all(&bytes).ok()?;
    Some(file)
}

fn metadata(
    snapshot: &Snapshot,
    artwork: Option<&NamedTempFile>,
    number: u64,
) -> anyhow::Result<Metadata> {
    let track = &snapshot.track;
    let id = format!(
        "/io/github/t_ui_uxplay/track/{}/{number}",
        snapshot.target.stream
    );
    let mut metadata = Metadata::builder()
        .trackid(TrackId::try_from(id.as_str())?)
        .title(track.display_title());
    if !track.artist.is_empty() {
        metadata = metadata.artist([track.artist.as_str()]);
    }
    if !track.album.is_empty() {
        metadata = metadata.album(track.album.as_str());
    }
    if let Some(url) = artwork.and_then(|artwork| Url::from_file_path(artwork.path()).ok()) {
        metadata = metadata.art_url(url.as_str());
    }
    Ok(metadata.build())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{media::Target, state::Track};
    use mpris_server::zbus::{blocking::Connection, blocking::Proxy, zvariant::OwnedValue};
    use std::{collections::HashMap, path::PathBuf, sync::Arc, thread, time::Instant};

    #[test]
    #[ignore = "run inside dbus-run-session"]
    fn private_dbus_media_session() {
        let (client, source) = super::super::channel();
        let worker = thread::spawn(move || run(source));
        let connection = Connection::session().unwrap();
        let dbus = Proxy::new(
            &connection,
            "org.freedesktop.DBus",
            "/org/freedesktop/DBus",
            "org.freedesktop.DBus",
        )
        .unwrap();
        let name = format!(
            "org.mpris.MediaPlayer2.t_ui_uxplay.instance{}",
            std::process::id()
        );
        let registered = || dbus.call::<_, _, bool>("NameHasOwner", &(&name,)).unwrap();
        assert!(!registered());

        let mut song = Snapshot {
            target: Target {
                stream: 1,
                sender: 4,
            },
            track: Track {
                artist: "Test Artist".into(),
                album: "Test Album".into(),
                ..Track::default()
            },
            artwork: Some(Artwork {
                revision: 1,
                image: Arc::new(image::DynamicImage::new_rgb8(2, 2)),
            }),
            playing: true,
            can_control: false,
        };
        client.publish(Some(song.clone()));
        wait_for(registered);
        let root = Proxy::new(
            &connection,
            name.as_str(),
            "/org/mpris/MediaPlayer2",
            "org.mpris.MediaPlayer2",
        )
        .unwrap();
        let player = Proxy::new(
            &connection,
            name.as_str(),
            "/org/mpris/MediaPlayer2",
            "org.mpris.MediaPlayer2.Player",
        )
        .unwrap();
        let capabilities = || {
            ["CanPlay", "CanPause", "CanGoNext", "CanGoPrevious"]
                .map(|property| player.get_property::<bool>(property).unwrap())
        };
        let metadata = || {
            player
                .get_property::<HashMap<String, OwnedValue>>("Metadata")
                .unwrap()
        };
        let property = |metadata: &HashMap<String, OwnedValue>, key| {
            String::try_from(metadata[key].try_clone().unwrap()).unwrap()
        };
        assert_eq!(
            root.get_property::<String>("Identity").unwrap(),
            "t-ui-uxplay"
        );
        assert_eq!(
            player.get_property::<String>("PlaybackStatus").unwrap(),
            "Playing"
        );
        assert_eq!(capabilities(), [false; 4]);
        player.call::<_, _, ()>("Play", &()).unwrap();
        assert_eq!(client.events().next(), None);
        let initial = metadata();
        assert_eq!(property(&initial, "xesam:title"), "AirPlay audio");
        assert_eq!(property(&initial, "xesam:album"), "Test Album");
        assert_eq!(
            Vec::<String>::try_from(initial["xesam:artist"].try_clone().unwrap()).unwrap(),
            ["Test Artist"]
        );
        let first_cover = artwork_path(&property(&initial, "mpris:artUrl"));
        assert_eq!(image::open(&first_cover).unwrap().width(), 2);

        song.target.sender += 1;
        song.can_control = true;
        song.playing = false;
        song.track.title = "Next Song".into();
        song.artwork = Some(Artwork {
            revision: 2,
            image: Arc::new(image::DynamicImage::new_rgb8(3, 3)),
        });
        client.publish(Some(song.clone()));
        wait_for(|| capabilities() == [true; 4]);
        wait_for(|| property(&metadata(), "xesam:title") == "Next Song");
        assert_eq!(
            player.get_property::<String>("PlaybackStatus").unwrap(),
            "Paused"
        );
        assert!(registered());
        let next_cover = artwork_path(&property(&metadata(), "mpris:artUrl"));
        assert_ne!(first_cover, next_cover);
        assert_eq!(image::open(&next_cover).unwrap().width(), 3);
        wait_for(|| !first_cover.exists());
        for (method, command) in [
            ("Play", Command::Play),
            ("Pause", Command::Pause),
            ("PlayPause", Command::PlayPause),
            ("Next", Command::Next),
            ("Previous", Command::Previous),
        ] {
            player.call::<_, _, ()>(method, &()).unwrap();
            assert_eq!(
                client.events().next(),
                Some(Event {
                    target: song.target,
                    command
                })
            );
        }

        song.can_control = false;
        client.publish(Some(song.clone()));
        wait_for(|| capabilities() == [false; 4]);
        player.call::<_, _, ()>("PlayPause", &()).unwrap();
        assert_eq!(client.events().next(), None);
        assert!(registered());

        client.publish(None);
        wait_for(|| !registered() && !next_cover.exists());
        song.target.stream += 1;
        client.publish(Some(song));
        wait_for(registered);
        let final_cover = artwork_path(&property(&metadata(), "mpris:artUrl"));
        drop(client);
        worker.join().unwrap();
        wait_for(|| !registered() && !final_cover.exists());
    }

    fn artwork_path(url: &str) -> PathBuf {
        Url::parse(url).unwrap().to_file_path().unwrap()
    }

    fn wait_for(mut condition: impl FnMut() -> bool) {
        let deadline = Instant::now() + Duration::from_secs(3);
        while !condition() {
            assert!(Instant::now() < deadline, "timed out waiting for MPRIS");
            thread::sleep(Duration::from_millis(10));
        }
    }
}
