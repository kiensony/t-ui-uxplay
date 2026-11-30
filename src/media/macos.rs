use super::{Artwork, Client, Command, Event, Snapshot, Source, Target};
use anyhow::Result;
use block2::RcBlock;
use objc2::{AnyThread, MainThreadMarker, rc::Retained, runtime::AnyObject};
use objc2_app_kit::{
    NSApplication, NSApplicationActivationPolicy, NSEvent, NSEventModifierFlags, NSEventType,
    NSImage,
};
use objc2_core_graphics::CGSessionCopyCurrentDictionary;
use objc2_foundation::{NSData, NSDictionary, NSNumber, NSSize, NSString, NSTimer};
use objc2_media_player::{
    MPMediaItemArtwork, MPMediaItemPropertyAlbumTitle, MPMediaItemPropertyArtist,
    MPMediaItemPropertyArtwork, MPMediaItemPropertyTitle, MPNowPlayingInfoCenter,
    MPNowPlayingInfoPropertyPlaybackRate, MPNowPlayingPlaybackState, MPRemoteCommand,
    MPRemoteCommandCenter, MPRemoteCommandEvent, MPRemoteCommandHandlerStatus,
};
use std::{cell::RefCell, ptr::NonNull, sync::mpsc::SyncSender, thread};

thread_local! {
    static DRIVER: RefCell<Option<Driver>> = const { RefCell::new(None) };
}

pub(super) fn run(
    terminal: impl FnOnce(Client) -> Result<()> + Send + 'static,
    client: Client,
    source: Source,
) -> Result<()> {
    let Some(main) = MainThreadMarker::new() else {
        return terminal(client);
    };
    if CGSessionCopyCurrentDictionary().is_none() {
        return terminal(client);
    }
    let application = NSApplication::sharedApplication(main);
    if !application.setActivationPolicy(NSApplicationActivationPolicy::Accessory) {
        return terminal(client);
    }
    let worker = thread::Builder::new()
        .name("terminal-player".into())
        .spawn(move || terminal(client))?;
    DRIVER.with(|driver| {
        driver.replace(Some(Driver {
            source,
            playing: NowPlaying::new(),
            previous: None,
        }));
    });
    // The timer runs on the main AppKit loop. Its block captures no state.
    let tick = RcBlock::new(|_: NonNull<NSTimer>| {
        let running = DRIVER.with(|driver| driver.borrow_mut().as_mut().is_some_and(Driver::poll));
        if !running && let Some(main) = MainThreadMarker::new() {
            let application = NSApplication::sharedApplication(main);
            application.stop(None);
            // AppKit finishes stopping after it dispatches an event.
            if let Some(wake) = NSEvent::otherEventWithType_location_modifierFlags_timestamp_windowNumber_context_subtype_data1_data2(
                NSEventType::ApplicationDefined, Default::default(), NSEventModifierFlags::empty(),
                0.0, 0, None, 0, 0, 0,
            ) {
                application.postEvent_atStart(&wake, true);
            }
        }
    });
    let timer = unsafe { NSTimer::scheduledTimerWithTimeInterval_repeats_block(0.05, true, &tick) };
    application.run();
    timer.invalidate();
    DRIVER.with(|driver| {
        driver.take();
    });
    worker
        .join()
        .unwrap_or_else(|panic| std::panic::resume_unwind(panic))
}

struct Driver {
    source: Source,
    playing: NowPlaying,
    previous: Option<Snapshot>,
}

impl Driver {
    fn poll(&mut self) -> bool {
        match self.source.updates.has_changed() {
            Err(_) => false,
            Ok(false) => true,
            Ok(true) => {
                let update = self.source.updates.borrow_and_update().clone();
                if let Some(snapshot) = &update {
                    if self
                        .previous
                        .as_ref()
                        .is_some_and(|old| old.target.stream != snapshot.target.stream)
                    {
                        self.playing.clear();
                        self.previous = None;
                    }
                    self.playing
                        .update(snapshot, self.previous.as_ref(), &self.source.events);
                } else {
                    self.playing.clear();
                }
                self.previous = update;
                true
            }
        }
    }
}

struct NowPlaying {
    info: Retained<MPNowPlayingInfoCenter>,
    buttons: [RemoteButton; 5],
    artwork: Option<Retained<MPMediaItemArtwork>>,
}

impl NowPlaying {
    fn new() -> Self {
        // Both centers and their metadata are managed on the AppKit thread.
        unsafe {
            let center = MPRemoteCommandCenter::sharedCommandCenter();
            let buttons = [
                (center.playCommand(), Command::Play),
                (center.pauseCommand(), Command::Pause),
                (center.togglePlayPauseCommand(), Command::PlayPause),
                (center.nextTrackCommand(), Command::Next),
                (center.previousTrackCommand(), Command::Previous),
            ]
            .map(|(remote, command)| {
                remote.setEnabled(false);
                RemoteButton {
                    remote,
                    command,
                    registration: None,
                }
            });
            Self {
                info: MPNowPlayingInfoCenter::defaultCenter(),
                buttons,
                artwork: None,
            }
        }
    }

    fn update(
        &mut self,
        snapshot: &Snapshot,
        previous: Option<&Snapshot>,
        events: &SyncSender<Event>,
    ) {
        if previous.is_none_or(|old| old.controls() != snapshot.controls()) {
            for button in &mut self.buttons {
                button.replace_handler(snapshot.controls(), events);
            }
        }
        if previous.is_none_or(|old| old.artwork != snapshot.artwork) {
            self.artwork = snapshot.artwork.as_ref().and_then(artwork);
        }
        let state_changed = previous.is_none_or(|old| old.playing != snapshot.playing);
        if state_changed || snapshot.metadata_changed(previous) {
            let title = NSString::from_str(snapshot.track.display_title());
            let artist = NSString::from_str(&snapshot.track.artist);
            let album = NSString::from_str(&snapshot.track.album);
            let rate = NSNumber::numberWithDouble(if snapshot.playing { 1.0 } else { 0.0 });
            unsafe {
                let mut keys = vec![
                    MPMediaItemPropertyTitle,
                    MPMediaItemPropertyArtist,
                    MPMediaItemPropertyAlbumTitle,
                    MPNowPlayingInfoPropertyPlaybackRate,
                ];
                let mut values: Vec<&AnyObject> = vec![&title, &artist, &album, &rate];
                if let Some(cover) = &self.artwork {
                    keys.push(MPMediaItemPropertyArtwork);
                    values.push(cover);
                }
                let info = NSDictionary::from_slices(&keys, &values);
                self.info.setNowPlayingInfo(Some(&info));
                if state_changed {
                    self.info.setPlaybackState(if snapshot.playing {
                        MPNowPlayingPlaybackState::Playing
                    } else {
                        MPNowPlayingPlaybackState::Paused
                    });
                }
            }
        }
    }

    fn clear(&mut self) {
        for button in &mut self.buttons {
            button.clear();
        }
        self.artwork = None;
        unsafe {
            self.info.setNowPlayingInfo(None);
            self.info
                .setPlaybackState(MPNowPlayingPlaybackState::Stopped);
        }
    }
}

impl Drop for NowPlaying {
    fn drop(&mut self) {
        self.clear();
    }
}

struct RemoteButton {
    remote: Retained<MPRemoteCommand>,
    command: Command,
    registration: Option<Retained<AnyObject>>,
}

impl RemoteButton {
    fn replace_handler(&mut self, target: Option<Target>, events: &SyncSender<Event>) {
        self.clear();
        let command = self.command;
        let events = events.clone();
        let handler = RcBlock::new(move |_: NonNull<MPRemoteCommandEvent>| {
            if let Some(target) = target {
                if events.try_send(Event { target, command }).is_ok() {
                    MPRemoteCommandHandlerStatus::Success
                } else {
                    MPRemoteCommandHandlerStatus::CommandFailed
                }
            } else {
                MPRemoteCommandHandlerStatus::NoActionableNowPlayingItem
            }
        });
        unsafe {
            self.registration = Some(self.remote.addTargetWithHandler(&handler));
            self.remote.setEnabled(target.is_some());
        }
    }

    fn clear(&mut self) {
        unsafe {
            self.remote.setEnabled(false);
            if let Some(registration) = self.registration.take() {
                self.remote.removeTarget(Some(&registration));
            }
        }
    }
}

fn artwork(cover: &Artwork) -> Option<Retained<MPMediaItemArtwork>> {
    let data = NSData::from_vec(cover.png()?);
    let image = NSImage::initWithData(NSImage::alloc(), &data)?;
    let size = image.size();
    let handler = RcBlock::new(move |requested: NSSize| {
        let result = NSImage::initWithData(NSImage::alloc(), &data).map_or_else(
            || image.clone(),
            |resized| {
                resized.setSize(requested);
                resized
            },
        );
        NonNull::new(Retained::autorelease_return(result)).unwrap()
    });
    Some(unsafe {
        MPMediaItemArtwork::initWithBoundsSize_requestHandler(
            MPMediaItemArtwork::alloc(),
            size,
            &handler,
        )
    })
}
