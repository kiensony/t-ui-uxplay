# t-ui-uxplay

A music-only AirPlay receiver for the terminal. Select it from Apple Music’s AirPlay audio menu to play through your computer’s speakers and see the track, cover art, and lyrics in the terminal.

## Install

Release archives for Linux x64, Windows x64, and Intel and Apple Silicon Macs include UxPlay and libplist. Keep the `uxplay` folder beside the player executable and install the runtime dependencies for your system below. The folder also includes the source, licenses, and build script. [GitHub Releases](https://github.com/kiensony/t-ui-uxplay/releases)

After installing the dependencies for your system, extract the archive and run `./t-ui-uxplay` on Linux or macOS, or `.\t-ui-uxplay.exe` in PowerShell.

### Linux

On Ubuntu 22.04 or Debian 12:

```sh
sudo apt install libssl3 libavahi-compat-libdnssd1 avahi-daemon avahi-utils \
  gstreamer1.0-libav gstreamer1.0-plugins-good gstreamer1.0-plugins-bad coreutils
```

Run the player as your desktop user so GStreamer can reach your PipeWire, PulseAudio, or ALSA output. Avahi must be running, and the Linux desktop and sender must be on a network that allows mDNS discovery and AirPlay traffic. The `avahi-browse` utility from `avahi-utils` resolves senders that advertise DACP controls.

If your distribution ships different shared library versions, install its UxPlay package and use `--uxplay uxplay`. [UxPlay for Linux](https://github.com/FDH2/UxPlay/blob/v1.73.7/README.md#linux)

### macOS

Install the official GStreamer 1.28 macOS Universal runtime package and run `brew install openssl@3` using the standard Homebrew prefix for your Mac. [GStreamer downloads](https://gstreamer.freedesktop.org/download/#macos)

### Windows

Extract the entire Windows ZIP and run `t-ui-uxplay.exe` in Windows Terminal. The archive includes the UxPlay audio runtime, including GStreamer, OpenSSL, and the MinGW DLLs.

The Windows archive uses a pinned UxPlay 1.74 development build with built-in mDNS. It advertises AirPlay on an IPv4 interface with a gateway.

#### Windows DLL sources

The Windows build copies these DLLs from MSYS2 UCRT64 packages.

| Bundled DLL | MSYS2 UCRT64 package | Source recipe |
| --- | --- | --- |
| `libgcc_s_seh-1.dll` | `mingw-w64-ucrt-x86_64-libgcc` | [GCC](https://github.com/msys2/MINGW-packages/tree/master/mingw-w64-gcc) |
| `libstdc++-6.dll` | `mingw-w64-ucrt-x86_64-libstdc++` | [GCC](https://github.com/msys2/MINGW-packages/tree/master/mingw-w64-gcc) |
| `libwinpthread-1.dll` | `mingw-w64-ucrt-x86_64-libwinpthread` | [MinGW-w64 winpthreads](https://github.com/msys2/MINGW-packages/tree/master/mingw-w64-winpthreads) |
| `libcrypto-4-x64.dll` | `mingw-w64-ucrt-x86_64-openssl` | [OpenSSL](https://github.com/msys2/MINGW-packages/tree/master/mingw-w64-openssl) |

Each Windows ZIP includes `uxplay/runtime-licenses/MSYS2-runtime-sources.txt`. It lists the exact package versions, licenses, and source archive URLs for the bundled MSYS2 runtime, including GStreamer and its dependencies.

### Build from source

Build with Rust 1.88 or newer:

```sh
cargo install --locked --path .
t-ui-uxplay --name "Living Room"
```

Use `--uxplay /path/to/uxplay` to select a binary explicitly. Otherwise, the player tries the bundled copy first and then looks for `uxplay` on `PATH`. External copies use `stdbuf` on Linux or `gstdbuf` from Homebrew coreutils on macOS. The default receiver name is `t-ui-uxplay`.

For a local Linux or macOS build with live EQ, install the [release workflow’s build dependencies](.github/workflows/build.yml) and run these commands from the repository root.

```sh
cargo build --locked --release
bash .github/scripts/bundle-uxplay.sh target/release/uxplay
./target/release/t-ui-uxplay
```

On Windows, a custom UxPlay executable needs UTF-8 command-line support for Unicode speaker names and unbuffered logs to confirm renames. The bundled executable includes both.

## Connect and control playback

1. Open Apple Music on your iPhone. From Now Playing, tap AirPlay and select the receiver in the audio device list.
2. Start a song. Album art uses Kitty graphics in Kitty and Ghostty, colored character cells in other terminals, and a text layout when the window is narrow.
3. Use the controls below the artwork or track details. They become available when the sender’s local DACP service resolves.

While an AirPlay stream is connected, t-ui-uxplay also appears in the Windows media flyout, macOS Control Center’s Now Playing panel, and Linux desktops with MPRIS support. Use Play, Pause, Next, and Previous there or use the media keys your desktop routes to the player. Native controls work while the terminal is in the background or Settings is open. The card stays visible while paused and while DACP controls are unavailable.

On Windows, the player retries if the media flyout rejects an update. Open **Settings** to see the error while it retries.

| Key | Action |
| --- | --- |
| `p` | Previous |
| `Space` | Play/Pause |
| `n` | Next |
| `d` | Toggle Discord |
| `v` | Cycle through Cover, Ribbons, and Spectrum |
| `e` | Open the 16-band equalizer |
| `s` | Open Settings |
| `↑` / `↓` | Scroll lyrics |
| `[` / `]` | Delay or advance lyrics by 250 ms |
| `r` | Retry when the AirPlay receiver is unavailable |
| `q` | Quit and stop the receiver |

The Ribbons preset uses the live AirPlay audio to rotate and warp neon trails. Spectrum shows 24 frequency bands with falling bars and peak markers. Press `v` to change the view for the current run.

## Equalizer

Press `e` or open **Settings → Equalizer**. The EQ starts on **Flat**. It changes the sound on the receiver and feeds the same audio to Ribbons and Spectrum. Boosting a band can lower the overall level because the player leaves room for overlapping boosts to reduce clipping.

| Control | Action |
| --- | --- |
| `Tab` / `Shift+Tab` or click ‹ / › | Step through Flat, Bass boost, Vocals, Treble boost, Rock, Acoustic, Electronic, and Custom |
| `←` / `→` | Select a band from 25 Hz to 16.5 kHz |
| `↑` / `↓` | Adjust by 1 dB, from −12 to +12 dB |
| Click or drag a fader | Set the gain. Click its label to select the band. |
| Scroll over a band | Adjust by 1 dB per step |
| `0` | Reset the selected band to 0 dB |
| `r` / `c` | Switch to Flat or recall your Custom curve |
| `Enter` / `Esc` | Save or discard changes. When opened from Settings, **Done** returns to the draft. Choose **Save** there to keep it. |

Adjusting a preset copies it into **Custom**. Switching presets keeps that custom curve. The bundled UxPlay supports **Live preview** while music plays. Press `Esc` to undo the preview.

With a stock UxPlay executable, the editor shows **On restart**. Save to apply the EQ. If a sender is connected, choose **Switch now** and reconnect in Apple Music, or choose **Switch after disconnect** to finish listening first. The filter uses [GStreamer’s equalizer-nbands](https://gstreamer.freedesktop.org/documentation/equalizer/equalizer-nbands.html) from the Good plug-ins.

## Settings

Click **Settings** or press `s`. Use `Tab` and `Shift+Tab` to move between fields, `Enter` to activate a field, and `Esc` to discard the draft. Enter a speaker name of up to 50 UTF-8 bytes. Choose **Save** to apply your changes. A rename restarts AirPlay and asks for confirmation if a sender is connected. Then reconnect using the new name.

**Playback timing** defaults to **Responsive** for quicker playback controls. Choose **Synced to iPhone** to align the speakers with the lyrics or video on the phone. In this mode UxPlay uses `-async`, and pause or skip can take about two seconds to be heard. [UxPlay audio-only playback](https://github.com/FDH2/UxPlay/blob/v1.73.7/README.md#after-installation)

Saving a new timing mode restarts AirPlay. With an iPhone connected, choose **Switch now** for a brief interruption or **Switch after disconnect** to keep the current session playing. The player applies the queued change when the receiver is idle after disconnect, or on the next launch. Select the receiver again in Apple Music when needed. If the switch fails, the player tries to restore the previous receiver.

If AirPlay fails to start or advertise within ten seconds, the player shows the error. Click **Retry** or press `r` to try again. Open Settings and select **Save & retry** to apply settings along with a retry.

**Color palette** starts on **Default**. Click the field or press `Enter` to cycle through **Femboy** (soft pink and light blue), **Transgirl** (deep pink and royal blue), and **Default**. The player and visualizers preview each choice. Choose **Save** to use it in future sessions.

**Online lyrics** starts On and **Default view** starts on Cover. Settings are stored in `t-ui-uxplay/settings.json` under `$XDG_CONFIG_HOME` (or `~/.config`) on Linux, `~/Library/Application Support` on macOS, and `%APPDATA%` on Windows. `--name`, `--no-online-lyrics`, and `--discord-app-id` override and lock their corresponding fields for that launch.

LRCLIB lookups send the title, artist, album, and available duration. If the first result has line timings, the player also checks for word timings on a release with the same song, artist, and a similar duration. If a lookup fails temporarily, the player retries while the song is current, starting after two seconds and waiting up to a minute between attempts. Matches and missing results are cached until the player quits. Turn **Online lyrics** off to clear the panel and stop lookups.

The lyrics panel shows **Word sync** when the words can light up progressively as they’re sung and **Line sync** when only line timings are available. UxPlay reports whole-second progress. The player compensates for rounding, estimates playback between updates, and holds the estimate when updates stop. If lyrics still lag, press `]` to advance them by 250 ms. Press `[` to move them later. The adjustment lasts for the current run. With no timing, lyrics stay in a scrollable text view. After scrolling synced lyrics, automatic following resumes after eight seconds. [LRCLIB lyrics formats](https://lrclib.net/docs#lyrics-record-fields)

## Discord Rich Presence

Create an application in the Discord Developer Portal. Give it the name you want Discord to display, set its **App Icon** for the fallback artwork, and copy its **Application ID**. In the receiver, open **Settings** with `s`, enter the ID in **Discord Application ID**, and choose **Save**. If sharing is active, the receiver switches to the new Discord application. Clear the field and save to remove the saved ID. Start the signed-in Discord desktop app on the same computer. [Discord Developer Portal](https://discord.com/developers/applications)

To override the saved ID for one launch, pass it on the command line.

```sh
t-ui-uxplay --discord-app-id YOUR_APPLICATION_ID
```

Sharing starts **Off** each launch. Click **Discord** or press `d` to scan for the desktop client's local IPC socket or Windows named pipe. **Sharing** means Discord IPC is connected. **Unavailable** means the app could not publish or reach Discord, or no application ID was configured. The player retries IPC while enabled. It clears the activity when sharing is turned off or the player quits.

Discord shows **Listening to** followed by the song title, or the configured application name when no title is available. The activity card includes the artist and a live progress bar when AirPlay reports playback position and track length. The bar follows seeks. After three seconds without progress, the card shows the last position and total length as text until playback advances again.

While connected to Discord IPC, the player sends the album and artist names to MusicBrainz to look up a public cover from the Cover Art Archive. The activity uses the application's icon while the lookup is pending, when the cover is unavailable, and when the sender disconnects. The sender's local AirPlay artwork stays on the receiver. [MusicBrainz API](https://musicbrainz.org/doc/MusicBrainz_API), [Cover Art Archive](https://musicbrainz.org/doc/Cover_Art_Archive)

## Verify

```sh
cargo +1.88.0 fmt --check
cargo +1.88.0 clippy --locked --all-targets -- -D warnings
cargo +1.88.0 test --locked
cargo +1.88.0 build --locked --release
```

On Linux, run the MPRIS integration test with `dbus-run-session -- cargo +1.88.0 test --locked private_dbus_media_session -- --ignored`.

On Linux or macOS with `gst-launch-1.0` and the Good plug-ins installed, run `cargo +1.88.0 test --locked gstreamer_equalizer -- --ignored` to measure all 16 bands using silent test signals.

Before release, stream Apple Music from an iPhone on the same network. On Linux, macOS, and Windows, rename the speaker from Settings, reconnect under the new name, and use Previous, Play/Pause, and Next. Verify audio playback, track changes, artwork, pause and seek alignment, and cleanup when the sender disconnects. Check artwork in a Kitty graphics terminal and a fallback terminal.

Switch from Responsive to Synced to iPhone while playing, then reselect the speaker. Check a song with timed lyrics on the iPhone against the computer audio and verify that the visualizer follows the sound. Queue a switch back to Responsive and confirm it applies when the phone disconnects. Time the AirPlay restart and the return of audio separately.

Press `e` during playback with the bundled receiver. Try Bass boost, adjust a band, and press `Esc`. Check that the original sound returns without interrupting playback. Save a custom curve, restart the player, and check that `r` and `c` switch between Flat and your curve. With stock UxPlay, queue an EQ change until disconnect and check the sound after reconnecting.

Use the packaged binaries in Windows Terminal, on an Intel Mac, on an Apple Silicon Mac, and in an MPRIS desktop session. With a DACP-capable sender, test the desktop buttons and hardware media keys while another app has focus and while Settings is open. Pause and resume on the sender, change tracks and artwork, and confirm the desktop card disappears on disconnect, rename, and quit.

With a Discord application ID and icon configured, view the **Listening** activity from another Discord account. Check the song title, artist, and progress bar. Seek in both directions, pause for at least three seconds, then resume and switch tracks. Verify a catalogued album shows its cover and a track with no matching cover shows the app icon. Disconnect the sender and check that the track details clear and the app icon returns. Verify the activity clears when sharing is turned off or the receiver quits.

## GitHub Actions

Pull requests and pushes to `main` run the Rust checks and upload a release archive for each platform to the workflow run. You can also run **Build and release** manually from the Actions tab. To publish all four archives to GitHub Releases, push a version tag such as `v0.1.0` after the workflow is on `main`.
