mod app;
mod dacp;
mod discord;
mod equalizer;
mod lyrics;
mod media;
mod receiver;
mod settings;
mod spectrum;
mod state;
mod terminal;
mod ui;

#[cfg(test)]
mod acceptance;

use anyhow::{Context, Result, bail};
use app::App;
use clap::Parser;
use crossterm::event::{self, Event};
use receiver::{LogEvent, Receiver};
use settings::{Overrides, Store};
#[cfg(unix)]
use signal_hook::{
    consts::signal::{SIGHUP, SIGINT, SIGTERM},
    flag,
};
use state::{Player, PresenceStatus};
#[cfg(unix)]
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use std::{
    path::PathBuf,
    time::{Duration, Instant},
};
use terminal::PlayerTerminal;
use ui::Action;

#[derive(Parser)]
#[command(version, about)]
struct Options {
    /// Name shown in the sender's AirPlay audio picker
    #[arg(long, value_parser = receiver_name)]
    name: Option<String>,

    /// UxPlay executable or path. Defaults to the bundled receiver, then PATH.
    #[arg(long)]
    uxplay: Option<PathBuf>,

    /// Application ID from the Discord Developer Portal
    #[arg(long, value_parser = application_id)]
    discord_app_id: Option<String>,

    /// Skip online lyrics lookups through LRCLIB
    #[arg(long)]
    no_online_lyrics: bool,
}

fn receiver_name(value: &str) -> Result<String, &'static str> {
    if value.chars().any(char::is_control) {
        return Err("Speaker names cannot contain control characters");
    }
    let value = value.trim();
    if value.is_empty() || value.starts_with('-') {
        return Err("Enter a speaker name without a leading hyphen");
    }
    if value.len() > 50 {
        return Err("Speaker names can use up to 50 UTF-8 bytes");
    }
    Ok(value.to_owned())
}

fn application_id(value: &str) -> Result<String, &'static str> {
    if value.bytes().all(|byte| byte.is_ascii_digit())
        && value.parse::<u64>().is_ok_and(|id| id != 0)
    {
        Ok(value.to_owned())
    } else {
        Err("Use the numeric Discord application ID")
    }
}

fn main() -> Result<()> {
    let options = Options::parse();
    media::run(move |media| run_terminal(options, media))
}

fn run_terminal(options: Options, media: media::Client) -> Result<()> {
    #[cfg(unix)]
    let stop = {
        let stop = Arc::new(AtomicBool::new(false));
        for signal in [SIGINT, SIGTERM, SIGHUP] {
            flag::register(signal, stop.clone())?;
        }
        stop
    };
    let mut terminal = PlayerTerminal::open()?;
    let settings = Store::load(Overrides {
        name: options.name,
        no_online_lyrics: options.no_online_lyrics,
        discord_app_id: options.discord_app_id,
    });
    let mut app = App::new(settings, options.uxplay, Instant::now())?;
    let discord = discord::Worker::spawn()?;

    let mut sharing = Sharing {
        artwork: discord::Artwork::spawn().ok(),
        ..Sharing::default()
    };
    let mut dragged_column = None;
    loop {
        #[cfg(unix)]
        if stop.load(Ordering::Relaxed) {
            break;
        }
        let now = Instant::now();
        app.poll(now);
        media.publish(app.session.media_snapshot(now));
        for event in media.events() {
            app.native_transport(event);
        }
        if let Some(dialog) = &mut app.dialog {
            dialog.media_error = media.diagnostic();
        }
        sharing.sync(
            &mut app.session.player,
            &discord,
            app.settings.discord_app_id(),
            now,
        );
        let screen = terminal.draw(
            &app.session.player,
            app.settings.name(),
            now,
            app.dialog.as_ref(),
            app.settings.saved.palette,
        )?;
        let frame_ms = if app.session.player.visualizer.is_some() {
            42
        } else {
            100
        };
        if !event::poll(Duration::from_millis(frame_ms))? {
            continue;
        }
        let action = match event::read()? {
            Event::Key(key) => {
                dragged_column = None;
                screen.key(key)
            }
            Event::Mouse(mouse) => screen.mouse(mouse, &mut dragged_column),
            Event::Resize(..) => {
                dragged_column = None;
                terminal.resized()?;
                None
            }
            Event::Paste(text) => {
                if let Some(dialog) = &mut app.dialog {
                    dialog.insert_text(&text);
                }
                None
            }
            _ => None,
        };
        match action {
            Some(Action::Quit) => break,
            Some(Action::Transport(command)) => app.transport(command),
            Some(Action::OpenSettings) => app.open_settings(),
            Some(Action::OpenEqualizer) => app.open_equalizer(),
            Some(Action::RetryReceiver) => app.retry_receiver(Instant::now()),
            Some(Action::Settings(input)) => app.settings_input(input, Instant::now()),
            Some(Action::Discord) => {
                sharing.enabled = !sharing.enabled;
            }
            Some(Action::CycleVisualizer) => app.session.player.cycle_visualizer(),
            Some(Action::Scroll(delta)) => {
                let offset = screen
                    .scroll_top
                    .saturating_add_signed(isize::from(delta))
                    .min(screen.scroll_max);
                if screen.scroll_max > 0 {
                    app.session.player.scroll_lyrics(offset, now);
                }
            }
            Some(Action::AdjustLyricSync(delta_ms)) => {
                app.session.player.adjust_lyric_sync(delta_ms)
            }
            None => {}
        }
    }
    Ok(())
}

#[derive(Default)]
struct Session {
    player: Player,
    diagnostic: Option<String>,
    // A sender can temporarily withdraw its DACP credentials during a stream.
    sender_id: Option<String>,
    credentials: Option<dacp::Credentials>,
    transport_revision: u64,
    stream_revision: u64,
    playback: Option<media::Playback>,
    last_audio: Option<Instant>,
}

impl Session {
    fn poll_receiver(
        &mut self,
        receiver: &mut Receiver,
        dacp: &dacp::Worker,
        now: Instant,
    ) -> Result<Option<Instant>> {
        let exit = receiver
            .exit_status()
            .context("Could not check UxPlay status")?;
        let mut progress = None;
        let mut advertised = None;
        for log in receiver.logs.try_iter() {
            match log.event {
                LogEvent::LiveEqualizer => receiver.live_equalizer = true,
                LogEvent::Ready => {
                    self.player.ready = true;
                    advertised.get_or_insert(log.received_at);
                }
                LogEvent::Connected => {
                    self.player.sender_connected = true;
                    self.player.connected = true;
                }
                LogEvent::StreamStarted => {
                    self.player.sender_connected = true;
                    self.start_stream(dacp);
                    receiver.spectrum.clear();
                }
                LogEvent::StreamStopped | LogEvent::Disconnected => {
                    if log.event == LogEvent::Disconnected {
                        self.player.sender_connected = false;
                    }
                    self.stop_stream(dacp, now);
                    receiver.spectrum.clear();
                    progress = None;
                }
                LogEvent::Progress(position, duration) => {
                    if let Some(playback) = &mut self.playback {
                        playback.progress(position, duration, log.received_at);
                    }
                    progress = Some((position, duration, log.received_at, log.wall_time));
                }
                LogEvent::Diagnostic(message) => self.diagnostic = Some(message),
            }
        }

        if let Some(status) = exit {
            // Drain any diagnostic written just before the process went away.
            while let Ok(log) = receiver.logs.recv_timeout(Duration::from_millis(30)) {
                if let LogEvent::Diagnostic(message) = log.event {
                    self.diagnostic = Some(message);
                }
            }
            self.stop_stream(dacp, now);
            let detail = self
                .diagnostic
                .as_deref()
                .unwrap_or("Check the installed UxPlay binary, GStreamer, and the mDNS service");
            bail!("UxPlay exited ({status}). {detail}");
        }

        if self.player.connected {
            // Export writes can reach disk before their connection log is delivered.
            if let Some(credentials) = receiver.exports.credentials()
                && self.set_credentials(dacp, credentials, now)
            {
                // Queued samples may belong to the outgoing sender.
                progress = None;
                receiver.spectrum.clear();
            }
            if let Some(track) = receiver.exports.track() {
                self.player.set_track(track, now);
            }
            if let Some((position, duration, sampled_at, wall_time)) = progress {
                self.player
                    .progress(position, duration, sampled_at, wall_time);
            }
            if let Some(art) = receiver.exports.artwork() {
                self.player.stage_artwork(art, now);
            }
            self.player.settle_artwork(now);
        }

        if let Some((revision, available)) = dacp.take_availability()
            && revision == self.transport_revision
        {
            self.player.transport = available;
        }
        self.last_audio = receiver.spectrum.last_frame();
        Ok(advertised)
    }

    fn reset_receiver(&mut self, dacp: &dacp::Worker, now: Instant) {
        self.stop_stream(dacp, now);
        self.player.ready = false;
        self.player.receiver_error = None;
        self.player.restarting = false;
        self.player.reconnect = false;
        self.player.spectrum = None;
        self.player.sender_connected = false;
        self.diagnostic = None;
    }

    fn start_stream(&mut self, dacp: &dacp::Worker) {
        if self.playback.is_some() && self.credentials.is_some() {
            // A sender can renegotiate audio without rewriting its DACP export.
            self.revise_transport(dacp);
        }
        self.stream_revision += 1;
        self.playback = Some(media::Playback::default());
        self.last_audio = None;
        self.player.connected = true;
    }

    fn stop_stream(&mut self, dacp: &dacp::Worker, now: Instant) {
        self.playback = None;
        self.last_audio = None;
        self.sender_id = None;
        self.player.disconnect(now);
        self.set_credentials(dacp, None, now);
    }

    fn media_target(&self) -> media::Target {
        media::Target {
            stream: self.stream_revision,
            sender: self.transport_revision,
        }
    }

    fn media_snapshot(&self, now: Instant) -> Option<media::Snapshot> {
        let playing = self.playing(now)?;
        Some(media::Snapshot {
            target: self.media_target(),
            track: self.player.track.clone().unwrap_or_default(),
            artwork: self.player.artwork.as_ref().map(|image| media::Artwork {
                revision: self.player.artwork_revision,
                image: image.clone(),
            }),
            playing,
            can_control: self.player.transport,
        })
    }

    fn playing(&self, now: Instant) -> Option<bool> {
        self.playback
            .as_ref()
            .map(|playback| playback.is_playing(now, self.last_audio))
    }

    fn native_command(&self, event: media::Event) -> Option<dacp::Command> {
        (self.playback.is_some() && self.player.transport && event.target == self.media_target())
            .then_some(event.command)
    }

    fn set_credentials(
        &mut self,
        worker: &dacp::Worker,
        credentials: Option<dacp::Credentials>,
        now: Instant,
    ) -> bool {
        if self.credentials == credentials {
            return false;
        }
        let mut sender_changed = false;
        if let Some(next) = &credentials {
            sender_changed = self
                .sender_id
                .as_ref()
                .is_some_and(|id| !dacp::same_sender_id(id, &next.id));
            self.sender_id = Some(next.id.clone());
        }
        if sender_changed {
            self.player.clear_track(now);
            if let Some(playback) = &mut self.playback {
                *playback = media::Playback::default();
            }
        }
        self.credentials = credentials;
        self.revise_transport(worker);
        sender_changed
    }

    fn revise_transport(&mut self, worker: &dacp::Worker) {
        self.player.transport = false;
        self.transport_revision += 1;
        worker.session(self.transport_revision, self.credentials.clone());
    }
}

#[derive(Default)]
struct Sharing {
    enabled: bool,
    submitted: discord::Desired,
    revision: u64,
    artwork: Option<discord::Artwork>,
}

impl Sharing {
    fn sync(
        &mut self,
        player: &mut Player,
        worker: &discord::Worker,
        application_id: Option<&str>,
        now: Instant,
    ) {
        let application_id = application_id.filter(|_| self.enabled);
        let track = application_id
            .and(player.track.as_ref())
            .filter(|track| !track.title.is_empty());
        let cover = self.artwork.as_mut().and_then(|artwork| {
            artwork.cover(track.filter(|_| player.discord == PresenceStatus::Sharing))
        });
        let activity = application_id.map(|_| {
            track.map_or_else(discord::Activity::default, |track| {
                discord::Activity::new(track, player.timing, now, cover)
            })
        });
        let desired = discord::Desired {
            enabled: self.enabled,
            application_id: application_id.map(str::to_owned),
            activity,
        };
        if self.submitted != desired {
            self.revision += 1;
            worker.update(self.revision, desired.clone());
            if !self.enabled {
                player.discord = PresenceStatus::Off;
            } else if self.submitted.application_id != desired.application_id
                || player.discord == PresenceStatus::Off
            {
                player.discord = PresenceStatus::Unavailable;
            }
            self.submitted = desired;
        }
        for (revision, status) in worker.status.try_iter() {
            if revision == self.revision {
                player.discord = status;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(unix)]
    use std::{fs, os::unix::fs::PermissionsExt, thread};

    #[test]
    fn native_commands_require_the_current_stream_and_available_sender() {
        let worker = dacp::Worker::spawn().unwrap();
        let mut session = Session::default();
        let now = Instant::now();
        session.player.connected = true;
        assert!(session.media_snapshot(now).is_none());

        session.start_stream(&worker);
        let initial = session.media_snapshot(now).unwrap();
        assert_eq!(initial.track.display_title(), "AirPlay audio");
        assert!(!initial.playing);
        assert!(!initial.can_control);
        let event = media::Event {
            target: initial.target,
            command: dacp::Command::Pause,
        };
        assert_eq!(session.native_command(event.clone()), None);

        session.set_credentials(&worker, dacp::Credentials::parse(b"AB\n1234\n"), now);
        session.player.transport = true;
        let first_sender = media::Event {
            target: session.media_target(),
            ..event
        };
        assert_eq!(
            session.native_command(first_sender.clone()),
            Some(dacp::Command::Pause)
        );

        session.set_credentials(&worker, dacp::Credentials::parse(b"AC\n6789\n"), now);
        assert!(!session.media_snapshot(now).unwrap().can_control);
        session.player.transport = true;
        assert_eq!(session.native_command(first_sender), None);
        let second_sender = media::Event {
            target: session.media_target(),
            ..event
        };
        session.player.transport = false;
        assert_eq!(session.native_command(second_sender.clone()), None);

        session.reset_receiver(&worker, now);
        assert!(session.media_snapshot(now).is_none());
        session.start_stream(&worker);
        session.set_credentials(&worker, dacp::Credentials::parse(b"AC\n6789\n"), now);
        session.player.transport = true;
        assert_eq!(session.native_command(second_sender), None);
        assert_eq!(session.native_command(event), None);
        assert_ne!(session.media_target().stream, initial.target.stream);
    }

    #[test]
    fn audio_setup_keeps_early_track_data_until_the_sender_changes() {
        let worker = dacp::Worker::spawn().unwrap();
        let now = Instant::now();
        let mut session = Session::default();
        session.player.connected = true;
        session.set_credentials(&worker, dacp::Credentials::parse(b"AB\n1234\n"), now);
        session
            .player
            .set_track(receiver::metadata(b"Title: Early Song\n\0").unwrap(), now);
        session.player.progress(12, 180, now, std::time::UNIX_EPOCH);
        session
            .player
            .stage_artwork(Some(image::DynamicImage::new_rgb8(2, 2)), now);
        session.start_stream(&worker);
        session.player.settle_artwork(now + Duration::from_secs(1));
        let snapshot = session.media_snapshot(now).unwrap();
        assert_eq!(snapshot.track.title, "Early Song");
        assert!(snapshot.artwork.is_some());
        assert_eq!(session.player.timing.unwrap().position, 12);

        session.set_credentials(&worker, dacp::Credentials::parse(b"00ab\n5678\n"), now);
        assert!(session.player.track.is_some());
        session.set_credentials(&worker, None, now);
        assert!(session.player.track.is_some());
        session.set_credentials(&worker, dacp::Credentials::parse(b"CD\n5678\n"), now);
        assert!(session.player.track.is_none());
        assert!(session.player.timing.is_none());
        assert!(session.player.artwork.is_none());
    }

    #[test]
    fn audio_setup_preserves_the_current_sender_and_invalidates_old_callbacks() {
        let worker = dacp::Worker::spawn().unwrap();
        let mut session = Session::default();
        let now = Instant::now();
        session.start_stream(&worker);
        let credentials = dacp::Credentials::parse(b"AB\n1234\n");
        session.set_credentials(&worker, credentials.clone(), now);
        session.player.transport = true;
        let first = media::Event {
            target: session.media_target(),
            command: dacp::Command::Play,
        };

        session.start_stream(&worker);
        assert!(session.credentials == credentials);
        assert_ne!(session.media_target().stream, first.target.stream);
        session.player.transport = true;
        assert_eq!(
            session.native_command(media::Event {
                target: media::Target {
                    stream: first.target.stream,
                    sender: session.media_target().sender,
                },
                command: first.command,
            }),
            None
        );
    }

    #[test]
    fn native_metadata_preserves_available_artwork_and_fields_without_a_title() {
        let worker = dacp::Worker::spawn().unwrap();
        let mut session = Session::default();
        let now = Instant::now();
        session.start_stream(&worker);
        session.player.set_track(
            receiver::metadata(b"Artist: Test Artist\nAlbum: Test Album\n\0").unwrap(),
            now,
        );
        session
            .player
            .stage_artwork(Some(image::DynamicImage::new_rgb8(2, 2)), now);
        session
            .player
            .settle_artwork(now + Duration::from_millis(350));
        let snapshot = session.media_snapshot(now).unwrap();
        assert_eq!(snapshot.track.display_title(), "AirPlay audio");
        assert_eq!(snapshot.track.artist, "Test Artist");
        assert_eq!(snapshot.track.album, "Test Album");
        assert!(snapshot.artwork.is_some());

        session
            .player
            .progress(10, 60, now, std::time::SystemTime::now());
        session.player.set_track(
            receiver::metadata(b"Title: Test Song\nArtist: Test Artist\nAlbum: Test Album\n\0")
                .unwrap(),
            now,
        );
        assert!(session.media_snapshot(now).unwrap().artwork.is_some());
        assert_eq!(session.player.timing.unwrap().position, 10);

        session.stop_stream(&worker, now);
        assert!(session.media_snapshot(now).is_none());
        session.start_stream(&worker);
        session
            .player
            .stage_artwork(Some(image::DynamicImage::new_rgb8(3, 3)), now);
        session
            .player
            .settle_artwork(now + Duration::from_millis(350));
        assert!(session.media_snapshot(now).unwrap().artwork.is_some());
    }

    #[cfg(unix)]
    #[test]
    fn exports_written_before_the_connection_log_are_read_after_it() {
        let directory = tempfile::tempdir().unwrap();
        let binary = directory.path().join("mock-uxplay");
        let connection = directory.path().join("connect");
        let script = format!(
            "#!/bin/sh\n\
             while [ \"$1\" != -md ]; do shift; done\n\
             printf 'Title: Early Song\\nArtist: Test Artist\\n\\000' > \"$2\"\n\
             printf 'register_dnssd: advertised AirPlay service with \"Features\" code = 0x527FFEE6\\n'\n\
             while [ ! -e '{}' ]; do sleep 0.02; done\n\
             printf 'Open connections: 1\\n'\n\
             exec sleep 10\n",
            connection.display()
        );
        fs::write(&binary, script).unwrap();
        fs::set_permissions(&binary, fs::Permissions::from_mode(0o700)).unwrap();
        let mut receiver = Receiver::start(
            std::process::Command::new(&binary),
            "Test",
            settings::AudioMode::Responsive,
            equalizer::Equalizer::default(),
        )
        .unwrap();
        let dacp = dacp::Worker::spawn().unwrap();
        let mut session = Session::default();
        let deadline = Instant::now() + Duration::from_secs(2);
        while !session.player.ready && Instant::now() < deadline {
            session
                .poll_receiver(&mut receiver, &dacp, Instant::now())
                .unwrap();
            thread::sleep(Duration::from_millis(10));
        }
        assert!(session.player.ready);
        assert!(session.player.track.is_none());
        fs::write(connection, b"").unwrap();
        while !session.player.connected && Instant::now() < deadline {
            session
                .poll_receiver(&mut receiver, &dacp, Instant::now())
                .unwrap();
            thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(
            session
                .player
                .track
                .as_ref()
                .map(|track| track.title.as_str()),
            Some("Early Song")
        );
    }
}
