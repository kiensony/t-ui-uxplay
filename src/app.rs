use crate::{
    Session, dacp, lyrics, media,
    receiver::Receiver,
    settings::{Dialog, Input, Intent, Mode, RestartChoice, Settings, Store},
};
use anyhow::Result;
use std::{
    path::PathBuf,
    time::{Duration, Instant},
};

const STARTUP_TIMEOUT: Duration = Duration::from_secs(10);

pub struct App {
    pub session: Session,
    pub settings: Store,
    pub dialog: Option<Dialog>,
    receiver: Option<Receiver>,
    executable: Option<PathBuf>,
    startup: Option<Startup>,
    dacp: dacp::Worker,
    lyrics: Option<lyrics::Worker>,
}

struct Startup {
    goal: Goal,
    deadline: Instant,
}

enum Goal {
    Listen,
    Save { draft: Settings, queued: bool },
    Restore(Option<String>),
}

impl App {
    pub fn new(settings: Store, executable: Option<PathBuf>, now: Instant) -> Result<Self> {
        let mut session = Session::default();
        session.player.visualizer = settings.saved.view.visualizer();
        session.player.set_online_lyrics(settings.online_lyrics());
        let lyrics = settings
            .online_lyrics()
            .then(lyrics::Worker::spawn)
            .transpose()?;
        let mut app = Self {
            session,
            settings,
            dialog: None,
            receiver: None,
            executable,
            startup: None,
            dacp: dacp::Worker::spawn()?,
            lyrics,
        };
        app.start_listening(now);
        Ok(app)
    }

    pub fn poll(&mut self, now: Instant) {
        self.poll_receiver(now);
        // Use the current connection after draining logs. A sender that has
        // already reconnected can keep playing until it next disconnects.
        if self.receiver.is_some()
            && self.startup.is_none()
            && !self.session.player.sender_connected
            && let Some(draft) = self.settings.pending_draft()
        {
            self.start(
                Goal::Save {
                    draft,
                    queued: true,
                },
                now,
            );
        }
        self.session.player.playing = self.session.playing(now);
        let player = &mut self.session.player;
        player.switch_pending = self.settings.has_pending_receiver();
        player.spectrum = self
            .receiver
            .as_ref()
            .filter(|_| player.connected && player.visualizer.is_some())
            .and_then(|receiver| receiver.spectrum.latest(now));
        if let Some(worker) = &self.lyrics {
            if let Some(request) = player.lyrics_request(now) {
                worker.request(request);
            }
            for (request, result) in worker.results.try_iter() {
                player.set_lyrics(&request, result, now);
            }
        }
    }

    pub fn transport(&self, command: dacp::Command) {
        if self.dialog.is_none() && self.session.player.transport {
            self.dacp.control(self.session.transport_revision, command);
        }
    }

    pub fn native_transport(&self, event: media::Event) {
        if let Some(command) = self.session.native_command(event) {
            self.dacp.control(self.session.transport_revision, command);
        }
    }

    pub fn open_settings(&mut self) {
        let mut dialog = Dialog::new(&self.settings);
        if let Some(error) = &self.session.player.receiver_error {
            dialog.error = Some(match dialog.error.take() {
                Some(settings_error) => format!("{error}\n{settings_error}"),
                None => error.clone(),
            });
        }
        if let Some(startup) = &self.startup {
            match &startup.goal {
                Goal::Listen => {}
                Goal::Save { draft, queued } => {
                    dialog.draft = draft.clone();
                    dialog.mode = Mode::Starting { cancel: !queued };
                }
                Goal::Restore(error) => {
                    dialog.error.clone_from(error);
                    dialog.mode = Mode::Restoring;
                }
            }
        }
        self.dialog = Some(dialog);
    }

    pub fn settings_input(&mut self, input: Input, now: Instant) {
        let Some(intent) = self.dialog.as_mut().and_then(|dialog| dialog.edit(input)) else {
            return;
        };
        if intent == Intent::Dismiss {
            self.dialog = None;
            if matches!(
                self.startup.as_ref().map(|start| &start.goal),
                Some(Goal::Save { queued: false, .. })
            ) {
                self.restore(None, now);
            }
            return;
        }
        let Some(dialog) = &mut self.dialog else {
            return;
        };
        let draft = match dialog.draft.clone().validated() {
            Ok(draft) => draft,
            Err(error) => {
                dialog.error = Some(error.to_string());
                return;
            }
        };

        // Process connections reported while the terminal was waiting for input.
        self.poll_receiver(now);
        let timing_changed = draft.audio_mode != self.settings.saved.audio_mode;
        let receiver_changed =
            timing_changed || self.settings.name_for(&draft) != self.settings.name();
        let defer = if receiver_changed && self.session.player.sender_connected {
            match intent {
                Intent::Save if !self.settings.pending_matches(&draft) => {
                    if let Some(dialog) = &mut self.dialog {
                        dialog.mode = Mode::Confirm {
                            timing_changed,
                            choice: RestartChoice::Cancel,
                        };
                    }
                    return;
                }
                Intent::SwitchAfterDisconnect | Intent::Save => true,
                _ => false,
            }
        } else {
            false
        };
        if !defer && (receiver_changed || self.receiver.is_none()) {
            self.start(
                Goal::Save {
                    draft,
                    queued: false,
                },
                now,
            );
        } else {
            match self.commit(draft, defer) {
                Ok(()) => self.dialog = None,
                Err(error) => self.edit_error(format!("{error:#}")),
            }
        }
    }

    pub fn retry_receiver(&mut self, now: Instant) {
        if self.session.player.receiver_error.is_some() {
            self.start_listening(now);
        }
    }

    fn start_listening(&mut self, now: Instant) {
        let goal = self
            .settings
            .pending_draft()
            .map_or(Goal::Listen, |draft| Goal::Save {
                draft,
                queued: true,
            });
        self.start(goal, now);
    }

    fn start(&mut self, goal: Goal, now: Instant) {
        self.reset_receiver(now);
        self.session.player.restarting = !matches!(&goal, Goal::Listen);
        if let Some(dialog) = &mut self.dialog {
            match &goal {
                Goal::Listen => {}
                Goal::Save { queued, .. } => dialog.mode = Mode::Starting { cancel: !queued },
                Goal::Restore(_) => dialog.mode = Mode::Restoring,
            }
        }
        let deadline = Instant::now() + STARTUP_TIMEOUT;
        let settings = match &goal {
            Goal::Save { draft, .. } => draft,
            _ => &self.settings.saved,
        };
        let name = self.settings.name_for(settings);
        match Receiver::spawn(self.executable.as_deref(), name, settings.audio_mode) {
            Ok(receiver) => {
                self.receiver = Some(receiver);
                self.startup = Some(Startup { goal, deadline });
            }
            Err(error) => self.failed(goal, format!("{error:#}"), now),
        }
    }

    fn reset_receiver(&mut self, now: Instant) {
        self.startup = None;
        self.session.reset_receiver(&self.dacp, now);
        if let Some(lyrics) = &self.lyrics {
            lyrics.cancel();
        }
        self.receiver = None;
    }

    fn poll_receiver(&mut self, now: Instant) {
        let Some(receiver) = &mut self.receiver else {
            return;
        };
        let advertised = match self.session.poll_receiver(receiver, &self.dacp, now) {
            Ok(advertised) => advertised,
            Err(error) => {
                let goal = self
                    .startup
                    .take()
                    .map_or(Goal::Listen, |pending| pending.goal);
                self.failed(goal, format!("{error:#}"), now);
                return;
            }
        };
        if self.session.player.connected {
            self.session.player.reconnect = false;
        }
        let Some(pending) = &self.startup else { return };
        // A working first-launch stream also confirms readiness on receivers with buffered logs.
        // A settings change still needs an advertisement before it can be saved.
        let active_stream = matches!(pending.goal, Goal::Listen)
            && (self.session.playback.is_some() || self.session.last_audio.is_some());
        let ready = advertised.is_some_and(|at| at <= pending.deadline) || active_stream;
        if !ready && now < pending.deadline && advertised.is_none() {
            return;
        }
        let goal = self.startup.take().unwrap().goal;
        if ready {
            self.session.player.ready = true;
            self.session.player.restarting = false;
            self.started(goal, now);
        } else {
            let mut error = "UxPlay did not advertise AirPlay within 10 seconds".to_owned();
            if let Some(detail) = &self.session.diagnostic {
                error.push_str(&format!(". {detail}"));
            }
            self.failed(goal, error, now);
        }
    }

    fn started(&mut self, goal: Goal, now: Instant) {
        match goal {
            Goal::Listen => {}
            Goal::Save { draft, queued } => match self.commit(draft.clone(), false) {
                Ok(()) => {
                    self.session.player.reconnect = !self.session.player.connected;
                    if queued {
                        if let Some(dialog) = &mut self.dialog {
                            dialog.mode = Mode::Edit;
                            dialog.switch_pending = false;
                        }
                    } else {
                        self.dialog = None;
                    }
                }
                Err(error) => self.failed(Goal::Save { draft, queued }, format!("{error:#}"), now),
            },
            Goal::Restore(error) => {
                self.session.player.reconnect = !self.session.player.connected;
                if let Some(error) = error {
                    self.edit_error(format!("{error}\nPrevious receiver restored."));
                } else if let Some(dialog) = &mut self.dialog {
                    dialog.mode = Mode::Edit;
                }
            }
        }
    }

    fn failed(&mut self, goal: Goal, error: String, now: Instant) {
        let error = match goal {
            Goal::Save { draft, queued } => {
                if !queued || self.dialog.is_none() {
                    let dialog = self
                        .dialog
                        .get_or_insert_with(|| Dialog::new(&self.settings));
                    dialog.draft = draft;
                }
                self.restore(Some(error), now);
                return;
            }
            Goal::Restore(Some(save_error)) => {
                format!("{save_error}\nCould not restore the previous receiver. {error}")
            }
            _ => error,
        };
        self.reset_receiver(now);
        self.session.player.receiver_error = Some(error.clone());
        self.edit_error(error);
    }

    fn restore(&mut self, error: Option<String>, now: Instant) {
        let error = match self.settings.clear_pending_receiver() {
            Ok(()) => error,
            Err(clear_error) => Some(match error {
                Some(error) => format!("{error}\n{clear_error:#}"),
                None => format!("{clear_error:#}"),
            }),
        };
        if let Some(dialog) = &mut self.dialog {
            dialog.error.clone_from(&error);
            dialog.switch_pending = false;
        }
        self.start(Goal::Restore(error), now);
    }

    fn edit_error(&mut self, error: String) {
        if let Some(dialog) = &mut self.dialog {
            dialog.mode = Mode::Edit;
            dialog.error = Some(error);
        }
    }

    fn commit(&mut self, draft: Settings, defer: bool) -> Result<()> {
        let previous_view = self.settings.saved.view;
        let worker = (self.settings.online_lyrics_for(&draft) && self.lyrics.is_none())
            .then(lyrics::Worker::spawn)
            .transpose()?;
        if defer {
            self.settings.defer_receiver(draft)?;
        } else {
            self.settings.save(draft)?;
        }
        if let Some(worker) = worker {
            self.lyrics = Some(worker);
        }
        if !self.settings.online_lyrics()
            && let Some(lyrics) = &self.lyrics
        {
            lyrics.cancel();
        }
        self.session
            .player
            .set_online_lyrics(self.settings.online_lyrics());
        if previous_view != self.settings.saved.view {
            self.session.player.visualizer = self.settings.saved.view.visualizer();
        }
        Ok(())
    }
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;
    use crate::{
        settings::{self, AudioMode, Overrides},
        state::Track,
    };
    use std::{fs, os::unix::fs::PermissionsExt, thread};

    struct Fixture {
        directory: tempfile::TempDir,
        path: PathBuf,
        app: App,
    }

    impl Fixture {
        fn new() -> Self {
            Self::with_sender(true, false)
        }

        fn with_sender(connected: bool, stream_stopped: bool) -> Self {
            let mut fixture = Self::launch("Old", connected, stream_stopped);
            fixture.poll_until(|app| {
                app.session.player.ready
                    && app.session.player.connected == (connected && !stream_stopped)
            });
            fixture
        }

        fn launch(name: &str, connected: bool, stream_stopped: bool) -> Self {
            let directory = tempfile::tempdir().unwrap();
            let path = directory.path().join("settings.json");
            let binary = directory.path().join("mock-uxplay");
            let body = r#"#!/bin/sh
cd "$(dirname "$0")"
mode=responsive
while [ "$#" -gt 0 ]; do
    case "$1" in
        -n) name="$2"; shift ;;
        -async) mode=synced ;;
    esac
    shift
done
printf '%s %s\n' "$name" "$mode" >> launches
if [ "$mode" = synced ]; then
    if [ -f fail-synced ]; then printf 'dnssd_register_airplay failed\n'; exit 1; fi
    while [ -f hold-synced ]; do sleep 0.01; done
fi
case "$name" in
    "音楽 Lounge")
        printf 'Initialized server socket(s)\n'
        while [ ! -f advertise ]; do sleep 0.01; done
        ;;
    Fail) printf 'dnssd_register_airplay failed\n'; exit 1 ;;
    Timeout) exec sleep 60 ;;
    Playing) printf 'ct=2 spf=352 usingScreen=0 isMedia=0 audioFormat=0x1\n'; exec sleep 60 ;;
    Old) if [ -f old-fails ]; then exit 1; fi ;;
esac
printf 'register_dnssd: advertised AirPlay service with "Features" code = 0x527FFEE6\n'
if [ "$name" = Old ] && [ -f connected ]; then
    printf 'Open connections: 1\n'
    if [ -f stream-stopped ]; then printf 'TEARDOWN request,  96=1, 110=0\n'; fi
    while [ ! -f disconnect ]; do sleep 0.01; done
    printf 'Open connections: 0\n'
fi
exec sleep 60
"#;
            fs::write(&binary, body).unwrap();
            fs::set_permissions(&binary, fs::Permissions::from_mode(0o700)).unwrap();
            let mut store = Store::open(Ok(path.clone()), Overrides::default());
            store
                .save(Settings {
                    name: name.into(),
                    online_lyrics: false,
                    ..Settings::default()
                })
                .unwrap();
            if connected {
                fs::write(directory.path().join("connected"), "").unwrap();
            }
            if stream_stopped {
                fs::write(directory.path().join("stream-stopped"), "").unwrap();
            }
            let app = App::new(store, Some(binary), Instant::now()).unwrap();
            Self {
                directory,
                path,
                app,
            }
        }

        fn poll_until(&mut self, done: impl Fn(&App) -> bool) {
            let deadline = Instant::now() + Duration::from_secs(2);
            while !done(&self.app) {
                assert!(
                    Instant::now() < deadline,
                    "receiver did not reach the expected state"
                );
                self.app.poll(Instant::now());
                thread::sleep(Duration::from_millis(5));
            }
        }

        fn input(&mut self, input: Input) {
            self.app.settings_input(input, Instant::now());
        }

        fn draft_name(&mut self, name: &str) {
            self.app.open_settings();
            self.app.dialog.as_mut().unwrap().draft.name = name.into();
            self.input(Input::Activate(settings::Field::Save));
        }

        fn defer_synced(&mut self) {
            self.app.open_settings();
            self.input(Input::Activate(settings::Field::AudioMode));
            self.input(Input::Activate(settings::Field::Save));
            self.input(Input::Tab(false));
            self.input(Input::Enter);
        }

        fn saved_name(&self) -> String {
            self.reload_settings().name().to_owned()
        }

        fn reload_settings(&self) -> Store {
            Store::open(Ok(self.path.clone()), Overrides::default())
        }

        fn launches(&self) -> Vec<String> {
            fs::read_to_string(self.directory.path().join("launches"))
                .unwrap()
                .lines()
                .map(str::to_owned)
                .collect()
        }
    }

    #[test]
    fn first_launch_keeps_a_working_stream_when_the_advertisement_log_is_missing() {
        let mut fixture = Fixture::launch("Playing", false, false);
        fixture.poll_until(|app| app.session.playback.is_some());
        fixture.app.poll(Instant::now() + STARTUP_TIMEOUT);
        assert!(fixture.app.session.player.connected);
        assert!(fixture.app.session.player.ready);
    }

    #[test]
    fn first_launch_times_out_and_can_retry_the_same_receiver() {
        let mut fixture = Fixture::launch("音楽 Lounge", false, false);
        fixture.app.poll(Instant::now() + STARTUP_TIMEOUT);
        assert!(fixture.app.session.player.receiver_error.is_some());
        fixture.app.open_settings();
        assert!(
            fixture
                .app
                .dialog
                .as_ref()
                .unwrap()
                .error
                .as_ref()
                .unwrap()
                .contains("advertise")
        );

        fs::write(fixture.directory.path().join("advertise"), "").unwrap();
        fixture.input(Input::Activate(settings::Field::Save));
        fixture.poll_until(|app| app.session.player.ready && app.dialog.is_none());
        assert_eq!(fixture.saved_name(), "音楽 Lounge");
    }

    #[test]
    fn retry_on_the_player_screen_restarts_the_saved_receiver() {
        use crate::ui::{self, Action, Renderer};
        use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
        use ratatui::{Terminal, backend::TestBackend};

        let mut fixture = Fixture::launch("音楽 Lounge", false, false);
        let deadline = fixture.app.startup.as_ref().unwrap().deadline;
        fixture.app.poll(deadline);
        let mut terminal = Terminal::new(TestBackend::new(72, 18)).unwrap();
        let mut screen = ui::Screen::default();
        terminal
            .draw(|frame| {
                screen = ui::draw(
                    frame,
                    &fixture.app.session.player,
                    fixture.app.settings.name(),
                    &mut Renderer::new(false),
                    deadline,
                    None,
                    settings::Palette::Default,
                );
            })
            .unwrap();
        let rendered: String = terminal
            .backend()
            .buffer()
            .content
            .iter()
            .map(|cell| cell.symbol())
            .collect();
        assert!(rendered.contains("UxPlay did not advertise"));
        assert_eq!(
            screen.key(KeyEvent::new(KeyCode::Char('r'), KeyModifiers::NONE)),
            Some(Action::RetryReceiver),
        );
        fs::write(fixture.directory.path().join("advertise"), "").unwrap();
        fixture.app.retry_receiver(Instant::now());
        fixture.poll_until(|app| app.session.player.ready);
        assert_eq!(fixture.saved_name(), "音楽 Lounge");
    }

    #[test]
    fn a_sender_with_a_stopped_stream_still_requires_confirmation() {
        let mut fixture = Fixture::with_sender(true, true);
        fixture.draft_name("音楽 Lounge");
        assert!(matches!(
            fixture.app.dialog.as_ref().unwrap().mode,
            Mode::Confirm {
                timing_changed: false,
                choice: RestartChoice::Cancel
            }
        ));
        assert_eq!(fixture.saved_name(), "Old");
    }

    #[test]
    fn an_idle_rename_starts_without_confirmation() {
        let mut fixture = Fixture::with_sender(false, false);
        fs::write(fixture.directory.path().join("advertise"), "").unwrap();
        fixture.draft_name("音楽 Lounge");
        assert!(fixture.app.dialog.as_ref().unwrap().mode == Mode::Starting { cancel: true });
        fixture.poll_until(|app| app.dialog.is_none());
        assert_eq!(fixture.saved_name(), "音楽 Lounge");
    }

    #[test]
    fn playback_timing_switch_does_not_save_until_airplay_is_ready() {
        let mut fixture = Fixture::new();
        let hold = fixture.directory.path().join("hold-synced");
        fs::write(&hold, "").unwrap();

        fixture.app.open_settings();
        fixture.input(Input::Activate(settings::Field::AudioMode));
        fixture.input(Input::Activate(settings::Field::Save));
        assert!(fixture.app.dialog.is_some());
        assert!(fixture.app.session.player.connected);
        assert_eq!(fixture.launches(), ["Old responsive"]);
        assert_eq!(
            fixture.reload_settings().saved.audio_mode,
            AudioMode::Responsive
        );

        fixture.input(Input::Confirm(RestartChoice::Now));
        fixture.poll_until(|app| !app.session.player.connected);
        assert_eq!(
            fixture.reload_settings().saved.audio_mode,
            AudioMode::Responsive
        );
        fs::remove_file(fixture.directory.path().join("connected")).unwrap();
        fs::remove_file(hold).unwrap();
        fixture.poll_until(|app| app.dialog.is_none() && app.session.player.ready);
        assert_eq!(fixture.launches(), ["Old responsive", "Old synced"]);
        assert_eq!(
            fixture.reload_settings().saved.audio_mode,
            AudioMode::Synced
        );
        assert!(fixture.app.session.player.reconnect);

        fixture.app.open_settings();
        fixture.input(Input::Activate(settings::Field::AudioMode));
        fixture.input(Input::Activate(settings::Field::Save));
        fixture.poll_until(|app| app.dialog.is_none() && app.session.player.ready);
        assert_eq!(
            fixture.launches(),
            ["Old responsive", "Old synced", "Old responsive"]
        );
        assert_eq!(
            fixture.reload_settings().saved.audio_mode,
            AudioMode::Responsive
        );
    }

    #[test]
    fn deferred_switch_waits_for_the_sender_to_disconnect() {
        let mut fixture = Fixture::with_sender(true, true);
        fixture.defer_synced();
        assert!(fixture.app.dialog.is_none());
        assert!(fixture.app.session.player.sender_connected);
        assert_eq!(fixture.launches(), ["Old responsive"]);
        assert_eq!(
            fixture.reload_settings().saved.audio_mode,
            AudioMode::Responsive
        );

        fixture.app.open_settings();
        fixture.input(Input::Activate(settings::Field::View));
        fixture.input(Input::Activate(settings::Field::Save));
        assert!(fixture.app.dialog.is_none());
        assert_eq!(
            fixture.reload_settings().saved.view,
            settings::View::Ribbons
        );
        assert_eq!(fixture.launches(), ["Old responsive"]);

        fs::remove_file(fixture.directory.path().join("connected")).unwrap();
        fs::write(fixture.directory.path().join("disconnect"), "").unwrap();
        fixture.poll_until(|app| app.settings.saved.audio_mode == AudioMode::Synced);
        assert_eq!(fixture.launches(), ["Old responsive", "Old synced"]);
        let saved = fixture.reload_settings();
        assert_eq!(saved.saved.audio_mode, AudioMode::Synced);
        assert_eq!(saved.saved.view, settings::View::Ribbons);
    }

    #[test]
    fn deferred_switch_preserves_an_open_settings_draft() {
        let mut fixture = Fixture::new();
        fixture.defer_synced();
        fixture.app.open_settings();
        fixture.input(Input::Activate(settings::Field::View));
        fs::remove_file(fixture.directory.path().join("connected")).unwrap();
        fs::write(fixture.directory.path().join("disconnect"), "").unwrap();
        fixture.poll_until(|app| app.settings.saved.audio_mode == AudioMode::Synced);

        assert_eq!(fixture.launches(), ["Old responsive", "Old synced"]);
        assert_eq!(fixture.reload_settings().saved.view, settings::View::Cover);
        let dialog = fixture.app.dialog.as_ref().unwrap();
        assert!(dialog.mode == Mode::Edit);
        assert!(!dialog.switch_pending);
        assert_eq!(dialog.draft.view, settings::View::Ribbons);
        fixture.input(Input::Activate(settings::Field::Save));
        assert_eq!(
            fixture.reload_settings().saved.view,
            settings::View::Ribbons
        );
        assert_eq!(fixture.launches(), ["Old responsive", "Old synced"]);
    }

    #[test]
    fn deferred_switch_leaves_a_reconnected_sender_playing() {
        use crate::receiver::{LogEvent, LogRecord};
        use std::{sync::mpsc, time::SystemTime};

        let mut fixture = Fixture::new();
        fixture.defer_synced();
        let (send, logs) = mpsc::channel();
        fixture.app.receiver.as_mut().unwrap().logs = logs;
        let now = Instant::now();
        for event in [LogEvent::Disconnected, LogEvent::Connected] {
            send.send(LogRecord {
                event,
                received_at: now,
                wall_time: SystemTime::now(),
            })
            .unwrap();
        }
        fixture.app.poll(now);
        assert_eq!(fixture.launches(), ["Old responsive"]);
        assert!(fixture.app.session.player.connected);
        assert!(fixture.reload_settings().has_pending_receiver());
    }

    #[test]
    fn deferred_switch_is_applied_on_relaunch() {
        let mut fixture = Fixture::new();
        fixture.defer_synced();
        assert_eq!(fixture.launches(), ["Old responsive"]);
        assert_eq!(
            fixture.reload_settings().saved.audio_mode,
            AudioMode::Responsive
        );

        fixture.app.reset_receiver(Instant::now());
        fs::remove_file(fixture.directory.path().join("connected")).unwrap();
        fixture.app = App::new(
            fixture.reload_settings(),
            fixture.app.executable.clone(),
            Instant::now(),
        )
        .unwrap();
        fixture.poll_until(|app| app.session.player.ready);
        assert_eq!(fixture.launches(), ["Old responsive", "Old synced"]);
        assert_eq!(
            fixture.reload_settings().saved.audio_mode,
            AudioMode::Synced
        );
    }

    #[test]
    fn failed_deferred_switch_restores_responsive_and_keeps_the_draft() {
        let mut fixture = Fixture::new();
        fs::write(fixture.directory.path().join("fail-synced"), "").unwrap();
        fixture.defer_synced();
        assert!(fixture.app.dialog.is_none());
        assert_eq!(fixture.launches(), ["Old responsive"]);
        fs::remove_file(fixture.directory.path().join("connected")).unwrap();
        fs::write(fixture.directory.path().join("disconnect"), "").unwrap();
        fixture.poll_until(|app| app.session.player.ready && app.dialog.is_some());

        assert_eq!(
            fixture.launches(),
            ["Old responsive", "Old synced", "Old responsive"]
        );
        assert_eq!(
            fixture.reload_settings().saved.audio_mode,
            AudioMode::Responsive
        );
        let dialog = fixture.app.dialog.as_ref().unwrap();
        assert_eq!(dialog.draft.audio_mode, AudioMode::Synced);
        assert!(
            dialog
                .error
                .as_deref()
                .unwrap()
                .contains("Previous receiver restored")
        );
        fixture.input(Input::Escape);
        fixture.app.poll(Instant::now());
        assert_eq!(fixture.launches().len(), 3);
    }

    #[test]
    fn renaming_and_switching_timing_require_only_one_confirmed_restart() {
        let mut fixture = Fixture::new();
        fixture.app.open_settings();
        fixture.input(Input::Activate(settings::Field::Name));
        fixture
            .app
            .dialog
            .as_mut()
            .unwrap()
            .insert_text("音楽 Lounge");
        fixture.input(Input::Activate(settings::Field::AudioMode));
        fixture.input(Input::Activate(settings::Field::Save));
        fixture.input(Input::Enter);
        assert!(fixture.app.session.player.connected);
        assert_eq!(fixture.launches(), ["Old responsive"]);

        fixture.input(Input::Activate(settings::Field::Save));
        fs::write(fixture.directory.path().join("advertise"), "").unwrap();
        fixture.input(Input::Confirm(RestartChoice::Now));
        fixture.poll_until(|app| app.dialog.is_none() && app.session.player.ready);
        assert_eq!(fixture.launches(), ["Old responsive", "音楽 Lounge synced"]);
        let saved = fixture.reload_settings();
        assert_eq!(saved.name(), "音楽 Lounge");
        assert_eq!(saved.saved.audio_mode, AudioMode::Synced);
    }

    #[test]
    fn connected_rename_requires_confirmation_and_waits_for_advertisement() {
        let mut fixture = Fixture::new();
        let now = Instant::now();
        fixture.app.session.player.set_track(
            Some(Track {
                title: "Old song".into(),
                ..Track::default()
            }),
            now,
        );
        fixture.app.session.player.artwork = Some(image::DynamicImage::new_rgb8(1, 1).into());
        fixture.app.session.player.transport = true;
        fixture.draft_name("音楽 Lounge");
        assert!(fixture.app.session.player.connected);
        assert_eq!(fixture.saved_name(), "Old");
        fixture.input(Input::Escape);
        assert!(fixture.app.dialog.is_none());
        assert_eq!(fixture.saved_name(), "Old");
        assert!(fixture.app.session.player.track.is_some());

        fixture.draft_name("音楽 Lounge");
        fixture.input(Input::Confirm(RestartChoice::Now));
        let player = &fixture.app.session.player;
        assert!(!player.connected && !player.transport);
        assert!(player.track.is_none() && player.artwork.is_none());
        assert_eq!(fixture.saved_name(), "Old");
        fs::write(fixture.directory.path().join("advertise"), "").unwrap();
        fixture.poll_until(|app| app.dialog.is_none());
        assert_eq!(fixture.app.settings.name(), "音楽 Lounge");
        assert_eq!(fixture.saved_name(), "音楽 Lounge");
        assert!(fixture.app.session.player.reconnect);
    }

    #[test]
    fn failed_start_and_timeout_restore_the_previous_receiver_with_the_draft_open() {
        for name in ["Fail", "Timeout"] {
            let mut fixture = Fixture::new();
            fixture.draft_name(name);
            fixture.input(Input::Confirm(RestartChoice::Now));
            if name == "Timeout" {
                fixture
                    .app
                    .poll(fixture.app.startup.as_ref().unwrap().deadline);
            }
            fixture.poll_until(|app| app.session.player.ready && app.startup.is_none());
            assert_eq!(fixture.saved_name(), "Old");
            let dialog = fixture.app.dialog.as_ref().unwrap();
            assert_eq!(dialog.draft.name, name);
            let error = dialog.error.as_deref().unwrap();
            assert!(
                error.contains(if name == "Timeout" {
                    "10 seconds"
                } else {
                    "dnssd_register_airplay failed"
                }),
                "{error}"
            );
        }
    }

    #[test]
    fn write_failure_rolls_back_and_an_unavailable_receiver_can_be_retried() {
        let mut fixture = Fixture::new();
        fs::write(fixture.directory.path().join("old-fails"), "").unwrap();
        fs::remove_file(&fixture.path).unwrap();
        fs::create_dir(&fixture.path).unwrap();
        fs::write(fixture.directory.path().join("advertise"), "").unwrap();
        fixture.draft_name("音楽 Lounge");
        fixture.input(Input::Confirm(RestartChoice::Now));
        fixture.poll_until(|app| app.session.player.receiver_error.is_some());
        assert_eq!(fixture.app.settings.name(), "Old");
        assert!(
            fixture
                .app
                .dialog
                .as_ref()
                .unwrap()
                .error
                .as_deref()
                .unwrap()
                .contains("Could not save settings")
        );
        fs::remove_dir(&fixture.path).unwrap();
        fixture.input(Input::Activate(settings::Field::Save));
        fixture.poll_until(|app| app.dialog.is_none());
        assert_eq!(fixture.saved_name(), "音楽 Lounge");
        assert!(fixture.app.session.player.ready);
    }

    #[test]
    fn non_name_saves_preserve_the_active_receiver() {
        let mut fixture = Fixture::new();
        fixture.app.session.player.set_track(
            Some(Track {
                title: "Live".into(),
                ..Track::default()
            }),
            Instant::now(),
        );
        fixture.app.open_settings();
        fixture.input(Input::Activate(settings::Field::View));
        fixture.input(Input::Activate(settings::Field::Lyrics));
        fixture.input(Input::Activate(settings::Field::DiscordAppId));
        fixture.app.dialog.as_mut().unwrap().insert_text("12345");
        fixture.input(Input::Activate(settings::Field::Save));
        assert!(fixture.app.dialog.is_none());
        assert!(fixture.app.session.player.connected);
        assert_eq!(
            fixture.app.session.player.track.as_ref().unwrap().title,
            "Live"
        );
        assert_eq!(
            fixture.app.session.player.visualizer,
            Some(crate::state::Visualizer::Ribbons)
        );
        assert!(!fixture.app.session.player.lyrics_disabled);
        fixture.app.session.player.cycle_visualizer();
        let reloaded = Store::open(Ok(fixture.path.clone()), Overrides::default());
        assert_eq!(reloaded.saved.view, settings::View::Ribbons);
        assert_eq!(reloaded.discord_app_id(), Some("12345"));
    }
}
