# AirPlay playback mode implementation plan

## What the listener gets

Press `s`, open **Playback timing**, choose a mode, and select **Save**. Changing the selection in the dialog keeps the current song playing until the listener applies it.

| Playback mode | Receiver setting | When to choose it |
| --- | --- | --- |
| Responsive (default) | Use the existing UxPlay arguments | When you want play, pause, and skip to respond quickly. |
| Synced to iPhone | Add `-async` | When you want the speakers to follow the lyrics or video on the iPhone. iOS typically buffers about two seconds in this mode. |

This proposal treats “quality” as UxPlay's recommended timing mode for listening to music. Both choices receive the audio stream sent by the iPhone. Apple Music's source quality is selected on the phone under **Settings → Apps → Music → Audio Quality**. [UxPlay audio-only playback](https://github.com/FDH2/UxPlay/blob/v1.73.7/README.md#after-installation) · [Apple Music audio quality](https://support.apple.com/en-us/118295)

## What happens during the switch

1. If an iPhone is connected, including while music is paused, offer **Switch now**, **Switch after disconnect**, and **Cancel**. Explain that switching now stops the music and that the listener can reselect the speaker in Apple Music. Cancel keeps the current connection active. With no sender connected, Save can apply the change immediately.
2. For **Switch after disconnect**, save the pending choice separately from the last working settings. Keep the current receiver running through pauses and track changes. Apply the choice when the sender disconnects, or on the next launch if the player exits first.
3. When the switch is due, restart UxPlay once with the selected mode and speaker name. Keep the terminal player open and show **Restarting AirPlay…** until the receiver is ready.
4. As soon as the new process advertises AirPlay, save the settings as active, clear the pending choice, and show **Reconnect to “Living Room” in Apple Music** using the configured speaker name if the phone is disconnected. Hearing music again also depends on the phone reconnecting and buffering.
5. If startup fails, the existing 10-second advertisement deadline expires, or writing the settings fails, restore the last working name and mode. Show the error and keep the draft available for a manual retry. If restoring also fails, offer **Retry** on the player screen and **Save & retry** in Settings.

## Playback and connection feedback

- Label the bracket shortcuts **Lyrics later** (`[`) and **Lyrics earlier** (`]`). Show the adjustment in words, such as **0.50 s earlier**, so listeners can tell which timing control they are changing.
- Use the playback state already published to desktop media controls to show **Space Pause** or **Space Play**. When the computer cannot control a connected sender, show **Use playback controls on your iPhone** where the shortcuts normally appear.
- On first connection, show **On your iPhone, open Now Playing → AirPlay → Living Room** using the configured speaker name. If the receiver fails to start, show the reason and a **Retry** action on the player screen.

## Implementation and acceptance checks

- [ ] **Persist the choice.** In `src/settings.rs`, introduce `AudioMode::{Responsive, Synced}` and a serde-defaulted `Settings::audio_mode` field. Test loading an existing settings file without that field and saving and reloading each mode.
- [ ] **Launch the selected mode.** In `src/receiver.rs`, pass the mode through `Receiver::spawn` and `Receiver::start`. Append a standalone `-async` for Synced. UxPlay applies its clock setting to the final speaker sink in the existing pipeline. The `async=false` on the visualizer's `fdsink` has a separate GStreamer purpose. Update the `Receiver::start` test callers in `src/main.rs` and `src/receiver.rs`.
- [ ] **Apply and recover through one restart.** In `src/app.rs`, compare the effective speaker name and audio mode on Save. Launch with the pending choice when one exists, and use the last working settings for recovery. Reuse `Goal::Save`, `Goal::Restore`, session cleanup, and the advertisement check. Extend the fake receiver to record launch arguments and counts. Check both switch directions, a combined rename and mode change, cancellation, timeout, and restoration after a save error. Saving the current mode or changing only a display preference should leave an active stream playing.
- [ ] **Expose the setting in the terminal.** In `src/settings.rs` and `src/ui.rs`, add the row to keyboard navigation and mouse targets. Generalize the rename confirmation to explain the pending change. Test a connected sender, an idle receiver, and the compact Settings layout. Keep the lyric timing shortcuts independent.
- [ ] **Exercise the deferred switch and feedback.** Verify that a pause or track change keeps the current receiver running, a sender disconnect triggers one restart, and a pending choice survives relaunch. Test the playback hints with and without sender controls at 72 columns and check that Retry starts the receiver from the player screen.
- [ ] **Verify on an iPhone.** Document the setting in `README.md` and run the repository's formatting, Clippy, and locked test commands. In Apple Music, play a song with timed lyrics, switch modes in both directions, reselect the receiver, and check the words against the sound. Check pause, skip, and the visualizer after reconnecting. Record time from confirmation to receiver readiness separately from time until audio resumes.

## If “quality” means a separate sound setting

One feasible receiver-side choice is **output resampling quality**, which affects playback when the computer converts between sample rates. Prototype Standard (GStreamer quality 4) and High (10) on the branch feeding the speakers. The explicit resampler in the current player feeds the spectrum visualizer. Verify the speaker branch with a 44.1 kHz input and a 48 kHz output before exposing the choice. If included, persist it independently and apply both changes in one restart. [GStreamer audioresample](https://gstreamer.freedesktop.org/documentation/audioresample/index.html)
