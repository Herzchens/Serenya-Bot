use symphonia_codec_aac::{AacDecoder, AdtsReader};
use symphonia_core::codecs::{CodecParameters, Decoder, DecoderOptions, CODEC_TYPE_AAC};
use symphonia_core::errors;
use symphonia_core::formats::{FormatOptions, FormatReader};
use symphonia_core::io::MediaSourceStream;

fn test_decode(data: Vec<u8>) -> symphonia_core::errors::Result<()> {
    let data = std::io::Cursor::new(data);

    let source = MediaSourceStream::new(Box::new(data), Default::default());

    let mut reader = AdtsReader::try_new(source, &FormatOptions::default())?;

    let mut decoder = AacDecoder::try_new(
        CodecParameters::new().for_codec(CODEC_TYPE_AAC),
        &DecoderOptions::default(),
    )?;

    loop {
        let packet = reader.next_packet()?;
        let _ = decoder.decode(&packet);
    }
}

#[test]
fn invalid_channels_aac() {
    let file = vec![
        0xff, 0xf1, 0xaf, 0xce, 0x02, 0x08, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0xff, 0xff, 0xfb,
        0xaf,
    ];

    let err = test_decode(file).unwrap_err();

    assert!(matches!(err, errors::Error::Unsupported(_)));
}

/// A frame without audio, whose second header byte is `id`.
fn empty_frame(id: u8) -> Vec<u8> {
    vec![0xff, id, 0x50, 0x80, 0x01, 0x3f, 0xfc, 0x00, 0x00]
}

#[test]
fn reads_mpeg_2_and_mpeg_4_frames() {
    for id in [0xf1, 0xf9] {
        let data = std::io::Cursor::new([empty_frame(id), empty_frame(id)].concat());
        let source = MediaSourceStream::new(Box::new(data), Default::default());
        let mut reader = AdtsReader::try_new(source, &FormatOptions::default()).unwrap();
        assert_eq!(reader.default_track().unwrap().codec_params.sample_rate, Some(44_100));
        for ts in [0, 1024] {
            let packet = reader.next_packet().unwrap();
            assert_eq!((packet.ts(), packet.buf().len()), (ts, 2), "{:x}", id);
        }
    }
}
