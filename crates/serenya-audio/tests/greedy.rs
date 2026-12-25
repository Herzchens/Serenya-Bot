//! Files that claim to need all the memory there is, some of them sent by a
//! server that never stops. A request the system cannot meet ends the whole
//! process, and with it the music of everybody else.

use std::io::{Read, Write};
use std::net::TcpListener;
use std::time::Duration;

use resonare::Container;
use serenya_audio::{Mode, OpenOptions};
use serenya_testkit::audio::*;
use songbird::input::{Input, LiveInput};

/// What a file may take at once: a large cover, and what is read ahead.
const MOST: usize = 80 << 20;
/// How much is sent of what never ends.
const SENT: usize = 400 << 20;

#[global_allocator]
static ALLOCATOR: dhat::Alloc = dhat::Alloc;

/// Sends `head` and then `more` over and over. Returns its address.
fn endless(head: Vec<u8>, more: &'static [u8]) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    std::thread::spawn(move || {
        for socket in listener.incoming() {
            let (mut socket, head) = (socket.unwrap(), head.clone());
            std::thread::spawn(move || {
                let mut request = [0; 4_096];
                let _ = socket.read(&mut request);
                let zeros = more.repeat((64 << 10) / more.len());
                let answer = b"HTTP/1.1 200 OK\r\nConnection: close\r\n\r\n";
                // Whoever has had enough hangs up.
                let mut sent = socket.write_all(answer).and(socket.write_all(&head));
                for _ in 0..SENT / zeros.len() {
                    if sent.is_err() {
                        return;
                    }
                    sent = socket.write_all(&zeros);
                }
            });
        }
    });
    format!("http://{address}")
}

fn be32(n: u32) -> [u8; 4] {
    n.to_be_bytes()
}

/// `tone.caf` as a description of `format`, `per_packet` bytes and `frames`.
fn caf(format: &[u8; 4], per_packet: u32, frames: u32) -> Vec<u8> {
    let mut file = fixture("tone.caf");
    file[28..32].copy_from_slice(format);
    file[36..40].copy_from_slice(&be32(per_packet));
    file[40..44].copy_from_slice(&be32(frames));
    file
}

/// `tone.aiff` for as many speakers as a file can name.
fn speakers() -> Vec<u8> {
    let mut file = fixture("tone.aiff");
    file[20..22].copy_from_slice(&[0xff, 0xff]);
    file
}

/// The start of `tone_vorbis.webm`, then a block as long as a gigabyte.
fn webm() -> Vec<u8> {
    let mut file = fixture("tone_vorbis.webm");
    // The file, too, is of a size nobody knows, so that all of it belongs to it.
    let segment = [0x18, 0x53, 0x80, 0x67, 0x01];
    let at = file.windows(5).position(|w| w == segment).unwrap();
    file[at + 5..at + 12].fill(0xff);
    let cluster = [0x1f, 0x43, 0xb6, 0x75];
    let at = file.windows(4).position(|w| w == cluster).unwrap();
    file.truncate(at);
    file.extend_from_slice(&cluster);
    // Of a size nobody knows, at 0 ms.
    file.extend_from_slice(&[0x01, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff]);
    file.extend_from_slice(&[0xe7, 0x81, 0x00]);
    file.extend_from_slice(&[0xa3, 0x08, 0x40, 0x00, 0x00, 0x00]);
    file.extend_from_slice(&[0x81, 0x00, 0x00, 0x80]);
    file
}

/// An index of as many entries as a number can hold.
fn mp4(table: &[u8; 4], fields: usize) -> Vec<u8> {
    const SIZE: u32 = 0xf000_0000;
    let mut file = b"\0\0\0\x14ftypM4A \0\0\0\0M4A ".to_vec();
    // Each in the one before, and all of them without an end.
    for (depth, name) in [b"moov", b"trak", b"mdia", b"minf", b"stbl", table]
        .into_iter()
        .enumerate()
    {
        file.extend_from_slice(&be32(SIZE - 8 * depth as u32));
        file.extend_from_slice(name);
    }
    file.extend(std::iter::repeat_n(0, 4 * fields));
    file.extend_from_slice(&be32(0x7000_0000 / 4));
    file
}

/// All of `tone_vorbis.webm` that comes before the sound.
fn before_the_sound() -> Vec<u8> {
    let mut file = webm();
    let cluster = file.windows(4).rposition(|w| w == [0x1f, 0x43, 0xb6, 0x75]);
    file.truncate(cluster.unwrap());
    file
}

/// The start of `tone_vorbis.webm`, then an element as long as two gigabytes.
fn webm_with(id: [u8; 4]) -> Vec<u8> {
    let mut file = before_the_sound();
    file.extend_from_slice(&id);
    file.extend_from_slice(&[0x08, 0x70, 0, 0, 0]);
    file
}

/// A title or a cover as long as the tag may be, which is a quarter gigabyte.
fn mp3(frame: &[u8; 4]) -> Vec<u8> {
    let mut file = b"ID3\x04\x00\x00\x7f\x7f\x7f\x7f".to_vec();
    file.extend_from_slice(frame);
    file.extend_from_slice(b"\x7f\x7f\x7f\x00\x00\x00\x00");
    file
}

/// A chunk of text between the header and the sound.
fn chunk(name: &str, before: &[u8], id: &[u8; 4], little: bool) -> Vec<u8> {
    let mut file = fixture(name);
    let at = file.windows(4).position(|w| w == before).unwrap();
    file.truncate(at);
    file.extend_from_slice(id);
    let size = 1_u32 << 30;
    file.extend_from_slice(&if little {
        size.to_le_bytes()
    } else {
        size.to_be_bytes()
    });
    file
}

/// Plays it, as long as that takes no more than a few seconds.
async fn play(source: resonare::MediaSource, mode: Mode) {
    let engine = engine();
    let options = OpenOptions {
        mode,
        ..OpenOptions::default()
    };
    let opened = tokio::time::timeout(Duration::from_secs(20), engine.open(source, options)).await;
    if let Ok(Err(error)) = &opened {
        eprintln!("refused: {error}");
    }
    let Ok(Ok(pipeline)) = opened else {
        return;
    };
    let Input::Live(LiveInput::Raw(mut stream), _) = pipeline.input else {
        unreachable!("transcoding yields raw input");
    };
    let mut buffer = [0; 7_680];
    for _ in 0..500 {
        if !matches!(stream.input.read(&mut buffer), Ok(1..)) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(2)).await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn no_file_gets_all_the_memory_it_asks_for() {
    // Any more, and the bits of a sample do not fit their number.
    const HUGE: u32 = 1 << 28;
    let whole = [
        (
            "frames in a packet",
            Container::Caf,
            caf(b"lpcm", 2, 1 << 31),
        ),
        ("a coded block", Container::Caf, caf(b"ima4", 34, 1 << 31)),
        ("speakers", Container::Aiff, speakers()),
    ];
    let cases = [
        ("bytes in a packet", Container::Caf, caf(b"lpcm", HUGE, 1)),
        ("a coded packet", Container::Caf, caf(b"ima4", HUGE, 64)),
        ("a block", Container::WebM, webm()),
        ("a title", Container::Mp3, mp3(b"TIT2")),
        ("a cover", Container::Mp3, mp3(b"APIC")),
        (
            "text",
            Container::Aiff,
            chunk("tone.aiff", b"SSND", b"NAME", false),
        ),
        (
            "a list",
            Container::Wav,
            chunk("tone.wav", b"data", b"LIST", true),
        ),
    ];
    let mut greedy = Vec::new();
    let list = b"#EXTM3U\n#EXT-X-TARGETDURATION:4\n#EXT-X-PLAYLIST-TYPE:VOD\n".to_vec();
    let cue: &[u8] = &[
        0xbb, 0x8b, 0xb3, 0x81, 1, 0xb7, 0x86, 0xf7, 0x81, 1, 0xf1, 0x81, 1,
    ];
    let tag: &[u8] = &[
        0x73, 0x73, 0x8b, 0x67, 0xc8, 0x88, 0x45, 0xa3, 0x81, 0x41, 0x44, 0x87, 0x81, 0x41,
    ];
    let tags: &[u8] = &[
        0x12, 0x54, 0xc3, 0x67, 0x91, 0x73, 0x73, 0x8e, 0x67, 0xc8, 0x8b, 0x45, 0xa3, 0x81, 0x41,
        0x44, 0x87, 0x84, 0x41, 0x41, 0x41, 0x41,
    ];
    let indexes = [
        (
            "sizes",
            Container::Mp4,
            mp4(b"stsz", 2),
            &[0, 0, 0, 1][..],
            "/",
        ),
        ("times", Container::Mp4, mp4(b"stts", 1), &[0, 0, 0, 1], "/"),
        (
            "offsets",
            Container::Mp4,
            mp4(b"stco", 1),
            &[0, 0, 0, 1],
            "/",
        ),
        (
            "chunks",
            Container::Mp4,
            mp4(b"stsc", 1),
            &[0, 0, 0, 1],
            "/",
        ),
        (
            "cues",
            Container::WebM,
            webm_with([0x1c, 0x53, 0xbb, 0x6b]),
            cue,
            "/",
        ),
        (
            "tags",
            Container::WebM,
            webm_with([0x12, 0x54, 0xc3, 0x67]),
            tag,
            "/",
        ),
        (
            "tags after tags",
            Container::WebM,
            before_the_sound(),
            tags,
            "/",
        ),
        (
            "a list",
            Container::Mp3,
            list,
            b"#EXTINF:4,\na.ts\n",
            "/a.m3u8",
        ),
        ("nothing", Container::Unknown, Vec::new(), &[0], "/"),
    ];
    let whole = whole.map(|(what, container, file)| (what, container, file, None));
    let cases = cases.map(|(what, container, file)| (what, container, file, Some((&[0][..], "/"))));
    let indexes = indexes
        .map(|(what, container, file, more, path)| (what, container, file, Some((more, path))));
    for (what, container, file, more) in whole.into_iter().chain(cases).chain(indexes) {
        let sent = file.clone();
        let server = Server::start(move |request| Reply::ranged(&sent, request)).await;
        let mut source = server.source("/", container);
        if let Some((more, path)) = more {
            source.url = endless(file, more) + path;
            if path.ends_with(".m3u8") {
                source.delivery = resonare::Delivery::Hls;
            }
        }
        let profiler = dhat::Profiler::builder().testing().build();
        play(source, Mode::Transcode).await;
        let peak = dhat::HeapStats::get().max_bytes;
        drop(profiler);
        eprintln!("{container:?}, {what}: {} MiB", peak >> 20);
        if peak > MOST {
            greedy.push(format!("{container:?}, {what}: {} MiB", peak >> 20));
        }
    }
    assert!(greedy.is_empty(), "{greedy:#?}");
}
