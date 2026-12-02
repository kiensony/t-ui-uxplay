use super::{
    Artwork, Command, Event, Snapshot, Source, Target,
    recovery::{Recovery, Session, ThumbnailPublication},
};
use std::{
    sync::mpsc::SyncSender,
    thread,
    time::{Duration, Instant},
};
use windows::{
    Foundation::TypedEventHandler,
    Media::{
        MediaPlaybackStatus, MediaPlaybackType, SystemMediaTransportControls,
        SystemMediaTransportControlsButton as Button,
        SystemMediaTransportControlsButtonPressedEventArgs,
        SystemMediaTransportControlsDisplayUpdater,
    },
    Storage::Streams::{IRandomAccessStream, RandomAccessStreamReference},
    Win32::{
        Foundation::HWND,
        System::WinRT::{
            BSOS_DEFAULT, CreateRandomAccessStreamOverStream, ISystemMediaTransportControlsInterop,
            RO_INIT_MULTITHREADED, RoGetActivationFactory, RoInitialize, RoUninitialize,
        },
        UI::{
            Shell::SHCreateMemStream,
            WindowsAndMessaging::{
                CreateWindowExW, DestroyWindow, DispatchMessageW, MSG, PM_REMOVE, PeekMessageW,
                TranslateMessage, WINDOW_EX_STYLE, WS_OVERLAPPED,
            },
        },
    },
    core::{HSTRING, Result, w},
};

pub(super) fn run(mut source: Source) {
    let mut worker = Recovery::default();
    while worker.tick(&mut source, Instant::now(), WindowsSession::open) {
        if let Some(session) = &mut worker.session {
            let player = &mut session.player;
            if let Some(result) = player.thumbnail.tick(Instant::now(), |artwork| {
                player.display.SetThumbnail(artwork)?;
                player.display.Update()
            }) {
                source.diagnostic.send_replace(
                    result
                        .err()
                        .map(|error| format!("Windows media cover art: {error}")),
                );
            }
            session.window.pump();
        }
        thread::sleep(Duration::from_millis(25));
    }
}

struct WindowsSession {
    // Rust drops fields in declaration order. Release SMTC before destroying
    // its window, then uninitialize WinRT last on this same thread.
    player: Smtc,
    window: Window,
    _apartment: Apartment,
}

impl WindowsSession {
    fn open() -> Result<Self> {
        let apartment = Apartment::init()?;
        let window = Window::create()?;
        let player = Smtc::new(&window)?;
        Ok(Self {
            player,
            window,
            _apartment: apartment,
        })
    }
}

impl Session for WindowsSession {
    type Error = windows::core::Error;

    fn apply(
        &mut self,
        next: Option<&Snapshot>,
        mut previous: Option<&Snapshot>,
        events: &SyncSender<Event>,
    ) -> Result<()> {
        if previous.is_some_and(|old| Some(old.target.stream) != next.map(|s| s.target.stream)) {
            self.player.clear()?;
            previous = None;
        }
        if let Some(snapshot) = next {
            self.player.update(snapshot, previous, events)?;
        }
        Ok(())
    }
}

struct Apartment;

impl Apartment {
    fn init() -> Result<Self> {
        // WinRT is initialized and uninitialized on the media worker thread.
        unsafe { RoInitialize(RO_INIT_MULTITHREADED)? };
        Ok(Self)
    }
}

impl Drop for Apartment {
    fn drop(&mut self) {
        unsafe { RoUninitialize() };
    }
}

struct Window(HWND);

impl Window {
    fn create() -> Result<Self> {
        // A hidden top-level window associates SMTC with this process even
        // when the shell runs inside Windows Terminal.
        unsafe {
            CreateWindowExW(
                WINDOW_EX_STYLE::default(),
                w!("STATIC"),
                w!("t-ui-uxplay"),
                WS_OVERLAPPED,
                0,
                0,
                0,
                0,
                None,
                None,
                None,
                None,
            )
            .map(Self)
        }
    }

    fn pump(&self) {
        let mut message = MSG::default();
        unsafe {
            while PeekMessageW(&mut message, None, 0, 0, PM_REMOVE).as_bool() {
                let _ = TranslateMessage(&message);
                DispatchMessageW(&message);
            }
        }
    }
}

impl Drop for Window {
    fn drop(&mut self) {
        let _ = unsafe { DestroyWindow(self.0) };
    }
}

struct Smtc {
    controls: SystemMediaTransportControls,
    display: SystemMediaTransportControlsDisplayUpdater,
    handler: Option<i64>,
    thumbnail: ThumbnailPublication<RandomAccessStreamReference>,
}

impl Smtc {
    fn new(window: &Window) -> Result<Self> {
        let controls: SystemMediaTransportControls = unsafe {
            let interop: ISystemMediaTransportControlsInterop = RoGetActivationFactory(
                &HSTRING::from("Windows.Media.SystemMediaTransportControls"),
            )?;
            interop.GetForWindow(window.0)?
        };
        controls.SetIsEnabled(false)?;
        let display = controls.DisplayUpdater()?;
        Ok(Self {
            controls,
            display,
            handler: None,
            thumbnail: ThumbnailPublication::default(),
        })
    }

    fn update(
        &mut self,
        snapshot: &Snapshot,
        previous: Option<&Snapshot>,
        events: &SyncSender<Event>,
    ) -> Result<()> {
        if previous.is_none_or(|old| old.controls() != snapshot.controls()) {
            self.set_handler(snapshot.controls(), events)?;
            self.controls.SetIsPlayEnabled(snapshot.can_control)?;
            self.controls.SetIsPauseEnabled(snapshot.can_control)?;
            self.controls.SetIsNextEnabled(snapshot.can_control)?;
            self.controls.SetIsPreviousEnabled(snapshot.can_control)?;
        }
        if snapshot.metadata_changed(previous) {
            self.display.ClearAll()?;
            self.display.SetType(MediaPlaybackType::Music)?;
            let music = self.display.MusicProperties()?;
            music.SetTitle(&HSTRING::from(snapshot.track.display_title()))?;
            music.SetArtist(&HSTRING::from(snapshot.track.artist.as_str()))?;
            music.SetAlbumTitle(&HSTRING::from(snapshot.track.album.as_str()))?;
            self.display.Update()?;
            self.thumbnail.replace(
                snapshot.artwork.as_ref().and_then(thumbnail),
                Instant::now(),
            );
        }
        if previous.is_none_or(|old| old.playing != snapshot.playing) {
            self.controls.SetPlaybackStatus(if snapshot.playing {
                MediaPlaybackStatus::Playing
            } else {
                MediaPlaybackStatus::Paused
            })?;
        }
        if previous.is_none() {
            self.controls.SetIsEnabled(true)?;
        }
        Ok(())
    }

    fn set_handler(&mut self, target: Option<Target>, events: &SyncSender<Event>) -> Result<()> {
        self.remove_handler()?;
        if let Some(target) = target {
            let events = events.clone();
            let handler = TypedEventHandler::new(
                move |_,
                      args: windows::core::Ref<
                    '_,
                    SystemMediaTransportControlsButtonPressedEventArgs,
                >| {
                    if let Some(args) = args.as_ref()
                        && let Some(command) = map_button(args.Button()?)
                    {
                        let _ = events.try_send(Event { target, command });
                    }
                    Ok(())
                },
            );
            self.handler = Some(self.controls.ButtonPressed(&handler)?);
        }
        Ok(())
    }

    fn remove_handler(&mut self) -> Result<()> {
        if let Some(handler) = self.handler {
            self.controls.RemoveButtonPressed(handler)?;
            self.handler = None;
        }
        Ok(())
    }

    fn clear(&mut self) -> Result<()> {
        self.thumbnail.replace(None, Instant::now());
        // Attempt every cleanup operation even if the shell rejected an earlier one.
        self.controls
            .SetIsEnabled(false)
            .and(self.controls.SetPlaybackStatus(MediaPlaybackStatus::Closed))
            .and(self.remove_handler())
            .and(self.display.ClearAll())
            .and(self.display.Update())
    }
}

impl Drop for Smtc {
    fn drop(&mut self) {
        let _ = self.clear();
    }
}

fn map_button(button: Button) -> Option<Command> {
    match button {
        Button::Play => Some(Command::Play),
        Button::Pause => Some(Command::Pause),
        Button::Next => Some(Command::Next),
        Button::Previous => Some(Command::Previous),
        _ => None,
    }
}

fn thumbnail(artwork: &Artwork) -> Option<RandomAccessStreamReference> {
    let bytes = artwork.png()?;
    let stream = unsafe { SHCreateMemStream(Some(&bytes)) }?;
    let stream: IRandomAccessStream =
        unsafe { CreateRandomAccessStreamOverStream(&stream, BSOS_DEFAULT) }.ok()?;
    RandomAccessStreamReference::CreateFromStream(&stream).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn smtc_routes_the_supported_buttons() {
        assert_eq!(map_button(Button::Play), Some(Command::Play));
        assert_eq!(map_button(Button::Pause), Some(Command::Pause));
        assert_eq!(map_button(Button::Next), Some(Command::Next));
        assert_eq!(map_button(Button::Previous), Some(Command::Previous));
        assert_eq!(map_button(Button::Stop), None);
    }
}
