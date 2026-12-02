# AirPlay playback mode implementation plan

## What the listener gets

Press `s`, open **Playback mode**, choose a mode, and select **Save**. Changing the selection in the dialog keeps the current song playing until the listener applies it.

| Playback mode | Receiver setting | When to choose it |
| --- | --- | --- |
| Responsive (default) | Use the existing UxPlay arguments | When you want play, pause, and skip to respond quickly. |
| Synced to iPhone | Add `-async` | When you want the speakers to follow the lyrics or video on the iPhone. iOS typically buffers about two seconds in this mode. |

This proposal treats “quality” as UxPlay's recommended timing mode for listening to music. Both choices receive the audio stream sent by the iPhone. Apple Music's source quality is selected on the phone under **Settings → Apps → Music → Audio Quality**. [UxPlay audio-only playback](https://github.com/FDH2/UxPlay/blob/v1.73.7/README.md#after-installation) · [Apple Music audio quality](https://support.apple.com/en-us/118295)

## What happens during the switch

1. If an iPhone is connected, including while music is paused, show **Restart AirPlay? Playback will stop. Reconnect to “Living Room” in Apple Music.** Use the proposed speaker name and offer **Cancel** and **Restart**. Cancel keeps the current connection active. With no sender connected, Save can apply the change immediately.
2. Restart UxPlay once with the selected mode and speaker name. Keep the terminal player open and show **Restarting AirPlay…** until the receiver is ready.
3. As soon as the new process advertises AirPlay, save the settings and show **Reconnect to “Living Room” in Apple Music** if the phone is disconnected. The restart takes as long as shutdown and discovery require. Hearing music again also depends on the phone reconnecting and buffering.
4. If startup fails, the existing 10-second advertisement deadline expires, or writing the settings fails, restart with the last saved name and mode. Show the error and keep the draft available for retry. If restoring also fails, use the player's existing **Save & retry** action.

## Implementation and acceptance checks

- [ ] **Persist the choice.** In `src/settings.rs`, introduce `AudioMode::{Responsive, Synced}` and a serde-defaulted `Settings::audio_mode` field. Test loading an existing settings file without that field and saving and reloading each mode.
- [ ] **Launch the selected mode.** In `src/receiver.rs`, pass the mode through `Receiver::spawn` and `Receiver::start`. Append a standalone `-async` for Synced. UxPlay applies its clock setting to the final speaker sink in the existing pipeline. The `async=false` on the visualizer's `fdsink` has a separate GStreamer purpose. Update the `Receiver::start` test callers in `src/main.rs` and `src/receiver.rs`.
- [ ] **Apply and recover through one restart.** In `src/app.rs`, compare the effective speaker name and audio mode on Save. Use the draft values for the new process and the saved values for initial launch and recovery. Reuse `Goal::Save`, `Goal::Restore`, session cleanup, and the advertisement check. Extend the fake receiver to record launch arguments and counts. Check both switch directions, a combined rename and mode change, cancellation, timeout, and restoration after a save error. Saving the current mode or changing only a display preference should leave an active stream playing.
- [ ] **Expose the setting in the terminal.** In `src/settings.rs` and `src/ui.rs`, add the row to keyboard navigation and mouse targets. Generalize the rename confirmation to explain the pending change. Test a connected sender, an idle receiver, and the compact Settings layout. Keep the lyric timing shortcuts independent.
- [ ] **Verify on an iPhone.** Document the setting in `README.md` and run the repository's formatting, Clippy, and locked test commands. In Apple Music, play a song with timed lyrics, switch modes in both directions, reselect the receiver, and check the words against the sound. Check pause, skip, and the visualizer after reconnecting. Record time from confirmation to receiver readiness separately from time until audio resumes.

## If “quality” means a separate sound setting

One feasible receiver-side choice is **output resampling quality**, which affects playback when the computer converts between sample rates. Prototype Standard (GStreamer quality 4) and High (10) on the branch feeding the speakers. The explicit resampler in the current player feeds the spectrum visualizer. Verify the speaker branch with a 44.1 kHz input and a 48 kHz output before exposing the choice. If included, persist it independently and apply both changes in one restart. [GStreamer audioresample](https://gstreamer.freedesktop.org/documentation/audioresample/index.html)
