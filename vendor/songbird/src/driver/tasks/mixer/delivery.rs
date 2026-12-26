//! How much of what is sent gets to the voice server, and what is done about it.
//!
//! The voice server reports about once a second how many of the last packets it
//! did not get. For as long as some are lost, each packet is sent again with the
//! ones after it. Packets that are lost one by one are then made up for before
//! their turn to be played, at the price of the bandwidth.

use crate::{
    driver::{
        crypto::Cipher,
        tasks::error::{Error, Result},
    },
    events::context_data::DeliveryData,
};
use discortp::{rtcp::MutableRtcpPacket, Packet};
use std::{
    collections::VecDeque,
    net::UdpSocket,
    time::{Duration, Instant},
};
use tracing::info;

/// Between two looks at the socket. It has room for few packets, so this is less
/// than the time between two reports.
const LOOK: Duration = Duration::from_millis(500);
/// What losses are added up over before anyone is told.
const WINDOW: Duration = Duration::from_secs(10);
/// Of 256 packets, how many have to be lost for packets to be repeated: one of the
/// fifty in a report.
const LOSSY: u8 = 5;
/// From here on, each packet is repeated twice.
const VERY_LOSSY: u8 = 26;
/// How long packets are repeated after the last loss. Losses are not seen while
/// they are made up for, so each time they are back this doubles.
const HOLD: Duration = Duration::from_secs(30);
const LONGEST_HOLD: Duration = Duration::from_secs(240);

/// More than a datagram carries on the way here. Windows takes one that does not
/// fit for a failure of the socket.
const DATAGRAM_MAX: usize = 2048;
const BLOCK_LEN: usize = 24;

/// Leaves only reports in the queue of a socket whose voices nobody reads. Discord
/// sends what the others in the channel say even to a deafened bot, hundreds of
/// packets between two looks, and a report that finds the queue full is lost.
#[cfg(not(feature = "receive"))]
pub fn take_only_reports(socket: &socket2::Socket) -> std::io::Result<()> {
    #[cfg(any(target_os = "linux", target_os = "android"))]
    {
        use socket2::SockFilter;
        // The second byte after the UDP header is the type: take the datagram
        // whole if it is that of a report, and nothing of it otherwise.
        const TYPE_AT: u32 = 8 + 1;
        const RECEIVER_REPORT: u32 = 201;
        const LOAD_BYTE_AT: u16 = 0x30;
        const SKIP_UNLESS_EQUAL: u16 = 0x15;
        const TAKE: u16 = 0x06;
        let filter = socket.attach_filter(&[
            SockFilter::new(LOAD_BYTE_AT, 0, 0, TYPE_AT),
            SockFilter::new(SKIP_UNLESS_EQUAL, 0, 1, RECEIVER_REPORT),
            SockFilter::new(TAKE, 0, 0, u32::MAX),
            SockFilter::new(TAKE, 0, 0, 0),
        ]);
        match filter {
            // Reports are read so often that few of them have to fit.
            Ok(()) => return socket.set_recv_buffer_size(2048),
            Err(e) => tracing::warn!("The system takes no socket filter, so more is queued: {e}"),
        }
    }
    socket.set_recv_buffer_size(1 << 18)
}

/// The delivery of the packets of one connection.
pub struct Delivery {
    ssrc: u32,
    next_look: Instant,
    /// A report was understood on this connection.
    heard: bool,
    /// The end of the time that `lost` is added up over, and the reports in it.
    window: Option<Instant>,
    lost: u32,
    reports: u32,
    repeat: Option<Box<Repeat>>,
    hold: Duration,
    /// When packets were last repeated.
    repeated: Option<Instant>,
}

/// What is needed only while packets are repeated.
struct Repeat {
    /// The last packets, the oldest first.
    sent: VecDeque<Vec<u8>>,
    copies: usize,
    until: Instant,
}

impl Delivery {
    #[must_use]
    pub fn new(ssrc: u32) -> Self {
        Self {
            ssrc,
            next_look: Instant::now(),
            heard: false,
            window: None,
            lost: 0,
            reports: 0,
            repeat: None,
            hold: HOLD,
            repeated: None,
        }
    }

    /// Takes the reports that have arrived. Returns what was lost at the end of a
    /// time in which something was.
    pub fn look(
        &mut self,
        now: Instant,
        socket: &UdpSocket,
        cipher: &Cipher,
    ) -> Result<Option<DeliveryData>> {
        if now < self.next_look {
            return Ok(None);
        }
        self.next_look = now + LOOK;

        let mut buffer = [0; DATAGRAM_MAX];
        loop {
            match socket.recv(&mut buffer) {
                Ok(len) =>
                    if let Some(lost) = share_lost(&mut buffer[..len], self.ssrc, cipher) {
                        self.reported(now, lost);
                    },
                Err(e) => match Error::from(e).disarm_would_block() {
                    Ok(()) => break,
                    Err(e) => return Err(e),
                },
            }
        }

        if self.repeat.as_ref().is_some_and(|r| now >= r.until) {
            self.repeat = None;
            self.repeated = Some(now);
        }

        if self.window.is_none_or(|end| now < end) {
            return Ok(None);
        }
        let data = DeliveryData {
            lost: self.lost as f32 / (256 * self.reports.max(1)) as f32,
            repeating: self.repeat.is_some(),
        };
        self.window = None;
        Ok(Some(data))
    }

    fn reported(&mut self, now: Instant, lost: u8) {
        if !std::mem::replace(&mut self.heard, true) {
            info!("The voice server reports how many packets it gets.");
        }
        if lost > 0 && self.window.is_none() {
            self.window = Some(now + WINDOW);
            (self.lost, self.reports) = (0, 0);
        }
        self.lost += u32::from(lost);
        self.reports += 1;

        if lost < LOSSY {
            return;
        }
        let copies = if lost < VERY_LOSSY { 1 } else { 2 };
        if let Some(repeat) = &mut self.repeat {
            repeat.copies = repeat.copies.max(copies);
            repeat.until = now + self.hold;
            return;
        }
        let back = self
            .repeated
            .is_some_and(|end| now.saturating_duration_since(end) < self.hold);
        self.hold = if back {
            (self.hold * 2).min(LONGEST_HOLD)
        } else {
            HOLD
        };
        self.repeat = Some(Box::new(Repeat {
            sent: VecDeque::with_capacity(2),
            copies,
            until: now + self.hold,
        }));
    }

    /// Sends the packets before `packet` again if some are being lost. To be
    /// called right after `packet` was sent.
    #[inline]
    pub fn repeat(&mut self, socket: &UdpSocket, packet: &[u8]) -> std::io::Result<()> {
        match &mut self.repeat {
            Some(repeat) => repeat.after(socket, packet),
            None => Ok(()),
        }
    }
}

impl Repeat {
    fn after(&mut self, socket: &UdpSocket, packet: &[u8]) -> std::io::Result<()> {
        let mut result = Ok(());
        for old in &self.sent {
            result = result.and(socket.send(old).map(drop));
        }
        let mut room = if self.sent.len() < self.copies {
            None
        } else {
            self.sent.pop_front()
        }
        .unwrap_or_default();
        room.clear();
        room.extend_from_slice(packet);
        self.sent.push_back(room);
        result
    }
}

/// Of 256 packets of `ssrc`, how many did not arrive, if `packet` is a receiver
/// report that says so. Anything else that arrives here is of no use.
fn share_lost(packet: &mut [u8], ssrc: u32, cipher: &Cipher) -> Option<u8> {
    let blocks = usize::from(*packet.first()? & 0x1f);
    let mut report = MutableRtcpPacket::new(packet)?;
    if !matches!(report, MutableRtcpPacket::ReceiverReport(_)) {
        return None;
    }
    let header = report.packet().len() - report.payload().len();
    let (start, end) = cipher.decrypt_pkt_in_place(&mut report, 0).ok()?;
    let plain = report.payload();
    let plain = plain.get(start - header..plain.len().checked_sub(end)?)?;
    plain
        .chunks_exact(BLOCK_LEN)
        .take(blocks)
        .find(|block| block[..4] == ssrc.to_be_bytes())
        .map(|block| block[4])
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::driver::CryptoMode;

    const SSRC: u32 = 0x0102_0304;

    struct Rig {
        cipher: Cipher,
        bot: UdpSocket,
        server: UdpSocket,
        delivery: Delivery,
        start: Instant,
        nonce: u32,
    }

    impl Rig {
        fn new() -> Self {
            let bot = UdpSocket::bind("127.0.0.1:0").unwrap();
            #[cfg(not(feature = "receive"))]
            let bot = {
                let socket = socket2::Socket::from(bot);
                take_only_reports(&socket).unwrap();
                UdpSocket::from(socket)
            };
            let server = UdpSocket::bind("127.0.0.1:0").unwrap();
            bot.connect(server.local_addr().unwrap()).unwrap();
            server.connect(bot.local_addr().unwrap()).unwrap();
            bot.set_nonblocking(true).unwrap();
            server
                .set_read_timeout(Some(Duration::from_millis(200)))
                .unwrap();
            let delivery = Delivery::new(SSRC);
            Self {
                cipher: CryptoMode::Aes256Gcm.cipher_from_key(&[7; 32]).unwrap(),
                bot,
                server,
                start: delivery.next_look,
                delivery,
                nonce: 0,
            }
        }

        fn report(&mut self, ssrc: u32, lost: u8) {
            const TAG: usize = 16;
            const NONCE: usize = 4;
            let mut packet = vec![0; 8 + BLOCK_LEN + TAG + NONCE];
            packet[..8].copy_from_slice(&[0x81, 201, 0, 7, 0, 0, 0, 9]);
            packet[8..12].copy_from_slice(&ssrc.to_be_bytes());
            packet[12] = lost;
            self.nonce += 1;
            let nonce = packet.len() - NONCE;
            packet[nonce..].copy_from_slice(&self.nonce.to_be_bytes());
            let len = packet.len() - 8;
            let mut view = MutableRtcpPacket::new(&mut packet).unwrap();
            self.cipher.encrypt_pkt_in_place(&mut view, len).unwrap();
            self.server.send(&packet).unwrap();
        }

        /// Looks at `at` seconds from the start, once what was sent is there.
        fn look(&mut self, at: u64) -> Option<DeliveryData> {
            std::thread::sleep(Duration::from_millis(20));
            let now = self.start + Duration::from_secs(at);
            self.delivery.look(now, &self.bot, &self.cipher).unwrap()
        }

        /// What arrives when `packets` are sent.
        fn arrive(&mut self, packets: &[&[u8]]) -> Vec<Vec<u8>> {
            for packet in packets {
                self.bot.send(packet).unwrap();
                self.delivery.repeat(&self.bot, packet).unwrap();
            }
            let mut buffer = [0; 64];
            std::iter::from_fn(|| {
                let len = self.server.recv(&mut buffer).ok()?;
                Some(buffer[..len].to_vec())
            })
            .collect()
        }
    }

    #[test]
    fn packets_are_repeated_only_while_some_are_lost() {
        let mut rig = Rig::new();
        rig.report(SSRC, 0);
        assert_eq!(rig.look(0), None);
        assert_eq!(rig.arrive(&[b"a", b"b"]), [b"a", b"b"]);

        rig.report(SSRC, 70);
        assert_eq!(rig.look(1), None);
        let arrived = rig.arrive(&[b"c", b"d", b"e", b"f"]);
        assert_eq!(arrived, [b"c", b"d", b"c", b"e", b"c", b"d", b"f", b"d", b"e"]);

        // Over 30 s after the last loss.
        rig.look(32);
        assert_eq!(rig.arrive(&[b"g", b"h"]), [b"g", b"h"]);
    }

    /// Whoever reaches the socket may send anything, and so may the server.
    #[test]
    fn a_strange_report_is_no_report() {
        let cipher = CryptoMode::Aes256Gcm.cipher_from_key(&[7; 32]).unwrap();
        let mut state = 1_u64;
        let mut below = |sides: usize| {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            (state >> 11) as usize % sides
        };
        for _ in 0..200_000 {
            let length = below(90);
            let mut packet: Vec<u8> = (0..length).map(|_| below(256) as u8).collect();
            if length > 1 && below(4) > 0 {
                packet[0] = 0x80 | below(32) as u8;
                packet[1] = 200 + below(3) as u8;
            }
            // Half of them are sealed properly around nonsense.
            if length >= 8 + 16 + 4 && packet[1] == 201 && below(2) == 0 {
                let mut view = MutableRtcpPacket::new(&mut packet).unwrap();
                let _ = cipher.encrypt_pkt_in_place(&mut view, length - 8);
            }
            let _ = share_lost(&mut packet, SSRC, &cipher);
        }
    }

    /// In a channel where others spoke, hardly any report was read.
    #[test]
    #[cfg(not(feature = "receive"))]
    fn a_report_is_read_while_others_speak() {
        let mut rig = Rig::new();
        let mut voice = [0x55; 300];
        (voice[0], voice[1]) = (0x90, 0x78);
        for _ in 0..200 {
            rig.server.send(&voice).unwrap();
        }
        rig.report(SSRC, 70);
        assert_eq!(rig.look(0), None);
        assert!(rig.delivery.repeat.is_some());
    }

    #[test]
    fn a_little_loss_is_made_up_for_with_one_copy() {
        let mut rig = Rig::new();
        rig.report(SSRC, 4);
        rig.look(0);
        assert_eq!(rig.arrive(&[b"a", b"b"]), [b"a", b"b"]);
        rig.report(SSRC, 10);
        rig.look(1);
        let arrived = rig.arrive(&[b"c", b"d", b"e"]);
        assert_eq!(arrived, [b"c", b"d", b"c", b"e", b"d"]);
    }

    #[test]
    fn losses_that_return_are_made_up_for_longer() {
        let mut rig = Rig::new();
        for (at, hold) in [(0, 30), (31, 60), (92, 120), (213, 240), (454, 240)] {
            rig.report(SSRC, 70);
            rig.look(at);
            assert_eq!(rig.delivery.hold.as_secs(), hold);
            rig.look(at + hold - 1);
            assert!(rig.delivery.repeat.is_some());
            rig.look(at + hold);
            assert!(rig.delivery.repeat.is_none());
        }
        rig.report(SSRC, 70);
        rig.look(5_000);
        assert_eq!(rig.delivery.hold, HOLD);
    }

    #[test]
    fn what_was_lost_is_told_once_for_ten_seconds() {
        let mut rig = Rig::new();
        for (at, lost) in [(1, 64), (6, 64), (10, 0), (11, 0)] {
            assert_eq!(rig.look(at - 1), None);
            rig.report(SSRC, lost);
            let told = rig.look(at);
            let expected = DeliveryData {
                lost: 0.125,
                repeating: true,
            };
            assert_eq!(told, (at == 11).then_some(expected));
        }
        rig.report(SSRC, 0);
        assert_eq!(rig.look(40), None, "nothing was lost");
    }

    #[test]
    fn what_is_not_a_report_on_this_stream_is_ignored() {
        let mut rig = Rig::new();
        rig.report(SSRC + 1, 255);
        rig.look(0);
        let packets: [&[u8]; 4] = [b"", b"\x81", &[0x81, 201, 0, 7, 0, 0, 0, 9], &[0xff; 1400]];
        for (at, packet) in (1..).zip(packets) {
            rig.server.send(packet).unwrap();
            assert_eq!(rig.look(at), None);
        }
        // Not from the voice server: the key is another.
        let key = std::mem::replace(
            &mut rig.cipher,
            CryptoMode::Aes256Gcm.cipher_from_key(&[8; 32]).unwrap(),
        );
        rig.report(SSRC, 255);
        rig.cipher = key;
        rig.look(9);
        assert!(rig.delivery.repeat.is_none() && rig.delivery.window.is_none());
    }
}
