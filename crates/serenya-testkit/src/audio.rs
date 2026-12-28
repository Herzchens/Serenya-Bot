//! In-process HTTP server and a consumer that reads an `Input` as songbird does.

use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use resonare::{Container, Delivery, MediaSource, ProviderId};
use serenya_audio::{Engine, EngineConfig, PipelineEvent, PipelineHandle};
use songbird::input::codecs::{get_codec_registry, get_probe};
use songbird::input::{Input, LiveInput, Parsed};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

#[derive(Debug, Clone)]
pub struct Request {
    pub path: String,
    pub range: Option<(u64, Option<u64>)>,
    /// How many requests for this path came before.
    pub hit: usize,
}

#[derive(Debug, Clone, Default)]
pub struct Reply {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
    /// Close the connection after this many body bytes.
    pub cut_after: Option<usize>,
    /// Keep the connection open without finishing the body.
    pub stall: bool,
    /// Never answer.
    pub silent: bool,
    /// Do not tell how long the body is, as a broadcast does not.
    pub endless: bool,
    /// Send this many body bytes at a time, with a pause between them.
    pub trickle: Option<(usize, Duration)>,
}

impl Reply {
    pub fn status(status: u16) -> Self {
        Self {
            status,
            ..Self::default()
        }
    }

    pub fn ok(body: Vec<u8>) -> Self {
        Self {
            status: 200,
            body,
            ..Self::default()
        }
    }

    /// Serves `data` honouring the requested range.
    pub fn ranged(data: &[u8], request: &Request) -> Self {
        let Some((first, last)) = request.range else {
            return Self::ok(data.to_vec());
        };
        let len = data.len() as u64;
        if first >= len {
            return Self::status(416);
        }
        let last = last.unwrap_or(len - 1).min(len - 1);
        Self {
            status: 206,
            headers: vec![(
                "Content-Range".into(),
                format!("bytes {first}-{last}/{len}"),
            )],
            body: data[first as usize..=last as usize].to_vec(),
            ..Self::default()
        }
    }
}

/// Audio between two titles of [`with_title`].
pub const ICY_INTERVAL: usize = 1000;

/// Mixes `title` into `audio` as Icecast does: in full once, then empty.
pub fn with_title(audio: &[u8], title: &str) -> Vec<u8> {
    let mut out = Vec::new();
    for (at, part) in audio.chunks(ICY_INTERVAL).enumerate() {
        out.extend_from_slice(part);
        if part.len() == ICY_INTERVAL {
            let text = match at {
                0 => format!("StreamTitle='{title}';"),
                _ => String::new(),
            };
            let units = text.len().div_ceil(16);
            out.push(units as u8);
            out.extend_from_slice(text.as_bytes());
            out.resize(out.len() + units * 16 - text.len(), 0);
        }
    }
    out
}

pub struct Server {
    pub base: String,
    pub log: Arc<Mutex<Vec<Request>>>,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for Server {
    fn drop(&mut self) {
        self.task.abort();
    }
}

/// Waits until the other side has had enough.
async fn left(socket: &mut TcpStream) {
    while !matches!(socket.read(&mut [0; 64]).await, Ok(0) | Err(_)) {}
}

impl Server {
    pub async fn start(handler: impl Fn(&Request) -> Reply + Send + Sync + 'static) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let log: Arc<Mutex<Vec<Request>>> = Arc::default();
        let handler = Arc::new(handler);
        let hits: Arc<Mutex<HashMap<String, usize>>> = Arc::default();
        let seen = log.clone();
        let task = tokio::spawn(async move {
            loop {
                let Ok((mut socket, _)) = listener.accept().await else {
                    return;
                };
                let (handler, hits, seen) = (handler.clone(), hits.clone(), seen.clone());
                tokio::spawn(async move {
                    let mut raw = Vec::new();
                    let mut chunk = [0u8; 2048];
                    while !raw.windows(4).any(|w| w == b"\r\n\r\n") {
                        match socket.read(&mut chunk).await {
                            Ok(0) | Err(_) => return,
                            Ok(n) => raw.extend_from_slice(&chunk[..n]),
                        }
                    }
                    let text = String::from_utf8_lossy(&raw);
                    let path = text.split_whitespace().nth(1).unwrap_or("/").to_owned();
                    let range = text.lines().find_map(|line| {
                        let (name, value) = line.split_once(':')?;
                        if !name.eq_ignore_ascii_case("range") {
                            return None;
                        }
                        let (first, last) = value.trim().strip_prefix("bytes=")?.split_once('-')?;
                        Some((first.parse().ok()?, last.parse().ok()))
                    });
                    let hit = {
                        let mut hits = hits.lock().unwrap();
                        let count = hits.entry(path.clone()).or_insert(0);
                        *count += 1;
                        *count - 1
                    };
                    let request = Request { path, range, hit };
                    seen.lock().unwrap().push(request.clone());
                    let reply = handler(&request);
                    if reply.silent {
                        return left(&mut socket).await;
                    }
                    let mut head = format!("HTTP/1.1 {} X\r\nConnection: close\r\n", reply.status);
                    if !reply.endless {
                        head.push_str(&format!("Content-Length: {}\r\n", reply.body.len()));
                    }
                    for (name, value) in &reply.headers {
                        head.push_str(&format!("{name}: {value}\r\n"));
                    }
                    head.push_str("\r\n");
                    let sent = reply
                        .cut_after
                        .unwrap_or(reply.body.len())
                        .min(reply.body.len());
                    if socket.write_all(head.as_bytes()).await.is_err() {
                        return;
                    }
                    let (piece, pause) = reply.trickle.unwrap_or((usize::MAX, Duration::ZERO));
                    for part in reply.body[..sent].chunks(piece) {
                        if socket.write_all(part).await.is_err() {
                            return;
                        }
                        if !pause.is_zero() {
                            tokio::time::sleep(pause).await;
                        }
                    }
                    let _ = socket.flush().await;
                    if reply.stall {
                        drop(reply);
                        left(&mut socket).await;
                    }
                    let _ = socket.shutdown().await;
                });
            }
        });
        Self { base, log, task }
    }

    /// Serves the fixture directory with range support.
    pub async fn fixtures() -> Self {
        Self::start(|request| Reply::ranged(&fixture(&request.path[1..]), request)).await
    }

    pub fn source(&self, path: &str, container: Container) -> MediaSource {
        let mut source =
            MediaSource::progressive(ProviderId::Direct, format!("{}/{path}", self.base));
        source.container = container;
        if path.ends_with(".m3u8") {
            source.delivery = Delivery::Hls;
        }
        source
    }
}

pub fn fixture(name: &str) -> Vec<u8> {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../serenya-audio/tests/fixtures")
        .join(name);
    std::fs::read(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

pub fn engine() -> Engine {
    Engine::new(config()).unwrap()
}

pub fn config() -> EngineConfig {
    EngineConfig {
        allow_private_network: true,
        retry_backoff: Duration::from_millis(5),
        buffer: Duration::from_millis(200),
        passthrough_buffer: Duration::from_millis(200),
        ..EngineConfig::default()
    }
}

pub struct Consumer {
    parsed: Parsed,
    handle: PipelineHandle,
}

impl Consumer {
    pub async fn new(input: Input, handle: PipelineHandle) -> Self {
        let input = input
            .make_playable_async(get_codec_registry(), get_probe())
            .await
            .expect("songbird must accept the input");
        let Input::Live(LiveInput::Parsed(parsed), _) = input else {
            panic!("input was not parsed");
        };
        Self { parsed, handle }
    }

    /// Paces reads by `handle` from now on, as after a splice.
    pub fn follow(&mut self, handle: PipelineHandle) {
        self.handle = handle;
    }

    /// Waits until reading cannot underrun.
    async fn ready(&self) {
        let deadline = Instant::now() + Duration::from_secs(20);
        while self.handle.buffered() < Duration::from_millis(40)
            && !self.handle.is_decode_complete()
        {
            assert!(Instant::now() < deadline, "pipeline stalled");
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
    }

    /// One packet as the mixer would take it: raw bytes and decoded stereo.
    pub async fn packet(&mut self) -> Option<(Vec<u8>, Vec<f32>)> {
        self.ready().await;
        self.due().await
    }

    /// The same without waiting for a pipeline that is behind.
    pub async fn due(&mut self) -> Option<(Vec<u8>, Vec<f32>)> {
        let packet = self.parsed.format.next_packet().ok()??;
        let audio = self.parsed.decoder.decode(&packet).expect("decodable");
        let mut samples = Vec::new();
        audio.copy_to_vec_interleaved(&mut samples);
        Some((packet.data.into_vec(), samples))
    }

    /// At least `seconds` of stereo audio, or less at the end of the stream.
    pub async fn take(&mut self, seconds: f64) -> Vec<f32> {
        let mut out = Vec::new();
        while (out.len() as f64) < seconds * 96_000.0 {
            let Some((_, samples)) = self.packet().await else {
                break;
            };
            out.extend(samples);
        }
        out
    }

    pub async fn rest(&mut self) -> Vec<f32> {
        self.take(3_600.0).await
    }
}

pub fn seconds(stereo: &[f32]) -> f64 {
    stereo.len() as f64 / 96_000.0
}

/// Dominant frequency of the left channel in `[from, from + 0.4)` seconds,
/// from positive-going zero crossings.
pub fn frequency(stereo: &[f32], from: f64) -> f64 {
    let left: Vec<f32> = stereo
        .as_chunks::<2>()
        .0
        .iter()
        .skip((from * 48_000.0) as usize)
        .take(19_200)
        .map(|f| f[0])
        .collect();
    assert!(left.len() > 4_800, "not enough audio at {from}s");
    assert!(
        left.iter().any(|s| s.abs() > 0.05),
        "silence at {from}s instead of a tone"
    );
    let crossings = left
        .windows(2)
        .filter(|w| w[0] < 0.0 && w[1] >= 0.0)
        .count();
    crossings as f64 * 48_000.0 / left.len() as f64
}

#[track_caller]
pub fn assert_tone(stereo: &[f32], at: f64, hz: f64) {
    let found = frequency(stereo, at);
    assert!(
        (found - hz).abs() < hz * 0.03 + 3.0,
        "expected {hz} Hz at {at}s, found {found:.0} Hz"
    );
}

pub fn drain_events(
    events: &mut tokio::sync::mpsc::UnboundedReceiver<PipelineEvent>,
) -> Vec<PipelineEvent> {
    std::iter::from_fn(|| events.try_recv().ok()).collect()
}
