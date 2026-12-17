//! The other end of a load test: a media server, a Discord voice server and a
//! listener that checks every RTP packet it is sent.
//!
//! Ports from BASE (default 8092): voice WebSocket, UDP, media, control.
//! Control: /begin opens the measurement window, /end closes it and returns
//! the statistics, /events returns what each listener heard change.
//! A missing packet is only ever counted, never filled in.

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, Mutex};

use aes_gcm::{AeadInPlace, Aes256Gcm, KeyInit, Nonce, Tag};
use chacha20poly1305::{XChaCha20Poly1305, XNonce};
use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio_tungstenite::tungstenite::Message;

const FRAME: i64 = 20_000_000;
const SILENCE: [u8; 3] = [0xF8, 0xFF, 0xFE];
/// 10 us each; the last one holds everything longer.
const BINS: usize = 50_000;
const MAX_STREAMS: usize = 4096;

fn now() -> i64 {
    let mut t = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    unsafe { libc::clock_gettime(libc::CLOCK_REALTIME, &mut t) };
    t.tv_sec * 1_000_000_000 + t.tv_nsec
}

/// Where this can be reached. Everything is bound to all addresses when set.
fn address() -> std::net::Ipv4Addr {
    std::env::var("LISTENER_IP").map_or(std::net::Ipv4Addr::LOCALHOST, |ip| {
        ip.parse().expect("LISTENER_IP")
    })
}

fn bind_to() -> std::net::Ipv4Addr {
    if address().is_loopback() {
        address()
    } else {
        std::net::Ipv4Addr::UNSPECIFIED
    }
}

fn hash(data: &[u8]) -> u64 {
    data.iter().fold(0xcbf2_9ce4_8422_2325, |h, b| {
        (h ^ u64::from(*b)).wrapping_mul(0x100_0000_01b3)
    })
}

#[derive(Clone, Copy, PartialEq)]
enum Sound {
    None,
    Silence,
    /// A packet of a fixture, unchanged: (file, index).
    Known(u16, u32),
    /// Anything else that decrypts: re-encoded audio.
    Other,
}

#[derive(Default)]
struct Window {
    received: u64,
    lost: u64,
    duplicate: u64,
    reordered: u64,
    undecryptable: u64,
    silence: u64,
    other: u64,
    discontinuous: u64,
    timestamp_jumps: u64,
    bytes: u64,
    first: i64,
    last: i64,
    first_seq: i64,
    longest_gap: i64,
    gaps_over_40ms: u64,
    missing: HashSet<i64>,
    /// How far each packet is from the 20 ms grid of the first, 100 us bins.
    phase: Vec<u32>,
}

struct Stream {
    guild: u64,
    identified: i64,
    seq: i64,
    stamp: u32,
    last: i64,
    sound: Sound,
    first_audio: i64,
    packets: u64,
    gone: bool,
    w: Window,
    /// (time, kind, file, index)
    events: Vec<(i64, &'static str, i64, i64)>,
}

struct Listener {
    streams: Vec<Mutex<Option<Stream>>>,
    next: AtomicU32,
    open: AtomicBool,
    began: AtomicU64,
    known: HashMap<u64, (u16, u32)>,
    gaps: Vec<AtomicU32>,
    key: Aes256Gcm,
    /// For clients that know no AES mode (LISTENER_XCHACHA): offered second, used once one picks it.
    chacha: XChaCha20Poly1305,
    offer_chacha: bool,
    chacha_used: AtomicBool,
    requests: AtomicU64,
    media_bytes: AtomicU64,
    kernel_drops: AtomicU64,
    base: u16,
    /// The music server sends nothing while set.
    hold: AtomicBool,
    /// Bumped to end every transfer in the middle.
    cut: AtomicU64,
    /// Requests that still get a 503.
    refuse: AtomicU64,
    /// Sound of one guild, for /capture: (guild, packets behind their lengths).
    capture: Mutex<(u64, Vec<u8>)>,
}

impl Listener {
    fn packet(&self, data: &mut [u8], t: i64) {
        if data.len() < 12 + 20 || data[0] & 0xC0 != 0x80 {
            return;
        }
        let ssrc = u32::from_be_bytes(data[8..12].try_into().unwrap());
        let Some(slot) = self.streams.get(ssrc as usize) else {
            return;
        };
        let mut slot = slot.lock().unwrap();
        let Some(s) = slot.as_mut() else { return };
        let seq = u16::from_be_bytes([data[2], data[3]]);
        let stamp = u32::from_be_bytes(data[4..8].try_into().unwrap());
        // Sequence number without wrapping.
        let full = if s.packets == 0 {
            i64::from(seq)
        } else {
            s.seq + i64::from(seq.wrapping_sub(s.seq as u16) as i16)
        };
        let mut header = 12 + 4 * usize::from(data[0] & 0x0F);
        let mut extension = 0;
        if data[0] & 0x10 != 0 {
            extension = 4 * usize::from(u16::from_be_bytes([data[header + 2], data[header + 3]]));
            header += 4;
        }
        let end = data.len() - 4;
        let mut nonce = [0u8; 12];
        nonce[..4].copy_from_slice(&data[end..]);
        let (head, rest) = data.split_at_mut(header);
        let (body, rest) = rest.split_at_mut(end - header - 16);
        let tag = Tag::clone_from_slice(&rest[..16]);
        let opened = if self.chacha_used.load(Relaxed) {
            let mut long = [0u8; 24];
            long[..4].copy_from_slice(&nonce[..4]);
            self.chacha
                .decrypt_in_place_detached(XNonce::from_slice(&long), head, body, &tag)
        } else {
            self.key
                .decrypt_in_place_detached(Nonce::from_slice(&nonce), head, body, &tag)
        };
        let sound = match opened {
            Err(_) => None,
            Ok(()) => {
                let payload = &body[extension..];
                let mut capture = self.capture.lock().unwrap();
                if capture.0 == s.guild && capture.1.len() < 4 << 20 {
                    capture.1.extend((payload.len() as u16).to_be_bytes());
                    capture.1.extend(payload);
                }
                drop(capture);
                Some(if payload == SILENCE {
                    Sound::Silence
                } else if let Some((file, index)) = self.known.get(&hash(payload)) {
                    Sound::Known(*file, *index)
                } else {
                    Sound::Other
                })
            }
        };
        let gap = t - s.last;
        if self.open.load(Relaxed) {
            let began = self.began.load(Relaxed) as i64;
            let w = &mut s.w;
            if w.received == 0 {
                w.first = t;
                w.first_seq = full;
                w.phase = vec![0; 2_000];
                // A stream that was already late when the window opened.
                if s.packets > 0 && t - began > FRAME * 2 {
                    w.longest_gap = t - began;
                    w.gaps_over_40ms += 1;
                }
            } else {
                self.gaps[((gap / 10_000).max(0) as usize).min(BINS - 1)].fetch_add(1, Relaxed);
                w.longest_gap = w.longest_gap.max(gap);
                w.gaps_over_40ms += u64::from(gap > 2 * FRAME);
                if full == s.seq + 1 {
                } else if full > s.seq {
                    w.lost += (full - s.seq - 1) as u64;
                    if full - s.seq < 10_000 {
                        w.missing.extend(s.seq + 1..full);
                    }
                } else if w.missing.remove(&full) {
                    w.lost -= 1;
                    w.reordered += 1;
                } else {
                    w.duplicate += 1;
                }
                if i64::from(stamp.wrapping_sub(s.stamp) as i32) != 960 * (full - s.seq) {
                    w.timestamp_jumps += 1;
                }
            }
            w.received += 1;
            w.last = t;
            w.bytes += body.len() as u64;
            let off = (t - w.first) - FRAME * (full - w.first_seq);
            let bin = ((off / 100_000) + 1_000).clamp(0, 1_999);
            w.phase[bin as usize] += 1;
            match (sound, s.sound) {
                (None, _) => w.undecryptable += 1,
                (Some(Sound::Silence), _) => w.silence += 1,
                (Some(Sound::Other), _) => w.other += 1,
                (Some(Sound::Known(f, i)), Sound::Known(g, j)) if f != g || i != j + 1 => {
                    w.discontinuous += 1
                }
                _ => {}
            }
        }
        let sound = sound.unwrap_or(s.sound);
        let change = match (s.sound, sound) {
            (Sound::None | Sound::Silence, Sound::Known(..) | Sound::Other) => Some("sound"),
            (Sound::Known(f, i), Sound::Known(g, j)) if f != g || j != i + 1 => Some("jump"),
            (Sound::Known(..), Sound::Other) => Some("encoded"),
            (Sound::Other, Sound::Known(..)) => Some("original"),
            (Sound::Known(..) | Sound::Other, Sound::Silence) => Some("silence"),
            // Resumed without silence in between.
            _ if gap > 3 * FRAME && s.packets > 0 => Some("after-gap"),
            _ => None,
        };
        if let Some(kind) = change {
            if kind == "sound" && s.first_audio == 0 {
                s.first_audio = t;
            }
            if s.events.len() < 4_000 {
                let (file, index) = match sound {
                    Sound::Known(f, i) => (i64::from(f), i64::from(i)),
                    _ => (-1, -1),
                };
                s.events.push((t, kind, file, index));
            }
        }
        s.sound = sound;
        s.last = t;
        if full > s.seq || s.packets == 0 {
            s.seq = full;
            s.stamp = stamp;
        }
        s.packets += 1;
    }

    fn begin(&self) {
        self.gaps.iter().for_each(|g| g.store(0, Relaxed));
        for s in &self.streams {
            if let Some(s) = s.lock().unwrap().as_mut() {
                s.w = Window::default();
            }
        }
        self.kernel_drops.store(0, Relaxed);
        self.requests.store(0, Relaxed);
        self.media_bytes.store(0, Relaxed);
        self.began.store(now() as u64, Relaxed);
        self.open.store(true, Relaxed);
    }

    fn end(&self) -> Value {
        self.open.store(false, Relaxed);
        let ended = now();
        let began = self.began.load(Relaxed) as i64;
        let length = ended - began;
        let mut sums: HashMap<&str, u64> = HashMap::new();
        let mut each = Vec::new();
        let (mut longest, mut late20, mut late5, mut over) = (0, 0u64, 0u64, 0u64);
        for s in &self.streams {
            let mut s = s.lock().unwrap();
            let Some(s) = s.as_mut() else { continue };
            if s.gone {
                continue;
            }
            let w = &mut s.w;
            // Sound that stopped before the window closed is a gap as well.
            let tail = ended - if w.received == 0 { began } else { w.last };
            if tail > 2 * FRAME {
                w.longest_gap = w.longest_gap.max(tail);
                w.gaps_over_40ms += 1;
            }
            longest = longest.max(w.longest_gap);
            over += w.gaps_over_40ms;
            // Deadlines count from the earliest point of the stream's own grid
            // that at least one packet in a hundred meets.
            if w.received > 0 {
                let mut seen = 0;
                let floor = w.phase.iter().position(|n| {
                    seen += u64::from(*n);
                    seen * 100 >= w.received
                });
                let floor = floor.unwrap_or(0);
                late5 += w
                    .phase
                    .iter()
                    .skip(floor + 50)
                    .map(|n| u64::from(*n))
                    .sum::<u64>();
                late20 += w
                    .phase
                    .iter()
                    .skip(floor + 200)
                    .map(|n| u64::from(*n))
                    .sum::<u64>();
            }
            for (name, n) in [
                ("received", w.received),
                ("lost", w.lost),
                ("duplicate", w.duplicate),
                ("reordered", w.reordered),
                ("undecryptable", w.undecryptable),
                ("silence", w.silence),
                ("reencoded", w.other),
                ("discontinuous", w.discontinuous),
                ("timestamp_jumps", w.timestamp_jumps),
                ("payload_bytes", w.bytes),
            ] {
                *sums.entry(name).or_default() += n;
            }
            each.push(json!({"guild": s.guild, "received": w.received, "longest_ms": w.longest_gap as f64 / 1e6}));
        }
        let bins: Vec<u64> = self
            .gaps
            .iter()
            .map(|g| u64::from(g.load(Relaxed)))
            .collect();
        let total: u64 = bins.iter().sum();
        let at = |q: f64| {
            let want = (total as f64 * q).ceil().max(1.0) as u64;
            let mut seen = 0;
            let bin = bins.iter().position(|n| {
                seen += n;
                seen >= want
            });
            bin.map_or(0.0, |i| (i as f64 + 0.5) / 100.0)
        };
        json!({
            "window_s": length as f64 / 1e9, "streams": each.len(),
            "expected": each.len() as i64 * (length / FRAME), "totals": sums,
            "longest_gap_ms": longest as f64 / 1e6, "gaps_over_40ms": over,
            "late_over_5ms": late5, "late_over_20ms": late20,
            "interval_ms": {"p50": at(0.5), "p95": at(0.95), "p99": at(0.99), "p99.9": at(0.999)},
            "listener_kernel_drops": self.kernel_drops.load(Relaxed),
            "media_requests": self.requests.load(Relaxed), "media_bytes": self.media_bytes.load(Relaxed),
            "each": each,
        })
    }

    fn events(&self) -> Value {
        let mut out = Vec::new();
        for s in &self.streams {
            if let Some(s) = s.lock().unwrap().as_ref() {
                out.push(json!({"guild": s.guild, "identified": s.identified, "first_audio": s.first_audio,
                    "last": s.last, "packets": s.packets, "gone": s.gone, "events": s.events}));
            }
        }
        json!({"now": now(), "streams": out})
    }
}

/// Reads packets with the time the kernel got them.
fn listen(server: &Listener, port: u16) {
    unsafe {
        let fd = libc::socket(libc::AF_INET, libc::SOCK_DGRAM, 0);
        let set = |name, value: libc::c_int| {
            libc::setsockopt(fd, libc::SOL_SOCKET, name, (&raw const value).cast(), 4)
        };
        set(libc::SO_REUSEPORT, 1);
        if set(libc::SO_RCVBUFFORCE, 64 << 20) != 0 {
            eprintln!("small receive buffer: no CAP_NET_ADMIN");
            set(libc::SO_RCVBUF, 64 << 20);
        }
        set(libc::SO_TIMESTAMPNS, 1);
        set(libc::SO_RXQ_OVFL, 1);
        let address = libc::sockaddr_in {
            sin_family: libc::AF_INET as u16,
            sin_port: port.to_be(),
            sin_addr: libc::in_addr {
                s_addr: u32::from_ne_bytes(bind_to().octets()),
            },
            sin_zero: [0; 8],
        };
        assert_eq!(
            libc::bind(fd, (&raw const address).cast(), 16),
            0,
            "bind {port}"
        );
        const N: usize = 128;
        let mut data = vec![[0u8; 1600]; N];
        let mut control = vec![[0u64; 16]; N];
        let mut from = vec![address; N];
        let mut dropped = 0u32;
        loop {
            let mut iov: Vec<libc::iovec> = data
                .iter_mut()
                .map(|d| libc::iovec {
                    iov_base: d.as_mut_ptr().cast(),
                    iov_len: 1600,
                })
                .collect();
            let mut messages: Vec<libc::mmsghdr> = (0..N)
                .map(|i| {
                    let mut h: libc::mmsghdr = std::mem::zeroed();
                    h.msg_hdr.msg_name = (&raw mut from[i]).cast();
                    h.msg_hdr.msg_namelen = 16;
                    h.msg_hdr.msg_iov = &raw mut iov[i];
                    h.msg_hdr.msg_iovlen = 1;
                    h.msg_hdr.msg_control = control[i].as_mut_ptr().cast();
                    h.msg_hdr.msg_controllen = 128;
                    h
                })
                .collect();
            // Asleep between looks, not inside the call: a waiting reader would
            // be woken by every packet, at the sender's expense. The kernel
            // stamps each packet as it arrives, so times stay exact.
            let n = libc::recvmmsg(
                fd,
                messages.as_mut_ptr(),
                N as u32,
                libc::MSG_DONTWAIT,
                std::ptr::null_mut(),
            );
            if n <= 0 {
                std::thread::sleep(std::time::Duration::from_millis(1));
                continue;
            }
            for i in 0..n as usize {
                let (mut t, len) = (0, messages[i].msg_len as usize);
                let mut c = libc::CMSG_FIRSTHDR(&messages[i].msg_hdr);
                while !c.is_null() {
                    if (*c).cmsg_type == libc::SCM_TIMESTAMPNS {
                        let v: libc::timespec = std::ptr::read_unaligned(libc::CMSG_DATA(c).cast());
                        t = v.tv_sec * 1_000_000_000 + v.tv_nsec;
                    } else if (*c).cmsg_type == libc::SO_RXQ_OVFL {
                        let v: u32 = std::ptr::read_unaligned(libc::CMSG_DATA(c).cast());
                        server
                            .kernel_drops
                            .fetch_add(u64::from(v.wrapping_sub(dropped)), Relaxed);
                        dropped = v;
                    }
                    c = libc::CMSG_NXTHDR(&messages[i].msg_hdr, c);
                }
                let packet = &mut data[i][..len];
                if len == 74 && packet[..2] == [0, 1] {
                    // IP discovery.
                    let mut reply = [0u8; 74];
                    reply[1] = 2;
                    reply[3] = 70;
                    reply[4..8].copy_from_slice(&packet[4..8]);
                    let seen =
                        std::net::Ipv4Addr::from(from[i].sin_addr.s_addr.to_ne_bytes()).to_string();
                    reply[8..8 + seen.len()].copy_from_slice(seen.as_bytes());
                    reply[72..].copy_from_slice(&from[i].sin_port.to_ne_bytes());
                    libc::sendto(
                        fd,
                        reply.as_ptr().cast(),
                        74,
                        0,
                        (&raw const from[i]).cast(),
                        16,
                    );
                } else {
                    server.packet(packet, t);
                }
            }
        }
    }
}

async fn voice<S: AsyncRead + AsyncWrite + Unpin>(server: Arc<Listener>, socket: S) -> Option<()> {
    let ssrc = server.next.fetch_add(1, Relaxed);
    let _ = speak(&server, socket, ssrc).await;
    if let Some(s) = server.streams.get(ssrc as usize)?.lock().unwrap().as_mut() {
        s.gone = true;
    }
    Some(())
}

const GCM: &str = "aead_aes256_gcm_rtpsize";
const CHACHA: &str = "aead_xchacha20_poly1305_rtpsize";

async fn speak<S: AsyncRead + AsyncWrite + Unpin>(
    server: &Listener,
    socket: S,
    ssrc: u32,
) -> Option<()> {
    let mut ws = tokio_tungstenite::accept_async(socket).await.ok()?;
    let text = |v: Value| Message::text(v.to_string());
    ws.send(text(json!({"op": 8, "d": {"heartbeat_interval": 13750.0}})))
        .await
        .ok()?;
    while let Some(Ok(message)) = ws.next().await {
        let Message::Text(raw) = message else {
            continue;
        };
        let v: Value = serde_json::from_str(&raw).ok()?;
        let d = &v["d"];
        match v["op"].as_u64() {
            Some(0) => {
                let guild = &d["server_id"];
                let guild = guild
                    .as_str()
                    .and_then(|g| g.parse().ok())
                    .or(guild.as_u64())
                    .unwrap_or(0);
                *server.streams[ssrc as usize].lock().unwrap() = Some(Stream {
                    guild,
                    identified: now(),
                    seq: 0,
                    stamp: 0,
                    last: 0,
                    sound: Sound::None,
                    first_audio: 0,
                    packets: 0,
                    gone: false,
                    w: Window::default(),
                    events: Vec::new(),
                });
                let modes: &[&str] = if server.offer_chacha {
                    &[GCM, CHACHA]
                } else {
                    &[GCM]
                };
                let ready = json!({"op": 2, "d": {"ssrc": ssrc, "ip": address().to_string(), "port": server.base + 1,
                    "modes": modes}});
                ws.send(text(ready)).await.ok()?;
            }
            Some(1) => {
                let mode = d["data"]["mode"].as_str().unwrap_or(GCM);
                if mode == CHACHA {
                    server.chacha_used.store(true, Relaxed);
                }
                let key: Vec<u8> = (0..32).collect();
                let session = json!({"op": 4, "d": {"mode": mode, "secret_key": key,
                    "dave_protocol_version": 0}});
                ws.send(text(session)).await.ok()?;
            }
            Some(3) => ws.send(text(json!({"op": 6, "d": d}))).await.ok()?,
            _ => {}
        }
    }
    Some(())
}

async fn head(socket: &mut TcpStream, raw: &mut Vec<u8>) -> Option<String> {
    let mut chunk = [0u8; 4096];
    loop {
        if let Some(at) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
            let text = String::from_utf8_lossy(&raw[..at]).into_owned();
            raw.drain(..at + 4);
            return Some(text);
        }
        let n = socket.read(&mut chunk).await.ok()?;
        if n == 0 {
            return None;
        }
        raw.extend_from_slice(&chunk[..n]);
    }
}

type Files = HashMap<String, Arc<Vec<u8>>>;

async fn media(server: Arc<Listener>, files: Arc<Files>, mut socket: TcpStream) -> Option<()> {
    socket.set_nodelay(true).ok()?;
    let mut raw = Vec::new();
    loop {
        let text = head(&mut socket, &mut raw).await?;
        server.requests.fetch_add(1, Relaxed);
        if server
            .refuse
            .try_update(Relaxed, Relaxed, |n| n.checked_sub(1))
            .is_ok()
        {
            socket
                .write_all(b"HTTP/1.1 503 X\r\nContent-Length: 0\r\n\r\n")
                .await
                .ok()?;
            continue;
        }
        let cut = server.cut.load(Relaxed);
        let path = text
            .split_whitespace()
            .nth(1)?
            .split('?')
            .next()?
            .trim_start_matches('/')
            .to_owned();
        let Some(data) = files.get(&path) else {
            socket
                .write_all(b"HTTP/1.1 404 X\r\nContent-Length: 0\r\n\r\n")
                .await
                .ok()?;
            continue;
        };
        let range = text.lines().find_map(|l| {
            let (name, value) = l.split_once(':')?;
            if !name.eq_ignore_ascii_case("range") {
                return None;
            }
            let (a, b) = value.trim().strip_prefix("bytes=")?.split_once('-')?;
            Some((a.parse::<usize>().ok()?, b.parse::<usize>().ok()))
        });
        let end = data.len() - 1;
        let (first, last) = range.map_or((0, end), |(a, b)| (a, b.unwrap_or(end).min(end)));
        let kind = match path.rsplit('.').next() {
            Some("webm") => "audio/webm",
            Some("m4a") => "audio/mp4",
            Some("mp3") => "audio/mpeg",
            Some("flac") => "audio/flac",
            Some("m3u8") => "application/vnd.apple.mpegurl",
            Some("ts") => "video/mp2t",
            _ => "application/octet-stream",
        };
        if first > last {
            return None;
        }
        let status = if range.is_some() {
            "206 Partial Content"
        } else {
            "200 OK"
        };
        let mut answer = format!(
            "HTTP/1.1 {status}\r\nContent-Type: {kind}\r\nAccept-Ranges: bytes\r\nContent-Length: {}\r\n",
            last + 1 - first
        );
        if range.is_some() {
            answer += &format!("Content-Range: bytes {first}-{last}/{}\r\n", data.len());
        }
        socket.write_all((answer + "\r\n").as_bytes()).await.ok()?;
        if text.starts_with("HEAD") {
            continue;
        }
        for part in data[first..=last].chunks(16 * 1024) {
            while server.hold.load(Relaxed) {
                tokio::time::sleep(std::time::Duration::from_millis(1)).await;
            }
            if server.cut.load(Relaxed) != cut {
                return None;
            }
            socket.write_all(part).await.ok()?;
            server.media_bytes.fetch_add(part.len() as u64, Relaxed);
        }
    }
}

async fn control(server: Arc<Listener>, mut socket: TcpStream) -> Option<()> {
    let text = head(&mut socket, &mut Vec::new()).await?;
    let body = match text.split_whitespace().nth(1)? {
        "/begin" => {
            server.begin();
            json!({"now": now()})
        }
        "/end" => server.end(),
        "/hold" | "/release" => {
            server.hold.store(text.contains("/hold"), Relaxed);
            json!({})
        }
        "/events" => server.events(),
        "/cut" => json!({"now": now(), "cut": server.cut.fetch_add(1, Relaxed)}),
        "/requests" => {
            json!({"requests": server.requests.load(Relaxed), "media_bytes": server.media_bytes.load(Relaxed)})
        }
        path if path.starts_with("/refuse/") => {
            server.refuse.store(path[8..].parse().ok()?, Relaxed);
            json!({})
        }
        path if path.starts_with("/capture/") => {
            *server.capture.lock().unwrap() = (path[9..].parse().ok()?, Vec::new());
            json!({})
        }
        "/captured" => {
            let data = std::mem::take(&mut *server.capture.lock().unwrap()).1;
            json!(data.iter().map(|b| format!("{b:02x}")).collect::<String>())
        }
        _ => json!({}),
    };
    let body = body.to_string();
    let answer = format!(
        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    socket.write_all(answer.as_bytes()).await.ok()
}

fn load(dir: &str) -> (Files, HashMap<u64, (u16, u32)>) {
    let (mut files, mut known) = (HashMap::new(), HashMap::new());
    let mut pending = vec![std::path::PathBuf::from(dir)];
    let mut names = Vec::new();
    while let Some(at) = pending.pop() {
        for entry in std::fs::read_dir(at).unwrap().flatten() {
            let path = entry.path();
            if path.is_dir() {
                pending.push(path);
                continue;
            }
            let name = path
                .strip_prefix(dir)
                .unwrap()
                .to_string_lossy()
                .into_owned();
            files.insert(name.clone(), Arc::new(std::fs::read(&path).unwrap()));
            names.push(name);
        }
    }
    names.retain(|n| n.ends_with(".packets"));
    names.sort();
    // `x.webm.packets`: each Opus packet behind its length as a big-endian u16.
    for (file, name) in names.iter().enumerate() {
        let (data, mut at, mut index) = (&files[name], 0, 0u32);
        while at + 2 <= data.len() {
            let len = usize::from(u16::from_be_bytes([data[at], data[at + 1]]));
            known.insert(hash(&data[at + 2..at + 2 + len]), (file as u16, index));
            at += 2 + len;
            index += 1;
        }
        eprintln!("file {file}: {name}, {index} packets");
    }
    (files, known)
}

async fn serve<F: Future<Output = Option<()>> + Send + 'static>(
    port: u16,
    make: impl Fn(TcpStream) -> F,
) {
    // The default backlog of 128 drops some of 200 connections that come at
    // once, which the bot then repeats only after a second.
    let socket = tokio::net::TcpSocket::new_v4().unwrap();
    socket.set_reuseaddr(true).unwrap();
    socket
        .bind(format!("{}:{port}", bind_to()).parse().unwrap())
        .unwrap();
    let listener = socket.listen(4096).unwrap();
    loop {
        if let Ok((socket, _)) = listener.accept().await {
            tokio::spawn(make(socket));
        }
    }
}

#[tokio::main(flavor = "multi_thread", worker_threads = 2)]
async fn main() {
    let base: u16 = std::env::var("LISTENER_PORT").map_or(8092, |p| p.parse().unwrap());
    let dir = std::env::args().nth(1).expect("media directory");
    let (files, known) = load(&dir);
    let key: Vec<u8> = (0..32).collect();
    let server = Arc::new(Listener {
        streams: (0..MAX_STREAMS).map(|_| Mutex::new(None)).collect(),
        next: AtomicU32::new(1),
        open: AtomicBool::new(false),
        began: AtomicU64::new(0),
        known,
        gaps: (0..BINS).map(|_| AtomicU32::new(0)).collect(),
        key: Aes256Gcm::new_from_slice(&key).unwrap(),
        chacha: XChaCha20Poly1305::new_from_slice(&key).unwrap(),
        offer_chacha: std::env::var_os("LISTENER_XCHACHA").is_some(),
        chacha_used: AtomicBool::new(false),
        requests: AtomicU64::new(0),
        media_bytes: AtomicU64::new(0),
        kernel_drops: AtomicU64::new(0),
        base,
        hold: AtomicBool::new(false),
        cut: AtomicU64::new(0),
        refuse: AtomicU64::new(0),
        capture: Mutex::new((0, Vec::new())),
    });
    for _ in 0..2 {
        let server = server.clone();
        std::thread::spawn(move || listen(&server, server.base + 1));
    }
    let files = Arc::new(files);
    let (a, b, c) = (server.clone(), server.clone(), server.clone());
    println!("listener ready on {base}");
    // The same voice server behind TLS, for servers that only speak wss.
    if let Ok(path) = std::env::var("LISTENER_CERT") {
        let pem = std::fs::read(path).expect("LISTENER_CERT");
        let chain = rustls_pemfile::certs(&mut &pem[..])
            .collect::<Result<_, _>>()
            .unwrap();
        let key = rustls_pemfile::private_key(&mut &pem[..]).unwrap().unwrap();
        let config = tokio_rustls::rustls::ServerConfig::builder_with_provider(Arc::new(
            tokio_rustls::rustls::crypto::aws_lc_rs::default_provider(),
        ))
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(chain, key)
        .unwrap();
        let acceptor = tokio_rustls::TlsAcceptor::from(Arc::new(config));
        let server = server.clone();
        tokio::spawn(serve(base + 4, move |s| {
            let (server, acceptor) = (server.clone(), acceptor.clone());
            async move { voice(server, acceptor.accept(s).await.ok()?).await }
        }));
    }
    tokio::join!(
        serve(base, move |s| {
            let _ = s.set_nodelay(true);
            voice(a.clone(), s)
        }),
        serve(base + 2, move |s| media(b.clone(), files.clone(), s)),
        serve(base + 3, move |s| control(c.clone(), s)),
    );
}
