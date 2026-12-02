use std::{
    collections::VecDeque,
    io::{self, BufRead, BufReader, Read, Write},
    net::{IpAddr, SocketAddr, SocketAddrV6, TcpStream},
    sync::{Arc, Condvar, Mutex},
    thread,
    time::{Duration, Instant},
};
#[cfg(not(any(target_os = "macos", windows)))]
use std::{
    ffi::CString,
    process::{Command as Process, Stdio},
};

const DISCOVERY_INTERVAL: Duration = Duration::from_secs(5);
const IO_TIMEOUT: Duration = Duration::from_millis(900);
const SERVICE_TYPE: &str = "_dacp._tcp";
const SERVICE_PREFIX: &str = "iTunes_Ctrl_";

#[derive(Clone, PartialEq, Eq)]
pub struct Credentials {
    pub(super) id: String,
    token: String,
}

impl Credentials {
    pub fn parse(data: &[u8]) -> Option<Self> {
        // UxPlay exports DACP-ID on the first line and Active-Remote on the second.
        let data = std::str::from_utf8(data.strip_suffix(b"\n")?).ok()?;
        let (id, token) = data.split_once('\n')?;
        let (id, token) = (id.trim(), token.trim());
        if id.is_empty()
            || token.is_empty()
            || !id.bytes().all(|byte| byte.is_ascii_hexdigit())
            || !token.bytes().all(|byte| byte.is_ascii_digit())
        {
            return None;
        }
        Some(Self {
            id: id.to_owned(),
            token: token.to_owned(),
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Command {
    Previous,
    Play,
    Pause,
    PlayPause,
    Next,
}

impl Command {
    fn path(self) -> &'static str {
        match self {
            Self::Previous => "previtem",
            Self::Play => "play",
            Self::Pause => "pause",
            Self::PlayPause => "playpause",
            Self::Next => "nextitem",
        }
    }
}

#[cfg(not(any(target_os = "macos", windows)))]
fn discover(credentials: &Credentials) -> Option<SocketAddr> {
    let output = Process::new("timeout")
        .args([
            "--kill-after=1s",
            "3s",
            "avahi-browse",
            "-rptk",
            SERVICE_TYPE,
        ])
        .env("LC_ALL", "C")
        .stderr(Stdio::null())
        .output()
        .ok()?;
    resolve(&String::from_utf8_lossy(&output.stdout), &credentials.id)
}

fn is_sender(instance: &str, id: &str) -> bool {
    instance
        .strip_prefix(SERVICE_PREFIX)
        .is_some_and(|suffix| same_sender_id(suffix, id))
}

pub(super) fn same_sender_id(left: &str, right: &str) -> bool {
    left.trim_start_matches('0')
        .eq_ignore_ascii_case(right.trim_start_matches('0'))
}

#[cfg(not(any(target_os = "macos", windows)))]
fn resolve(output: &str, id: &str) -> Option<SocketAddr> {
    output
        .lines()
        .filter_map(|line| {
            let fields: Vec<_> = line.splitn(10, ';').collect();
            let [
                "=",
                interface,
                _,
                instance,
                SERVICE_TYPE,
                _,
                _,
                address,
                port,
                ..,
            ] = fields.as_slice()
            else {
                return None;
            };
            if !is_sender(instance, id) {
                return None;
            }
            let port = port.parse::<u16>().ok().filter(|number| *number > 0)?;
            let ip = address.parse::<IpAddr>().ok()?;
            if let IpAddr::V6(address) = ip
                && address.is_unicast_link_local()
            {
                let interface = CString::new(*interface).ok()?;
                // Avahi provides the interface name needed for IPv6 link-local addresses.
                let scope = unsafe { libc::if_nametoindex(interface.as_ptr()) };
                return (scope != 0).then(|| SocketAddrV6::new(address, port, 0, scope).into());
            }
            Some(SocketAddr::new(ip, port))
        })
        .min_by_key(|address| address.is_ipv6())
}

#[cfg(any(target_os = "macos", windows))]
fn discover(credentials: &Credentials) -> Option<SocketAddr> {
    use mdns_sd::{ScopedIp, ServiceDaemon, ServiceEvent};

    let daemon = ServiceDaemon::new().ok()?;
    let endpoint = (|| {
        let events = daemon.browse(&format!("{SERVICE_TYPE}.local.")).ok()?;
        let deadline = Instant::now() + Duration::from_secs(3);
        while Instant::now() < deadline {
            let event = events
                .recv_timeout(deadline.saturating_duration_since(Instant::now()))
                .ok()?;
            let ServiceEvent::ServiceResolved(service) = event else {
                continue;
            };
            let port = service.get_port();
            let Some((instance, _)) = service.get_fullname().split_once('.') else {
                continue;
            };
            if port == 0 || !is_sender(instance, &credentials.id) {
                continue;
            }
            let address = service
                .get_addresses()
                .iter()
                .filter_map(|address| match address {
                    ScopedIp::V6(ip) if ip.addr().is_unicast_link_local() => {
                        let scope = ip.scope_id().index;
                        (scope != 0).then(|| SocketAddrV6::new(*ip.addr(), port, 0, scope).into())
                    }
                    ip => Some(SocketAddr::new(ip.to_ip_addr(), port)),
                })
                .min_by_key(SocketAddr::is_ipv6);
            if address.is_some() {
                return address;
            }
        }
        None
    })();
    let _ = daemon.shutdown();
    endpoint
}

fn control(address: SocketAddr, credentials: &Credentials, command: Command) -> io::Result<()> {
    let stream = TcpStream::connect_timeout(&address, IO_TIMEOUT)?;
    stream.set_read_timeout(Some(IO_TIMEOUT))?;
    stream.set_write_timeout(Some(IO_TIMEOUT))?;

    let port = address.port();
    let host = match address.ip() {
        IpAddr::V4(ip) => format!("{ip}:{port}"),
        IpAddr::V6(ip) => format!("[{ip}]:{port}"),
    };
    request(stream, &host, credentials, command)
}

fn request(
    mut stream: impl Read + Write,
    host: &str,
    credentials: &Credentials,
    command: Command,
) -> io::Result<()> {
    write!(
        stream,
        "GET /ctrl-int/1/{} HTTP/1.1\r\nHost: {host}\r\nActive-Remote: {}\r\nConnection: close\r\n\r\n",
        command.path(),
        credentials.token,
    )?;

    let mut status = String::new();
    BufReader::new(stream).take(4096).read_line(&mut status)?;
    let mut fields = status.split_whitespace();
    let version = fields.next().unwrap_or_default();
    let code = fields.next().and_then(|code| code.parse::<u16>().ok());
    if version.starts_with("HTTP/") && code.is_some_and(|code| (200..300).contains(&code)) {
        Ok(())
    } else {
        Err(io::Error::other("Sender rejected the DACP command"))
    }
}

const MAX_PENDING_COMMANDS: usize = 16;

struct State {
    revision: u64,
    credentials: Option<Credentials>,
    endpoint: Option<SocketAddr>,
    availability: Option<(u64, bool)>,
    commands: VecDeque<Command>,
    next_discovery: Instant,
    discovery_generation: u64,
    stopped: bool,
}

impl State {
    fn set_endpoint(&mut self, endpoint: Option<SocketAddr>) {
        self.endpoint = endpoint;
        self.availability = Some((self.revision, endpoint.is_some()));
    }
}

struct Shared {
    state: Mutex<State>,
    discovery_ready: Condvar,
    command_ready: Condvar,
}

impl Shared {
    fn discover_loop(
        &self,
        interval: Duration,
        resolve: impl Fn(&Credentials) -> Option<SocketAddr>,
    ) {
        let mut state = self.state.lock().unwrap();
        while !state.stopped {
            let Some(credentials) = state.credentials.as_ref() else {
                state = self.discovery_ready.wait(state).unwrap();
                continue;
            };
            let delay = state
                .next_discovery
                .saturating_duration_since(Instant::now());
            if !delay.is_zero() {
                state = self.discovery_ready.wait_timeout(state, delay).unwrap().0;
                continue;
            }
            let credentials = credentials.clone();
            let generation = state.discovery_generation;
            drop(state);
            let endpoint = resolve(&credentials);
            state = self.state.lock().unwrap();
            if state.discovery_generation == generation && !state.stopped {
                state.set_endpoint(endpoint);
                state.next_discovery = Instant::now() + interval;
            }
        }
    }

    fn command_loop(&self, send: impl Fn(SocketAddr, &Credentials, Command) -> io::Result<()>) {
        let mut state = self.state.lock().unwrap();
        while !state.stopped {
            let Some(command) = state.commands.pop_front() else {
                state = self.command_ready.wait(state).unwrap();
                continue;
            };
            let (Some(address), Some(credentials)) = (state.endpoint, state.credentials.clone())
            else {
                continue;
            };
            let revision = state.revision;
            drop(state);
            let result = send(address, &credentials, command);
            state = self.state.lock().unwrap();
            if result.is_err() && state.revision == revision && state.endpoint == Some(address) {
                state.set_endpoint(None);
                state.commands.clear();
                // Discard any discovery that started before this endpoint failed.
                state.discovery_generation += 1;
                state.next_discovery = Instant::now();
                self.discovery_ready.notify_one();
            }
        }
    }
}

pub struct Worker {
    shared: Arc<Shared>,
}

impl Worker {
    pub fn spawn() -> io::Result<Self> {
        Self::spawn_with(DISCOVERY_INTERVAL, discover, control)
    }

    fn spawn_with(
        interval: Duration,
        resolve: impl Fn(&Credentials) -> Option<SocketAddr> + Send + 'static,
        send: impl Fn(SocketAddr, &Credentials, Command) -> io::Result<()> + Send + 'static,
    ) -> io::Result<Self> {
        let shared = Arc::new(Shared {
            state: Mutex::new(State {
                revision: 0,
                credentials: None,
                endpoint: None,
                availability: None,
                commands: VecDeque::new(),
                next_discovery: Instant::now(),
                discovery_generation: 0,
                stopped: false,
            }),
            discovery_ready: Condvar::new(),
            command_ready: Condvar::new(),
        });
        // Construct the owner first so a partial spawn failure also signals shutdown.
        let worker = Self { shared };
        let discovery = worker.shared.clone();
        thread::Builder::new()
            .name("dacp-discovery".into())
            .spawn(move || discovery.discover_loop(interval, resolve))?;
        let commands = worker.shared.clone();
        thread::Builder::new()
            .name("dacp-control".into())
            .spawn(move || commands.command_loop(send))?;
        Ok(worker)
    }

    pub fn session(&self, revision: u64, credentials: Option<Credentials>) {
        let mut state = self.shared.state.lock().unwrap();
        state.revision = revision;
        state.commands.clear();
        let endpoint = state.endpoint.filter(|_| state.credentials == credentials);
        state.set_endpoint(endpoint);
        state.credentials = credentials;
        state.discovery_generation += 1;
        state.next_discovery = Instant::now();
        self.shared.discovery_ready.notify_one();
    }

    pub fn control(&self, revision: u64, command: Command) {
        let mut state = self.shared.state.lock().unwrap();
        if state.revision == revision
            && state.endpoint.is_some()
            && state.commands.len() < MAX_PENDING_COMMANDS
        {
            state.commands.push_back(command);
            self.shared.command_ready.notify_one();
        }
    }

    pub fn take_availability(&self) -> Option<(u64, bool)> {
        self.shared.state.lock().unwrap().availability.take()
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        self.shared.state.lock().unwrap().stopped = true;
        self.shared.command_ready.notify_one();
        self.shared.discovery_ready.notify_one();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{net::TcpListener, sync::mpsc};

    #[cfg(not(any(target_os = "macos", windows)))]
    #[test]
    fn resolves_only_the_current_senders_service() {
        let results = concat!(
            "=;eth0;IPv4;iTunes_Ctrl_AA;_dacp._tcp;local;x.local;192.168.0.3;3768;\n",
            "=;eth0;IPv4;iTunes_Ctrl_000B1;_dacp._tcp;local;y.local;192.168.0.4;3641;\n",
        );
        assert_eq!(
            resolve(results, "b1"),
            Some("192.168.0.4:3641".parse().unwrap())
        );
        assert_eq!(resolve(results, "CC"), None);
    }

    #[test]
    fn matches_sender_ids_case_insensitively_and_ignores_padding() {
        assert!(is_sender("iTunes_Ctrl_000B1", "b1"));
        assert!(!is_sender("iTunes_Ctrl_000B1", "b2"));
        assert!(!is_sender("Other_Ctrl_000B1", "b1"));
    }

    #[test]
    fn native_transport_commands_use_distinct_dacp_paths() {
        assert_eq!(Command::Play.path(), "play");
        assert_eq!(Command::Pause.path(), "pause");
        assert_eq!(Command::PlayPause.path(), "playpause");
        assert_eq!(Command::Next.path(), "nextitem");
        assert_eq!(Command::Previous.path(), "previtem");
    }

    #[test]
    fn sends_only_the_requested_command_with_the_active_remote_header() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let client = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        let (server, _) = listener.accept().unwrap();
        server
            .set_read_timeout(Some(Duration::from_secs(2)))
            .unwrap();
        let service = thread::spawn(move || {
            let mut server = BufReader::new(server);
            assert_eq!(
                read_line(&mut server),
                "GET /ctrl-int/1/previtem HTTP/1.1\r\n"
            );
            assert_eq!(read_line(&mut server), "Host: 127.0.0.1:9000\r\n");
            assert_eq!(read_line(&mut server), "Active-Remote: 1234\r\n");
            assert_eq!(read_line(&mut server), "Connection: close\r\n");
            assert_eq!(read_line(&mut server), "\r\n");
            server
                .get_mut()
                .write_all(b"HTTP/1.1 204 No Content\r\n\r\n")
                .unwrap();
        });
        let credentials = Credentials::parse(b"ABC\n1234\n").unwrap();
        request(client, "127.0.0.1:9000", &credentials, Command::Previous).unwrap();
        service.join().unwrap();
    }

    #[test]
    fn next_uses_cached_endpoint_during_periodic_discovery() {
        let address: SocketAddr = "127.0.0.1:3689".parse().unwrap();
        let (started, resolving) = mpsc::channel();
        let (release, gate) = mpsc::channel();
        let (sent, received) = mpsc::channel();
        let worker = Worker::spawn_with(
            Duration::from_millis(5),
            move |_| {
                started.send(()).ok()?;
                gate.recv_timeout(Duration::from_secs(3)).ok()?;
                Some(address)
            },
            move |endpoint, _, command| {
                sent.send((endpoint, command)).unwrap();
                Ok(())
            },
        )
        .unwrap();
        worker.session(1, Credentials::parse(b"ABC\n1234\n"));
        resolving.recv_timeout(Duration::from_secs(1)).unwrap();
        release.send(()).unwrap();
        resolving.recv_timeout(Duration::from_secs(1)).unwrap();
        worker.control(1, Command::Next);
        let result = received.recv_timeout(Duration::from_secs(1));
        release.send(()).unwrap();
        assert_eq!(result, Ok((address, Command::Next)));
    }

    #[test]
    fn failed_commands_and_sender_changes_invalidate_in_flight_discovery() {
        let timeout = Duration::from_secs(1);
        let (started, resolving) = mpsc::channel();
        let (release, gate) = mpsc::channel();
        let (sent, received) = mpsc::channel();
        let worker = Worker::spawn_with(
            Duration::from_millis(5),
            move |credentials| {
                started.send(credentials.id.clone()).ok()?;
                gate.recv_timeout(Duration::from_secs(3)).ok()
            },
            move |endpoint, _, command| {
                sent.send((endpoint, command)).unwrap();
                Err(io::Error::other("endpoint unavailable"))
            },
        )
        .unwrap();
        let first = "127.0.0.1:3689".parse().unwrap();
        let second = "127.0.0.1:3690".parse().unwrap();
        worker.session(1, Credentials::parse(b"A\n1234\n"));
        assert_eq!(resolving.recv_timeout(timeout).unwrap(), "A");
        release.send(first).unwrap();
        assert_eq!(resolving.recv_timeout(timeout).unwrap(), "A");
        assert_eq!(worker.take_availability(), Some((1, true)));
        worker.control(1, Command::Next);
        assert_eq!(
            received.recv_timeout(timeout).unwrap(),
            (first, Command::Next)
        );
        let deadline = Instant::now() + timeout;
        while worker.take_availability() != Some((1, false)) {
            assert!(
                Instant::now() < deadline,
                "command failure was not reported"
            );
            thread::yield_now();
        }
        release.send(first).unwrap();
        assert_eq!(resolving.recv_timeout(timeout).unwrap(), "A");
        assert_eq!(worker.take_availability(), None);

        worker.session(2, Credentials::parse(b"B\n5678\n"));
        release.send(first).unwrap();
        assert_eq!(resolving.recv_timeout(timeout).unwrap(), "B");
        assert_eq!(worker.take_availability(), Some((2, false)));
        release.send(second).unwrap();
        assert_eq!(resolving.recv_timeout(timeout).unwrap(), "B");
        worker.control(1, Command::Previous);
        worker.control(2, Command::Pause);
        assert_eq!(
            received.recv_timeout(timeout).unwrap(),
            (second, Command::Pause)
        );
        drop(release);
    }

    #[test]
    fn shutdown_returns_during_network_io_and_discards_queued_commands() {
        let timeout = Duration::from_secs(1);
        let (started, resolving) = mpsc::channel();
        let (release_lookup, lookup_gate) = mpsc::channel();
        let (sent, received) = mpsc::channel();
        let (release_command, command_gate) = mpsc::channel::<()>();
        let worker = Worker::spawn_with(
            Duration::from_millis(5),
            move |_| {
                started.send(()).ok()?;
                lookup_gate.recv().ok()
            },
            move |_, _, command| {
                sent.send(command).unwrap();
                let _ = command_gate.recv();
                Ok(())
            },
        )
        .unwrap();
        worker.session(1, Credentials::parse(b"A\n1234\n"));
        resolving.recv_timeout(timeout).unwrap();
        release_lookup
            .send("127.0.0.1:3689".parse().unwrap())
            .unwrap();
        resolving.recv_timeout(timeout).unwrap();
        worker.control(1, Command::Play);
        assert_eq!(received.recv_timeout(timeout).unwrap(), Command::Play);
        worker.control(1, Command::Next);

        let (finished, dropped) = mpsc::channel();
        thread::spawn(move || {
            drop(worker);
            let _ = finished.send(());
        });
        let result = dropped.recv_timeout(timeout);
        drop(release_lookup);
        drop(release_command);
        assert_eq!(result, Ok(()));
        assert_eq!(
            received.recv_timeout(timeout),
            Err(mpsc::RecvTimeoutError::Disconnected)
        );
        assert_eq!(
            resolving.recv_timeout(timeout),
            Err(mpsc::RecvTimeoutError::Disconnected)
        );
    }

    fn read_line(reader: &mut impl BufRead) -> String {
        let mut line = String::new();
        reader.read_line(&mut line).unwrap();
        line
    }
}
