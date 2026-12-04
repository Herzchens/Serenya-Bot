//! MPEG-TS to elementary audio stream (ADTS AAC or MP3).

use crate::error::AudioError;

const PACKET: usize = 188;

/// PAT/PMT state carried across segments.
#[derive(Debug, Default)]
pub(crate) struct TsDemuxer {
    pmt_pid: Option<u16>,
    audio_pid: Option<u16>,
    /// Inside a PES packet of the audio PID.
    in_pes: bool,
}

pub(crate) fn is_transport_stream(data: &[u8]) -> bool {
    data.len() >= PACKET && data[0] == 0x47 && (data.len() < 2 * PACKET || data[PACKET] == 0x47)
}

/// Returns the table section of a PSI packet payload, without the CRC.
fn section(payload: &[u8]) -> Option<&[u8]> {
    let start = 1 + usize::from(*payload.first()?);
    let table = payload.get(start..)?;
    let len = (usize::from(*table.get(1)? & 0x0f) << 8) | usize::from(*table.get(2)?);
    table.get(..(3 + len).checked_sub(4)?)
}

fn pid(high: u8, low: u8) -> u16 {
    (u16::from(high & 0x1f) << 8) | u16::from(low)
}

impl TsDemuxer {
    /// Appends the audio elementary stream found in `data` to `out`.
    pub fn demux(&mut self, data: &[u8], out: &mut Vec<u8>) -> Result<(), AudioError> {
        for packet in data.as_chunks::<PACKET>().0 {
            if packet[0] != 0x47 {
                return Err(AudioError::Decode("lost MPEG-TS synchronisation".into()));
            }
            if packet[3] & 0xc0 != 0 {
                return Err(AudioError::Unsupported("scrambled MPEG-TS".into()));
            }
            let start = packet[1] & 0x40 != 0;
            let id = pid(packet[1], packet[2]);
            if packet[3] & 0x10 == 0 {
                continue;
            }
            let mut offset = 4;
            if packet[3] & 0x20 != 0 {
                offset += 1 + usize::from(packet[4]);
            }
            let Some(payload) = packet.get(offset..) else {
                continue;
            };
            if id == 0 && start {
                self.read_pat(payload);
            } else if Some(id) == self.pmt_pid && start {
                self.read_pmt(payload)?;
            } else if Some(id) == self.audio_pid {
                if start {
                    // PES: 00 00 01 id len len flags flags header_len
                    self.in_pes = payload.len() > 9 && payload[..3] == [0, 0, 1];
                    if self.in_pes
                        && let Some(body) = payload.get(9 + usize::from(payload[8])..)
                    {
                        out.extend_from_slice(body);
                    }
                } else if self.in_pes {
                    out.extend_from_slice(payload);
                }
            }
        }
        Ok(())
    }

    fn read_pat(&mut self, payload: &[u8]) {
        let Some(table) = section(payload) else {
            return;
        };
        for entry in table.get(8..).unwrap_or_default().as_chunks::<4>().0 {
            if entry[0] != 0 || entry[1] != 0 {
                self.pmt_pid = Some(pid(entry[2], entry[3]));
                return;
            }
        }
    }

    fn read_pmt(&mut self, payload: &[u8]) -> Result<(), AudioError> {
        let Some(table) = section(payload) else {
            return Ok(());
        };
        if table.len() < 12 {
            return Ok(());
        }
        let info = (usize::from(table[10] & 0x0f) << 8) | usize::from(table[11]);
        let mut rest = table.get(12 + info..).unwrap_or_default();
        let mut other = None;
        while rest.len() >= 5 {
            let kind = rest[0];
            // 0x0f: AAC in ADTS; 0x03/0x04: MPEG audio.
            if matches!(kind, 0x0f | 0x03 | 0x04) {
                self.audio_pid = Some(pid(rest[1], rest[2]));
                return Ok(());
            }
            if matches!(kind, 0x11 | 0x81 | 0x87 | 0xc1 | 0xcf) {
                other = Some(kind);
            }
            let len = (usize::from(rest[3] & 0x0f) << 8) | usize::from(rest[4]);
            rest = rest.get(5 + len..).unwrap_or_default();
        }
        match other {
            Some(kind) => Err(AudioError::Unsupported(format!(
                "MPEG-TS audio stream type 0x{kind:02x}"
            ))),
            None => Err(AudioError::Unsupported(
                "MPEG-TS has no supported audio stream".into(),
            )),
        }
    }
}

/// Removes leading ID3v2 tags (timestamps in packed-audio segments).
pub(crate) fn strip_id3(mut data: &[u8]) -> &[u8] {
    while data.len() >= 10 && &data[..3] == b"ID3" {
        let size = data[6..10]
            .iter()
            .fold(0usize, |acc, b| (acc << 7) | usize::from(b & 0x7f));
        let footer = if data[5] & 0x10 != 0 { 10 } else { 0 };
        data = data.get(10 + size + footer..).unwrap_or_default();
    }
    data
}
