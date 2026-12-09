//! Split-privilege localhost bridge allowing a non-elevated GUI process to dispatch
//! `SendInput` keystrokes into an elevated `PetitPlanet.exe` via a headless elevated
//! copy of `MaaPetit.exe --seq-injector <port> <token>`.

use std::collections::hash_map::RandomState;
use std::hash::{BuildHasher, Hasher};
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use sha2::{Digest, Sha256};

use crate::sequencer::core::{EdgeKind, KeyIndex, KeyMask};

use super::win32_input::{elevate_playback_thread, KeyInjector};
use super::win32_window::{focus_game_window, is_game_elevated_above_us, shell_execute_elevated};
use super::InjectionOutcome;

const OP_BATCH: u8 = 1;
const OP_RELEASE_ALL: u8 = 2;
const OP_FOCUS_GAME: u8 = 3;
const OP_QUIT: u8 = 4;

/// Maximum wait for the freshly launched elevated worker to connect back over loopback
/// (cancellable immediately via `cancel` flag on shutdown).
const WORKER_CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
const SPAWN_RETRY_COOLDOWN: Duration = Duration::from_secs(5);

/// Headless elevated worker entry point (`MaaPetit.exe --seq-injector <port> <token>`).
pub fn run_injector_worker(port: u16, token: u64) {
    elevate_playback_thread();

    let addr = SocketAddr::from(([127, 0, 0, 1], port));
    let Ok(mut stream) = TcpStream::connect_timeout(&addr, Duration::from_secs(3)) else {
        return;
    };
    let _ = stream.set_nodelay(true);
    if stream.write_all(&token.to_le_bytes()).is_err() {
        return;
    }

    let mut injector = KeyInjector::new();
    let mut edges_buf = [(KeyIndex::A, EdgeKind::Up); 16];
    let mut header = [0u8; 1];

    loop {
        if stream.read_exact(&mut header).is_err() {
            break;
        }
        match header[0] {
            OP_BATCH => {
                let mut count_buf = [0u8; 1];
                if stream.read_exact(&mut count_buf).is_err() {
                    break;
                }
                let count = usize::from(count_buf[0]);
                if count > edges_buf.len() {
                    break;
                }
                let mut payload = [0u8; 32];
                if stream.read_exact(&mut payload[..count * 2]).is_err() {
                    break;
                }
                let mut len = 0usize;
                for i in 0..count {
                    if let Some(key) = KeyIndex::from_index(payload[i * 2]) {
                        let kind = if payload[i * 2 + 1] != 0 {
                            EdgeKind::Down
                        } else {
                            EdgeKind::Up
                        };
                        edges_buf[len] = (key, kind);
                        len += 1;
                    }
                }
                let reply = match injector.apply_batch(&edges_buf[..len]) {
                    InjectionOutcome::Sent => 0u8,
                    InjectionOutcome::Blocked => 1u8,
                };
                if stream.write_all(&[reply]).is_err() {
                    break;
                }
            }
            OP_RELEASE_ALL => {
                injector.release_all();
                if stream.write_all(&[0u8]).is_err() {
                    break;
                }
            }
            OP_FOCUS_GAME => {
                let ok = u8::from(focus_game_window());
                if stream.write_all(&[ok]).is_err() {
                    break;
                }
            }
            OP_QUIT => {
                injector.release_all();
                break;
            }
            _ => break,
        }
    }

    injector.release_all();
}

fn generate_handshake_token() -> u64 {
    let mut hasher = Sha256::new();
    let rs = RandomState::new();
    let mut h = rs.build_hasher();
    h.write_u32(std::process::id());
    hasher.update(h.finish().to_le_bytes());
    if let Ok(d) = SystemTime::now().duration_since(UNIX_EPOCH) {
        hasher.update(d.as_nanos().to_le_bytes());
    }
    hasher.update((&hasher as *const _ as usize).to_le_bytes());
    let digest = hasher.finalize();
    u64::from_le_bytes(digest[..8].try_into().unwrap_or([0x5A; 8]))
}

struct WorkerClient {
    stream: TcpStream,
}

impl WorkerClient {
    fn spawn_and_connect(cancel: &AtomicBool) -> Option<Self> {
        let exe = std::env::current_exe().ok()?;
        let listener = TcpListener::bind(SocketAddr::from(([127, 0, 0, 1], 0))).ok()?;
        let port = listener.local_addr().ok()?.port();
        listener.set_nonblocking(true).ok()?;

        let token = generate_handshake_token();
        let args = format!("{} {port} {token}", crate::sequencer::INJECTOR_CLI_FLAG);

        if !shell_execute_elevated(&exe, &args) {
            return None;
        }

        let deadline = Instant::now() + WORKER_CONNECT_TIMEOUT;
        while Instant::now() < deadline && !cancel.load(Ordering::Relaxed) {
            match listener.accept() {
                Ok((mut stream, _)) => {
                    let _ = stream.set_nonblocking(false);
                    let _ = stream.set_nodelay(true);
                    let _ = stream.set_read_timeout(Some(Duration::from_millis(400)));
                    let _ = stream.set_write_timeout(Some(Duration::from_millis(400)));
                    let mut auth = [0u8; 8];
                    if stream.read_exact(&mut auth).is_ok() && u64::from_le_bytes(auth) == token {
                        drop(listener);
                        return Some(Self { stream });
                    }
                }
                Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                    std::thread::sleep(Duration::from_millis(20));
                }
                Err(_) => break,
            }
        }
        None
    }

    fn apply_batch(&mut self, edges: &[(KeyIndex, EdgeKind)]) -> Result<InjectionOutcome, ()> {
        let count = edges.len().min(16);
        let mut pkt = [0u8; 34];
        pkt[0] = OP_BATCH;
        pkt[1] = count as u8;
        for (i, &(key, kind)) in edges.iter().take(count).enumerate() {
            pkt[2 + i * 2] = key as u8;
            pkt[2 + i * 2 + 1] = u8::from(kind == EdgeKind::Down);
        }
        self.stream
            .write_all(&pkt[..2 + count * 2])
            .map_err(|_| ())?;
        let mut resp = [0u8; 1];
        self.stream.read_exact(&mut resp).map_err(|_| ())?;
        Ok(if resp[0] == 0 {
            InjectionOutcome::Sent
        } else {
            InjectionOutcome::Blocked
        })
    }

    fn release_all(&mut self) -> Result<(), ()> {
        self.stream.write_all(&[OP_RELEASE_ALL]).map_err(|_| ())?;
        let mut resp = [0u8; 1];
        self.stream.read_exact(&mut resp).map_err(|_| ())
    }

    fn focus_game(&mut self) -> Result<bool, ()> {
        self.stream.write_all(&[OP_FOCUS_GAME]).map_err(|_| ())?;
        let mut resp = [0u8; 1];
        self.stream.read_exact(&mut resp).map_err(|_| ())?;
        Ok(resp[0] != 0)
    }
}

impl Drop for WorkerClient {
    fn drop(&mut self) {
        let _ = self.stream.write_all(&[OP_QUIT]);
    }
}

/// Unified keystroke dispatcher routing through an elevated loopback worker whenever
/// `PetitPlanet.exe` runs with Administrator privileges above the GUI process.
pub struct InputDispatcher {
    local: KeyInjector,
    worker: Option<WorkerClient>,
    held: KeyMask,
    last_spawn_try: Option<Instant>,
}

impl InputDispatcher {
    /// Creates an idle dispatcher with zero held keys.
    pub const fn new() -> Self {
        Self {
            local: KeyInjector::new(),
            worker: None,
            held: KeyMask::EMPTY,
            last_spawn_try: None,
        }
    }

    /// Returns the bitmask of keys currently depressed.
    #[inline(always)]
    pub const fn held(&self) -> KeyMask {
        self.held
    }

    /// Ensures input injection is ready (direct or via elevated worker).
    ///
    /// Only triggers a UAC elevation prompt when `allow_elevation_prompt` is `true`.
    pub fn ensure_ready(&mut self, allow_elevation_prompt: bool, cancel: &AtomicBool) -> bool {
        if !is_game_elevated_above_us() {
            return true;
        }
        if self.worker.is_some() {
            return true;
        }
        if !allow_elevation_prompt {
            return false;
        }
        let now = Instant::now();
        if self
            .last_spawn_try
            .is_some_and(|t| now.duration_since(t) < SPAWN_RETRY_COOLDOWN)
        {
            return false;
        }
        self.worker = WorkerClient::spawn_and_connect(cancel);
        self.last_spawn_try = Some(Instant::now());
        self.worker.is_some()
    }

    /// Focuses `PetitPlanet.exe` from the GUI process first, falling back to the elevated worker.
    pub fn focus_game(&mut self) -> bool {
        if focus_game_window() {
            return true;
        }
        if let Some(worker) = self.worker.as_mut() {
            match worker.focus_game() {
                Ok(ok) => return ok,
                Err(()) => {
                    self.worker = None;
                }
            }
        }
        false
    }

    /// Dispatches an atomic batch of key edges.
    pub fn apply_batch(&mut self, edges: &[(KeyIndex, EdgeKind)]) -> InjectionOutcome {
        if edges.is_empty() {
            return InjectionOutcome::Sent;
        }

        let outcome = if let Some(worker) = self.worker.as_mut() {
            match worker.apply_batch(edges) {
                Ok(res) => res,
                Err(()) => {
                    self.worker = None;
                    InjectionOutcome::Blocked
                }
            }
        } else {
            self.local.apply_batch(edges)
        };

        if outcome == InjectionOutcome::Sent {
            for &(key, kind) in edges.iter().take(16) {
                match kind {
                    EdgeKind::Down => self.held.insert(key),
                    EdgeKind::Up => self.held.remove(key),
                }
            }
        }
        outcome
    }

    /// Releases every currently depressed key across both elevated worker and local injector.
    pub fn release_all(&mut self) {
        if let Some(worker) = self.worker.as_mut() {
            if worker.release_all().is_err() {
                self.worker = None;
            }
        }
        self.local.release_all();
        self.held = KeyMask::EMPTY;
    }
}

impl Drop for InputDispatcher {
    fn drop(&mut self) {
        self.release_all();
    }
}
