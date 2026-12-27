use crate::{
    dacp::Credentials,
    equalizer::{BANDS, Equalizer},
    settings::AudioMode,
    spectrum,
    state::Track,
};
use anyhow::{Context, Result};
use image::{DynamicImage, ImageFormat, ImageReader, Limits};
#[cfg(windows)]
use std::os::windows::fs::MetadataExt;
#[cfg(unix)]
use std::{
    fs::Permissions,
    os::unix::fs::{MetadataExt, PermissionsExt},
    time::Duration,
};
use std::{
    fs::{File, Metadata},
    io::{self, BufRead, BufReader, Cursor, Read},
    path::{Path, PathBuf},
    process::{Child, Command, ExitStatus},
    sync::mpsc::{self, Receiver as Inbox, Sender},
    thread,
    time::{Instant, SystemTime},
};
use tempfile::TempDir;

const MAX_ART_BYTES: u64 = 16 * 1024 * 1024;
const UXPLAY_EXECUTABLE: &str = if cfg!(windows) {
    "uxplay.exe"
} else {
    "uxplay"
};

pub struct Receiver {
    child: Child,
    pub logs: Inbox<LogRecord>,
    pub exports: Exports,
    pub spectrum: spectrum::Monitor,
    pub live_equalizer: bool,
    gains: [i8; BANDS],
    directory: TempDir,
}

impl Receiver {
    pub fn spawn(
        executable: Option<&Path>,
        name: &str,
        audio_mode: AudioMode,
        equalizer: Equalizer,
    ) -> Result<Self> {
        let player = std::env::current_exe().ok();
        Self::start(
            receiver_command(executable, player.as_deref()),
            name,
            audio_mode,
            equalizer,
        )
    }

    pub(crate) fn start(
        mut command: Command,
        name: &str,
        audio_mode: AudioMode,
        equalizer: Equalizer,
    ) -> Result<Self> {
        let mut builder = tempfile::Builder::new();
        builder.prefix("t-ui-uxplay-");
        #[cfg(unix)]
        builder.permissions(Permissions::from_mode(0o700));
        let directory = builder.tempdir()?;
        // Supplying an empty file keeps user UxPlay defaults from overriding this session.
        let config = directory.path().join("uxplayrc");
        File::create(&config)?;
        let exports = Exports::new(directory.path());
        let (reader, writer) = io::pipe()?;
        let (pcm, audio) = io::pipe()?;
        let spectrum = spectrum::Monitor::spawn(pcm)?;
        // In synced mode ALAC buffers can arrive about two seconds before their playback time.
        let visualizer_queue = match audio_mode {
            AudioMode::Responsive => "max-size-buffers=8",
            AudioMode::Synced => "max-size-buffers=512 max-size-time=3000000000",
        };
        // Process the stereo signal before splitting off the mono visualizer.
        // UxPlay appends its clock sync setting to the last sink in this pipeline.
        let gains = equalizer.gains();
        command.env("TUI_UXPLAY_EQ_FILE", directory.path().join("equalizer"));
        let filter = if gains == [0; BANDS] {
            // The bundled receiver inserts a bypassed filter for live editing.
            // A stock receiver keeps its original pipeline and plugin requirements.
            command.env("TUI_UXPLAY_FLAT_EQ", equalizer_filter(equalizer));
            String::new()
        } else {
            command.env_remove("TUI_UXPLAY_FLAT_EQ");
            equalizer_filter(equalizer)
        };
        let sink = format!(
            "{filter}tee name=visualizer \
             visualizer. ! queue leaky=downstream {visualizer_queue} ! audioconvert ! audioresample \
             ! audio/x-raw,format=S16LE,layout=interleaved,channels=1,rate={} \
             ! fdsink fd=0 sync=true async=false \
             visualizer. ! queue ! autoaudiosink",
            spectrum::SAMPLE_RATE,
        );
        command
            .arg("-rc")
            .arg(&config)
            .args(["-n", name, "-nh", "-vs", "0", "-d", "1"]);
        if audio_mode == AudioMode::Synced {
            command.arg("-async");
        }
        let mut child = command
            .arg("-md")
            .arg(&exports.metadata.path)
            .arg("-ca")
            .arg(&exports.artwork.path)
            .arg("-dacp")
            .arg(&exports.dacp.path)
            .args(["-as", &sink])
            // UxPlay does not read stdin. Pass the private PCM pipe to fdsink on fd 0.
            .stdin(audio)
            .stdout(writer.try_clone()?)
            .stderr(writer)
            .spawn()
            .with_context(|| {
                format!(
                    "Could not start UxPlay using {}",
                    Path::new(command.get_program()).display()
                )
            })?;

        let (send, logs) = mpsc::channel();
        let result = thread::Builder::new()
            .name("uxplay-log".into())
            .spawn(move || {
                let _ = read_log(reader, send);
            });
        if let Err(error) = result {
            let _ = child.kill();
            let _ = child.wait();
            return Err(error.into());
        }
        Ok(Self {
            child,
            logs,
            exports,
            spectrum,
            live_equalizer: false,
            gains,
            directory,
        })
    }

    pub fn exit_status(&mut self) -> io::Result<Option<ExitStatus>> {
        self.child.try_wait()
    }

    pub fn needs_eq_restart(&self, eq: Equalizer) -> bool {
        !self.live_equalizer && self.gains != eq.gains()
    }

    pub fn update_equalizer(&mut self, eq: Equalizer) -> io::Result<()> {
        use std::io::Write;
        let gains = eq.gains();
        if !self.live_equalizer || self.gains == gains {
            return Ok(());
        }
        // Keep this packet in sync with uxplay-equalizer.patch. Rename only
        // after the complete preamp and gain vector have been written.
        let mut file = tempfile::NamedTempFile::new_in(self.directory.path())?;
        file.write_all(&(eq.preamp() as f32).to_le_bytes())?;
        file.write_all(&gains.map(|db| db as u8))?;
        file.persist(self.directory.path().join("equalizer"))?;
        self.gains = gains;
        Ok(())
    }
}

fn equalizer_filter(eq: Equalizer) -> String {
    use std::fmt::Write;
    // Use peak filters on the two outer bands as well, so their gain is at
    // the displayed frequency. Keep the preamp separate from AirPlay volume.
    let mut filter = format!(
        "audioconvert ! audio/x-raw,format=F32LE ! volume name=eq_preamp volume={:.8} \
         ! equalizer-nbands name=eq num-bands={BANDS} band0::type=peak band15::type=peak",
        eq.preamp(),
    );
    for (index, gain) in eq.gains().into_iter().enumerate() {
        if gain != 0 {
            write!(filter, " band{index}::gain={gain}").unwrap();
        }
    }
    filter.push_str(" ! audioconvert ! ");
    filter
}

fn receiver_command(executable: Option<&Path>, player: Option<&Path>) -> Command {
    if executable.is_none()
        && let Some(player) = player
    {
        let directory = player.with_file_name("uxplay");
        let bundled = directory.join(UXPLAY_EXECUTABLE);
        if bundled.is_file() {
            // The packaged receiver flushes its logs directly.
            let command = Command::new(bundled);
            #[cfg(windows)]
            let command = configure_bundled_gstreamer(command, &directory);
            return command;
        }
    }

    let executable = executable.unwrap_or_else(|| Path::new(UXPLAY_EXECUTABLE));
    external_command(executable)
}

#[cfg(windows)]
fn configure_bundled_gstreamer(mut command: Command, directory: &Path) -> Command {
    let plugins = directory.join("plugins");
    let scanner = directory.join("gst-plugin-scanner.exe");
    if plugins.is_dir() && scanner.is_file() {
        command
            .env("GST_PLUGIN_SYSTEM_PATH_1_0", plugins)
            .env("GST_PLUGIN_PATH_1_0", "")
            .env("GST_PLUGIN_SCANNER_1_0", scanner);
    }
    command
}

#[cfg(unix)]
fn external_command(executable: &Path) -> Command {
    #[cfg(target_os = "macos")]
    let program = "gstdbuf";
    #[cfg(not(target_os = "macos"))]
    let program = "stdbuf";
    let mut command = Command::new(program);
    command.args(["-oL", "-eL", "--"]).arg(executable);
    command
}

#[cfg(windows)]
fn external_command(executable: &Path) -> Command {
    Command::new(executable)
}

impl Drop for Receiver {
    fn drop(&mut self) {
        if matches!(self.child.try_wait(), Ok(None)) {
            #[cfg(unix)]
            {
                // The child remains unreaped until try_wait or wait.
                unsafe { libc::kill(self.child.id() as libc::pid_t, libc::SIGTERM) };
                let deadline = Instant::now() + Duration::from_millis(600);
                while Instant::now() < deadline {
                    if !matches!(self.child.try_wait(), Ok(None)) {
                        return;
                    }
                    thread::sleep(Duration::from_millis(20));
                }
            }
            let _ = self.child.kill();
        }
        let _ = self.child.wait();
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum LogEvent {
    Ready,
    LiveEqualizer,
    Connected,
    StreamStarted,
    StreamStopped,
    Disconnected,
    Progress(u32, u32),
    Diagnostic(String),
}

pub struct LogRecord {
    pub event: LogEvent,
    pub received_at: Instant,
    pub wall_time: SystemTime,
}

pub fn read_log(input: impl Read, send: Sender<LogRecord>) -> io::Result<()> {
    let mut input = BufReader::new(input);
    let mut record = Vec::new();
    loop {
        let bytes = input.fill_buf()?;
        if bytes.is_empty() {
            return Ok(());
        }
        for &byte in bytes {
            match byte {
                b'\r' | b'\n' => {
                    if let Some(event) = parse_log(&String::from_utf8_lossy(&record))
                        && send
                            .send(LogRecord {
                                event,
                                received_at: Instant::now(),
                                wall_time: SystemTime::now(),
                            })
                            .is_err()
                    {
                        return Ok(());
                    }
                    record.clear();
                }
                _ if record.len() < 8192 => record.push(byte),
                _ => {}
            }
        }
        let len = bytes.len();
        input.consume(len);
    }
}

pub fn parse_log(line: &str) -> Option<LogEvent> {
    if line == "t-ui-uxplay: live equalizer ready" {
        return Some(LogEvent::LiveEqualizer);
    }
    if line.contains(r#"no element "equalizer-nbands""#) {
        return Some(LogEvent::Diagnostic(
            "Missing GStreamer equalizer. Install gst-plugins-good or set the EQ to Flat.".into(),
        ));
    }
    if let Some((_, position)) = line.split_once("audio progress (min:sec):") {
        let (position, rest) = position.split_once("; remaining:")?;
        let (_, length) = rest.split_once("; track length")?;
        let (position, length) = (seconds(position)?, seconds(length)?);
        return (length > 0 && position <= length).then_some(LogEvent::Progress(position, length));
    }

    // UxPlay can prefix debug output with a timestamp.
    if let Some((_, count)) = line.split_once("Open connections: ") {
        return match count.trim().parse::<u32>().ok()? {
            0 => Some(LogEvent::Disconnected),
            _ => Some(LogEvent::Connected),
        };
    }
    if line.contains("TEARDOWN request,  96=1") || line.contains("TEARDOWN request,  96=0, 110=0") {
        return Some(LogEvent::StreamStopped);
    }
    if line.contains("lost connection with client") {
        return Some(LogEvent::Disconnected);
    }
    if line.contains(" spf=") && line.contains(" usingScreen=") && line.contains("audioFormat=") {
        return Some(LogEvent::StreamStarted);
    }
    if line
        .trim()
        .strip_prefix("register_dnssd: advertised AirPlay service with \"Features\" code = 0x")
        .is_some_and(|code| !code.is_empty() && code.bytes().all(|byte| byte.is_ascii_hexdigit()))
    {
        return Some(LogEvent::Ready);
    }
    if line.contains("dnssd_register_raop failed")
        || line.contains("dnssd_register_airplay failed")
        || line.contains("No DNS-SD Server found")
        || line.contains("failed to initialize http daemon")
        || line.contains("GStreamer gst_parse_launch failed")
        || line.contains("gst_parse_launch error (audio")
        || line.contains("stdbuf: failed to run command")
        || line.contains("failed to open configuration file")
    {
        return Some(LogEvent::Diagnostic(clean_text(line)));
    }
    None
}

fn seconds(time: &str) -> Option<u32> {
    let (minutes, seconds) = time.trim().split_once(':')?;
    let minutes: u32 = minutes.parse().ok()?;
    let seconds: u32 = seconds.parse().ok()?;
    (seconds < 60).then_some(())?;
    minutes.checked_mul(60)?.checked_add(seconds)
}

pub fn metadata(data: &[u8]) -> Option<Option<Track>> {
    // Stock UxPlay writes strlen + 1, so the NUL is the record's commit marker.
    let text = std::str::from_utf8(data.strip_suffix(b"\0")?).ok()?;
    let mut track = Track::default();
    // An explicit empty record clears the track. A setup marker or a record
    // containing only other tags (e.g. Composer) leaves it untouched.
    let mut updated = text.is_empty();
    for (tag, value) in text.lines().filter_map(|line| line.split_once(": ")) {
        let field = match tag {
            "Title" => &mut track.title,
            "Artist" => &mut track.artist,
            "Album" => &mut track.album,
            _ => continue,
        };
        *field = clean_text(value);
        updated = true;
    }
    updated.then_some((track != Track::default()).then_some(track))
}

pub fn clean_text(text: &str) -> String {
    text.chars()
        .filter(|character| !character.is_control())
        .collect::<String>()
        .trim()
        .to_owned()
}

pub fn decode_cover(data: &[u8]) -> Option<Option<DynamicImage>> {
    let format = match image::guess_format(data).ok()? {
        ImageFormat::Png if data.ends_with(b"\0\0\0\0IEND\xae\x42\x60\x82") => ImageFormat::Png,
        ImageFormat::Jpeg if data.ends_with(b"\xff\xd9") => ImageFormat::Jpeg,
        _ => return None,
    };
    let mut reader = ImageReader::with_format(Cursor::new(data), format);
    let mut limits = Limits::default();
    limits.max_image_width = Some(4096);
    limits.max_image_height = Some(4096);
    limits.max_alloc = Some(96 * 1024 * 1024);
    reader.limits(limits);
    let image = reader.decode().ok()?;
    // UxPlay writes a 1×1 placeholder on receiver and audio stream startup.
    if image.width() == 1 && image.height() == 1 {
        return Some(None);
    }
    Some(Some(image.thumbnail(320, 320)))
}

pub struct Exports {
    metadata: ChangedFile,
    artwork: ChangedFile,
    dacp: ChangedFile,
}

impl Exports {
    fn new(directory: &Path) -> Self {
        Self {
            metadata: ChangedFile::new(directory.join("metadata")),
            artwork: ChangedFile::new(directory.join("artwork")),
            dacp: ChangedFile::new(directory.join("dacp")),
        }
    }

    pub fn track(&mut self) -> Option<Option<Track>> {
        self.metadata
            .read(256 * 1024)
            .flatten()
            .and_then(|data| metadata(&data))
    }

    pub fn artwork(&mut self) -> Option<Option<DynamicImage>> {
        match self.artwork.read(MAX_ART_BYTES)? {
            // The single-pixel setup placeholder carries no new cover.
            Some(data) => decode_cover(&data)?.map(Some),
            None => Some(None),
        }
    }

    pub fn credentials(&mut self) -> Option<Option<Credentials>> {
        let update = self.dacp.read(1024)?;
        match update {
            Some(bytes) => Credentials::parse(&bytes).map(Some),
            None => Some(None),
        }
    }
}

#[derive(PartialEq, Eq)]
struct FileStamp {
    size: u64,
    #[cfg(unix)]
    inode: u64,
    #[cfg(unix)]
    modified: (i64, i64),
    #[cfg(unix)]
    changed: (i64, i64),
    #[cfg(windows)]
    created: u64,
    #[cfg(windows)]
    last_write: u64,
}

impl From<Metadata> for FileStamp {
    fn from(metadata: Metadata) -> Self {
        Self {
            size: metadata.len(),
            #[cfg(unix)]
            inode: metadata.ino(),
            #[cfg(unix)]
            modified: (metadata.mtime(), metadata.mtime_nsec()),
            #[cfg(unix)]
            changed: (metadata.ctime(), metadata.ctime_nsec()),
            #[cfg(windows)]
            created: metadata.creation_time(),
            #[cfg(windows)]
            last_write: metadata.last_write_time(),
        }
    }
}

struct ChangedFile {
    path: PathBuf,
    stamp: Option<FileStamp>,
}

impl ChangedFile {
    fn new(path: PathBuf) -> Self {
        Self { path, stamp: None }
    }

    // No outer value means the file was unchanged or currently being written.
    fn read(&mut self, limit: u64) -> Option<Option<Vec<u8>>> {
        let file = match File::open(&self.path) {
            Ok(file) => file,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                return self.stamp.take().map(|_| None);
            }
            Err(_) => return None,
        };
        let before = FileStamp::from(file.metadata().ok()?);
        if self.stamp.as_ref() == Some(&before) {
            return None;
        }
        if before.size > limit {
            self.stamp = Some(before);
            return None;
        }
        let mut data = Vec::new();
        let mut read = file.take(limit + 1);
        read.read_to_end(&mut data).ok()?;
        let after = FileStamp::from(read.get_ref().metadata().ok()?);
        if before != after || data.len() as u64 != after.size {
            return None;
        }
        self.stamp = Some(after);
        Some(Some(data))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[cfg(unix)]
    #[test]
    #[ignore = "requires gst-launch-1.0 and the GStreamer Good plug-ins"]
    fn gstreamer_equalizer_changes_each_displayed_frequency() {
        fn measured_db(eq: Equalizer, hz: u16) -> f64 {
            // Capture one second of stereo audio in memory without opening a sound device.
            let pipeline = format!(
                "audiotestsrc samplesperbuffer=4410 num-buffers=10 freq={hz} volume=0.7 \
                 ! audio/x-raw,rate=44100,format=F32LE,channels=2 ! {} \
                 audio/x-raw,format=F32LE ! fdsink fd=1",
                equalizer_filter(eq)
            );
            let capture = Command::new("gst-launch-1.0")
                .arg("-q")
                .args(pipeline.split_whitespace())
                .output()
                .unwrap();
            assert!(
                capture.status.success(),
                "{}",
                String::from_utf8_lossy(&capture.stderr)
            );
            assert_eq!(capture.stdout.len(), 44_100 * 2 * 4);
            // Let low-frequency filters settle, then compare power with the input sine.
            let power: f64 = capture.stdout[44_100 * 4..]
                .chunks_exact(4)
                .map(|s| f64::from(f32::from_le_bytes(s.try_into().unwrap())).powi(2))
                .sum();
            10.0 * (power / 44_100.0 / (0.7 * 0.7 / 2.0)).log10()
        }

        let mut boosted = Equalizer::default();
        for band in 0..BANDS {
            let mut eq = Equalizer::default();
            eq.set(band, -12);
            let hz = crate::equalizer::frequency(band);
            let db = measured_db(eq, hz);
            assert!(
                (db + 12.0).abs() < 0.2,
                "band {band} at {hz} Hz measured {db} dB"
            );
            boosted.set(band, 12);
        }
        assert!(measured_db(boosted, 6955) <= 0.0);
    }

    #[test]
    fn missing_equalizer_diagnostic_explains_how_to_recover() {
        let Some(LogEvent::Diagnostic(message)) = parse_log(r#" no element "equalizer-nbands""#)
        else {
            panic!("missing the GStreamer equalizer error");
        };
        assert!(message.contains("Flat") && message.contains("plugins-good"));
    }

    #[test]
    fn chooses_the_bundled_receiver_unless_overridden() {
        let directory = tempfile::tempdir().unwrap();
        let player = directory.path().join("t-ui-uxplay");
        let bundle = directory.path().join("uxplay");
        fs::create_dir(&bundle).unwrap();
        let bundled = bundle.join(UXPLAY_EXECUTABLE);
        let command = receiver_command(None, Some(&player));
        let fallback = external_command(Path::new(UXPLAY_EXECUTABLE));
        assert_eq!(command.get_program(), fallback.get_program());
        assert!(command.get_args().eq(fallback.get_args()));

        fs::write(&bundled, b"").unwrap();
        let command = receiver_command(None, Some(&player));
        assert_eq!(command.get_program(), bundled.as_os_str());
        assert!(command.get_args().next().is_none());

        let custom = directory.path().join("custom-uxplay");
        let command = receiver_command(Some(&custom), Some(&player));
        let overridden = external_command(&custom);
        assert_eq!(command.get_program(), overridden.get_program());
        assert!(command.get_args().eq(overridden.get_args()));
    }

    #[cfg(windows)]
    #[test]
    fn selects_the_packaged_gstreamer_runtime_only_for_the_bundled_receiver() {
        use std::ffi::OsStr;

        let directory = tempfile::tempdir().unwrap();
        let player = directory.path().join("t-ui-uxplay.exe");
        let bundle = directory.path().join("uxplay");
        let plugins = bundle.join("plugins");
        let scanner = bundle.join("gst-plugin-scanner.exe");
        let receiver = bundle.join(UXPLAY_EXECUTABLE);
        fs::create_dir_all(&plugins).unwrap();
        fs::write(&scanner, b"").unwrap();
        fs::write(&receiver, b"").unwrap();

        let command = receiver_command(None, Some(&player));
        let settings: std::collections::HashMap<_, _> = command.get_envs().collect();
        assert_eq!(
            settings[OsStr::new("GST_PLUGIN_SYSTEM_PATH_1_0")],
            Some(plugins.as_os_str())
        );
        assert_eq!(
            settings[OsStr::new("GST_PLUGIN_PATH_1_0")],
            Some(OsStr::new(""))
        );
        assert_eq!(
            settings[OsStr::new("GST_PLUGIN_SCANNER_1_0")],
            Some(scanner.as_os_str())
        );
        assert!(
            receiver_command(Some(&receiver), Some(&player))
                .get_envs()
                .next()
                .is_none()
        );
    }

    #[cfg(unix)]
    #[test]
    fn receiver_export_directory_is_owner_only_and_removed_on_drop() {
        let receiver = Receiver::start(
            Command::new("/usr/bin/true"),
            "Test",
            AudioMode::Responsive,
            Equalizer::default(),
        )
        .unwrap();
        let path = receiver.directory.path().to_owned();
        let permissions = fs::metadata(&path).unwrap().permissions();
        assert_eq!(permissions.mode() & 0o077, 0);
        drop(receiver);
        assert!(!path.exists());
    }

    #[test]
    fn oversized_export_is_skipped_until_it_changes() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("export");
        let mut export = ChangedFile::new(path.clone());
        fs::write(&path, b"oversized").unwrap();
        assert!(export.read(4).is_none());
        assert_eq!(export.stamp.as_ref().map(|stamp| stamp.size), Some(9));
        fs::write(&path, b"fit").unwrap();
        assert_eq!(export.read(4).unwrap().unwrap(), b"fit");
    }

    #[test]
    fn stream_setup_placeholders_leave_early_metadata_and_art_untouched() {
        let directory = tempfile::tempdir().unwrap();
        let mut exports = Exports::new(directory.path());
        fs::write(&exports.metadata.path, b"no data\n\0").unwrap();
        fs::write(
            &exports.artwork.path,
            include_bytes!("../tests/fixtures/empty.png"),
        )
        .unwrap();
        assert!(exports.track().is_none());
        assert!(exports.artwork().is_none());

        fs::write(&exports.metadata.path, b"Composer: Bill Evans\n\0").unwrap();
        assert!(exports.track().is_none());
        fs::write(&exports.metadata.path, b"Title: \nArtist: \nAlbum: \n\0").unwrap();
        assert_eq!(exports.track(), Some(None));
    }

    #[cfg(unix)]
    #[test]
    fn changing_senders_discards_progress_queued_before_discovery_of_the_new_sender() {
        let mut command = Command::new("sh");
        command.args(["-c", "exec sleep 30"]);
        let mut receiver =
            Receiver::start(command, "Test", AudioMode::Responsive, Equalizer::default()).unwrap();
        let (send, logs) = mpsc::channel();
        receiver.logs = logs;
        let now = Instant::now();
        let worker = crate::dacp::Worker::spawn().unwrap();
        let mut session = crate::Session::default();
        session.start_stream(&worker);
        fs::write(&receiver.exports.dacp.path, b"AB\n1234\n").unwrap();
        session.poll_receiver(&mut receiver, &worker, now).unwrap();
        send.send(LogRecord {
            event: LogEvent::Progress(57, 180),
            received_at: now,
            wall_time: SystemTime::now(),
        })
        .unwrap();
        fs::write(&receiver.exports.dacp.path, b"CD\n5678\n").unwrap();
        session.poll_receiver(&mut receiver, &worker, now).unwrap();
        assert!(session.player.timing.is_none());
    }

    #[test]
    fn reads_the_finished_file_after_observing_a_partial_write() {
        let directory = tempfile::tempdir().unwrap();
        let mut exports = Exports::new(directory.path());
        let path = directory.path().join("metadata");
        fs::write(&path, b"Title: A").unwrap();
        assert!(exports.track().is_none());
        fs::write(&path, b"Title: A Track\nArtist: An Artist\n\0").unwrap();
        assert_eq!(exports.track().unwrap().unwrap().title, "A Track");
        assert!(exports.track().is_none());
    }
}
