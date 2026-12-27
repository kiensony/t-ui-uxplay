# t-ui-uxplay

**Turn your computer into an AirPlay speaker.** Pick a song in Apple Music on your iPhone, then follow synced lyrics, skip tracks, and tune a 16-band equalizer from your terminal on **Linux, macOS, or Windows**.

[Download](https://github.com/kiensony/t-ui-uxplay/releases/latest) · [Install](#install) · [Controls](#controls) · [Visualizers](#visualizers) · [Equalizer](#equalizer) · [Build from source](#build-from-source)

![Now Playing in Kitty with album art on the left, words highlighted as they are sung on the right, and playback controls below](assets/screenshots/now-playing.png)

*Now Playing in Kitty with “Local to the Sea,” a fictional track with original artwork and lyrics.*

## Install

The screenshots show `main`. For the **16-band equalizer**, desktop media controls, and playback timing options added after **v1.0.0**, [build from source](#build-from-source) or use your platform’s archive from a [GitHub Actions build](https://github.com/kiensony/t-ui-uxplay/actions/workflows/build.yml?query=branch%3Amain).

For the latest release, download the archive for your computer and extract it. Keep the `uxplay` folder beside the executable. It contains [UxPlay](https://github.com/FDH2/UxPlay), libplist, their source code, licenses, and build scripts.

| Download | Run in the extracted folder |
| --- | --- |
| [Linux x64](https://github.com/kiensony/t-ui-uxplay/releases/latest/download/t-ui-uxplay-x86_64-unknown-linux-gnu.tar.gz) | `./t-ui-uxplay` |
| [macOS · Apple silicon](https://github.com/kiensony/t-ui-uxplay/releases/latest/download/t-ui-uxplay-aarch64-apple-darwin.tar.gz) | `./t-ui-uxplay` |
| [macOS · Intel](https://github.com/kiensony/t-ui-uxplay/releases/latest/download/t-ui-uxplay-x86_64-apple-darwin.tar.gz) | `./t-ui-uxplay` |
| [Windows x64](https://github.com/kiensony/t-ui-uxplay/releases/latest/download/t-ui-uxplay-x86_64-pc-windows-msvc.zip) | `.\t-ui-uxplay.exe` |

### Linux

On Ubuntu 22.04 or Debian 12, install the runtime packages before launching the player.

```sh
sudo apt install libssl3 libavahi-compat-libdnssd1 avahi-daemon avahi-utils \
  gstreamer1.0-libav gstreamer1.0-plugins-good gstreamer1.0-plugins-bad coreutils
```

Make sure Avahi is running. Launch the player as your desktop user so GStreamer can reach PipeWire, PulseAudio, or ALSA. If your distribution ships different shared library versions, install [its UxPlay package](https://github.com/FDH2/UxPlay/blob/v1.73.7/README.md#linux) and run `./t-ui-uxplay --uxplay uxplay`.

### macOS

Install the [GStreamer 1.28 macOS Universal runtime](https://gstreamer.freedesktop.org/download/#macos) and run `brew install openssl@3` using Homebrew’s standard installation path for your Mac.

### Windows

Open PowerShell in Windows Terminal and run the command above from the extracted folder. The ZIP includes GStreamer, OpenSSL, and the MinGW runtime. The bundled UxPlay 1.74 development build uses built-in mDNS on an IPv4 interface with a gateway.

## Connect and control playback

1. Connect your iPhone and computer to the same local network.
2. Start the player and wait for **Ready**.
3. In Apple Music, open **Now Playing**, tap **AirPlay**, and select **t-ui-uxplay** from the audio devices.
4. Start a song. The terminal shows **Connected** and displays the track details your phone sends.

This is an audio-only receiver. If the speaker is missing, check that your network allows mDNS discovery and AirPlay traffic. If the player can’t start or advertise within ten seconds, it shows **Receiver unavailable**. Press `r` to retry or open **Settings → Save & retry**.

### Controls

| Key | Action |
| --- | --- |
| `Space` | Play or pause |
| `p` / `n` | Previous or next track |
| `v` | Cycle through Cover, Ribbons, and Spectrum |
| `e` | Open the 16-band equalizer |
| `↑` / `↓` | Scroll lyrics |
| `[` / `]` | Delay or advance lyrics by 250 ms |
| `s` | Open Settings |
| `d` | Toggle Discord Rich Presence |
| `r` | Retry an unavailable receiver |
| `q` | Quit and stop the receiver |

You can also click the controls under the cover. Playback buttons become available when the player discovers the sender’s remote control service (DACP). On Linux, `avahi-browse` from `avahi-utils` handles discovery.

While connected, use your media keys, the Windows media flyout, macOS Control Center, or a Linux desktop with MPRIS support. Desktop controls work with the terminal in the background or Settings open. The media card stays visible while paused. If Windows rejects an update, the player retries and shows the error in Settings.

## Visualizers

Press `v` to swap the cover for a live view of the audio. **Ribbons** draws twisting trails that react to the music. **Spectrum** shows up to 24 frequency bands with peak markers.

| Ribbons | Spectrum |
| :---: | :---: |
| ![Ribbons view with intertwined cyan and pink trails](assets/screenshots/ribbons.png) | ![Spectrum view with colored bars and peak markers from 50 Hz to 12 kHz](assets/screenshots/spectrum.png) |

**Cover** is the default. Kitty and Ghostty display full-resolution artwork. Other terminals use colored character cells, and narrow windows switch to a text layout. To keep a view across launches, choose **Settings → Default view**.

## Equalizer

Press `e` to adjust the sound through your speakers. The EQ starts on **Flat**. Try one of six presets or tune all 16 bands yourself.

![The 16-band equalizer in Live preview with a Custom curve and the 60 Hz band selected at +7 dB](assets/screenshots/equalizer.png)

| Control | Action |
| --- | --- |
| `Tab` / `Shift+Tab` or click ‹ / › | Next or previous preset |
| `←` / `→` | Select a band from 25 Hz to 16.5 kHz |
| `↑` / `↓` or scroll over a band | Adjust by 1 dB, from −12 to +12 dB |
| Click or drag a fader | Set its gain. Click a frequency label to select it. |
| `0` | Reset the selected band to 0 dB |
| `r` / `c` | Switch to Flat or recall your Custom curve |
| `Enter` / `Esc` | Save or discard changes |

The presets are **Bass boost**, **Vocals**, **Treble boost**, **Rock**, **Acoustic**, and **Electronic**. Editing one copies it into **Custom**. Switching presets keeps your custom curve. If you opened the editor from **Settings**, choose **Done** and then **Save**.

- **Live preview** lets you hear changes as you make them with the bundled receiver. Press `Esc` to undo the preview.
- **On restart** appears with stock UxPlay. Save the curve, then choose **Switch now** and reconnect, or **Switch after disconnect** to finish the current session.

The [GStreamer equalizer](https://gstreamer.freedesktop.org/documentation/equalizer/equalizer-nbands.html) processes the audio before it reaches the speakers and visualizers. Boosts can reduce the overall level because the player reserves headroom to limit clipping.

## Settings

Press `s` or click **Settings**. Move between fields with `Tab` and `Shift+Tab`, press `Enter` to edit a field, and choose **Save** to keep your changes. Press `Esc` to discard the draft.

- **Speaker name** sets the name in the AirPlay picker. Use up to 50 UTF-8 bytes. Renaming restarts the receiver and asks for confirmation if a sender is connected. Reconnect using the new name.
- **Playback timing** starts on **Responsive** for faster controls. Pick **Synced to iPhone** to align the speakers with lyrics or video on the phone. This uses [UxPlay’s `-async` option](https://github.com/FDH2/UxPlay/blob/v1.73.7/README.md#after-installation). A pause or skip can take about two seconds to hear.
- **Color palette** previews **Default**, **Femboy** (soft pink and light blue), or **Transgirl** (deep pink and royal blue) across the player and visualizers.
- **Online lyrics** is on by default. Turn it off to clear the lyrics panel and stop lookups.

Changing playback timing restarts AirPlay. Choose **Switch now** to reconnect right away or **Switch after disconnect** to apply the change when the receiver is idle or next starts. If the switch fails, the player tries to restore the previous configuration.

<details>
<summary>Settings file and command-line overrides</summary>

| Platform | File |
| --- | --- |
| Linux | `$XDG_CONFIG_HOME/t-ui-uxplay/settings.json` or `~/.config/t-ui-uxplay/settings.json` |
| macOS | `~/Library/Application Support/t-ui-uxplay/settings.json` |
| Windows | `%APPDATA%\t-ui-uxplay\settings.json` |

The flags `--name`, `--no-online-lyrics`, and `--discord-app-id` override and lock their fields for one launch. This command starts a speaker named Living Room with online lyrics disabled.

```sh
./t-ui-uxplay --name "Living Room" --no-online-lyrics
```

</details>

### Lyrics

**Word sync** highlights words as they’re sung. **Line sync** follows one line at a time. When timing is unavailable, you can scroll the text manually. After you scroll timed lyrics, automatic following resumes after eight seconds.

If lyrics lag, press `]` to advance them. If they appear too soon, press `[` to delay them. Each press changes the timing by 250 ms for the current run.

<details>
<summary>How lyric lookup and timing work</summary>

The player sends the title, artist, album, and available duration to [LRCLIB](https://lrclib.net/docs#lyrics-record-fields). If a match has only line timings, it checks for word timings on another release with the same title, artist, and a similar duration.

Results, including missing lyrics, stay cached until you quit. The player retries temporary failures while the same song is playing, starting after two seconds and waiting up to a minute between attempts. UxPlay reports whole seconds. The player estimates progress between updates and holds the estimate when updates stop.

</details>

## Discord Rich Presence

Sharing starts **Off** every time you launch the player.

1. Create an application in the [Discord Developer Portal](https://discord.com/developers/applications). Set its name and **App Icon**, then copy its **Application ID**.
2. Open **Settings → Discord Application ID**, paste the ID, and choose **Save**.
3. Sign in to the Discord desktop app on the same computer. Press `d` or click **Discord** to start sharing. Press it again to stop.

**Sharing** means the player is connected to Discord. **Unavailable** means the ID is missing or the player couldn’t connect or publish. The player retries while sharing is enabled. Saving a different ID switches applications. Clear the field and save to remove it.

Discord shows **Listening to** with the track title, or the application name when the title is unavailable. The card shows the artist and a progress bar when timing is available. It follows seeks and switches to elapsed and total time as text after three seconds without progress. Turning sharing off or quitting clears the activity.

While connected to Discord, the player sends album and artist names to [MusicBrainz](https://musicbrainz.org/doc/MusicBrainz_API) to find public artwork in the [Cover Art Archive](https://musicbrainz.org/doc/Cover_Art_Archive). Discord uses the app icon while a lookup is pending, when a cover is unavailable, or when the sender disconnects. The artwork received over AirPlay stays on your computer.

## Build from source

From the repository root, use Rust 1.88 or newer. If you already have UxPlay on your `PATH`, install the terminal app with Cargo.

```sh
cargo install --locked --path .
t-ui-uxplay --name "Living Room"
```

For **live EQ** on Linux or macOS, install the build dependencies listed in the [release workflow](https://github.com/kiensony/t-ui-uxplay/blob/main/.github/workflows/build.yml), then build the player and its matching receiver together.

```sh
cargo build --locked --release
bash .github/scripts/bundle-uxplay.sh target/release/uxplay
./target/release/t-ui-uxplay
```

The player looks for a bundled receiver first, then `uxplay` on `PATH`. Use `--uxplay /path/to/uxplay` to select a specific executable. External receivers use `stdbuf` on Linux and `gstdbuf` from Homebrew coreutils on macOS. On Windows, a custom UxPlay build needs UTF-8 command-line support for Unicode speaker names and unbuffered logs to confirm renames.

<details>
<summary>Windows DLL sources</summary>

The Windows build copies these DLLs from MSYS2 UCRT64 packages.

| Bundled DLL | MSYS2 UCRT64 package | Source recipe |
| --- | --- | --- |
| `libgcc_s_seh-1.dll` | `mingw-w64-ucrt-x86_64-libgcc` | [GCC](https://github.com/msys2/MINGW-packages/tree/master/mingw-w64-gcc) |
| `libstdc++-6.dll` | `mingw-w64-ucrt-x86_64-libstdc++` | [GCC](https://github.com/msys2/MINGW-packages/tree/master/mingw-w64-gcc) |
| `libwinpthread-1.dll` | `mingw-w64-ucrt-x86_64-libwinpthread` | [MinGW-w64 winpthreads](https://github.com/msys2/MINGW-packages/tree/master/mingw-w64-winpthreads) |
| `libcrypto-4-x64.dll` | `mingw-w64-ucrt-x86_64-openssl` | [OpenSSL](https://github.com/msys2/MINGW-packages/tree/master/mingw-w64-openssl) |

Each Windows ZIP includes `uxplay/runtime-licenses/MSYS2-runtime-sources.txt`. It lists the exact package versions, licenses, and source archive URLs for the bundled MSYS2 runtime, including GStreamer and its dependencies.

</details>

## Verify

```sh
cargo +1.88.0 fmt --all -- --check
cargo +1.88.0 clippy --locked --all-targets -- -D warnings
cargo +1.88.0 test --locked
cargo +1.88.0 build --locked --release
```

<details>
<summary>Integration tests and release checklist</summary>

On Linux, test MPRIS in a private D-Bus session.

```sh
dbus-run-session -- cargo +1.88.0 test --locked private_dbus_media_session -- --ignored
```

On Linux or macOS with `gst-launch-1.0` and the GStreamer Good plug-ins, measure all 16 bands without opening a sound device.

```sh
cargo +1.88.0 test --locked gstreamer_equalizer -- --ignored
```

Before release, use an iPhone on the same network to test the packaged binaries on Linux with MPRIS, Windows Terminal, an Intel Mac, and an Apple silicon Mac.

- Rename the speaker, reconnect, and check sound, track changes, cover art, lyrics, pause, seeking, and disconnect cleanup. Check Kitty graphics and a fallback terminal.
- With a DACP-capable sender, test Previous, Play/Pause, and Next in the terminal, through the desktop, and with media keys. Try another app in the foreground and leave Settings open. Check that the media card disappears on disconnect, rename, and quit.
- Switch to **Synced to iPhone**, reconnect, and compare timed lyrics on the phone with the audio and visualizer. Queue **Responsive** and disconnect. Measure the receiver restart and the return of sound separately.
- Preview Bass boost, change a band, and cancel. Verify continuous playback and the original sound. Save a Custom curve, relaunch, and try `r` and `c`. With stock UxPlay, queue a change and check it after reconnecting.
- From a second Discord account, check the Listening title, artist, artwork, and progress bar. Seek in both directions, pause for three seconds, resume, and change tracks. Check the fallback icon, disconnect behavior, and activity cleanup when sharing stops or the player quits.

</details>

## GitHub Actions

Pull requests and pushes to `main` run [Build and release](https://github.com/kiensony/t-ui-uxplay/actions/workflows/build.yml). Each successful platform job uploads its archive to the workflow run. You can also start the workflow manually. To publish all four archives to GitHub Releases, push a version tag such as `v1.1.0` after the workflow is on `main`.
