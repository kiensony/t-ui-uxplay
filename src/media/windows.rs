use super::{Artwork, Command, Event, Snapshot, Source, Target};
use std::{sync::mpsc::SyncSender, thread, time::Duration};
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
    let _ = run_smtc(&mut source);
}

fn run_smtc(source: &mut Source) -> Result<()> {
    let _apartment = Apartment::init()?;
    let window = Window::create()?;
    let mut player = Smtc::new(&window)?;
    let mut previous: Option<Snapshot> = None;
    while let Ok(changed) = source.updates.has_changed() {
        if changed {
            let update = source.updates.borrow_and_update().clone();
            if let Some(snapshot) = &update {
                if previous
                    .as_ref()
                    .is_some_and(|old| old.target.stream != snapshot.target.stream)
                {
                    player.clear();
                    previous = None;
                }
                player.update(snapshot, previous.as_ref(), &source.events)?;
            } else {
                player.clear();
            }
            previous = update;
        }
        window.pump();
        thread::sleep(Duration::from_millis(25));
    }
    Ok(())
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
            if let Some(artwork) = snapshot.artwork.as_ref().and_then(thumbnail) {
                let _ = self.display.SetThumbnail(&artwork);
            }
            self.display.Update()?;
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
        if let Some(handler) = self.handler {
            self.controls.RemoveButtonPressed(handler)?;
            self.handler = None;
        }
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

    fn clear(&mut self) {
        let _ = self.controls.SetIsEnabled(false);
        let _ = self.controls.SetPlaybackStatus(MediaPlaybackStatus::Closed);
        if let Some(handler) = self.handler.take() {
            let _ = self.controls.RemoveButtonPressed(handler);
        }
        let _ = self.display.ClearAll();
        let _ = self.display.Update();
    }
}

impl Drop for Smtc {
    fn drop(&mut self) {
        self.clear();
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
