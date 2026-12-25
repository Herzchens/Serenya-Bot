use crate::{
    error::JsonError,
    model::{deserialize_binary_event, Event, Numbered},
};

use bytes::Bytes;
use futures::{SinkExt, StreamExt, TryStreamExt};
use serenity_voice_model::{serialize_binary_event, BinaryError};
use std::sync::{
    atomic::{AtomicI64, Ordering},
    Arc,
};
use tokio::{
    net::TcpStream,
    time::{timeout, Duration},
};
#[cfg(feature = "tungstenite")]
use tokio_tungstenite::{
    tungstenite::{
        error::Error as TungsteniteError,
        protocol::{CloseFrame, WebSocketConfig as Config},
        Message,
    },
    MaybeTlsStream,
    WebSocketStream,
};
#[cfg(feature = "tws")]
use tokio_websockets::{
    CloseCode,
    Error as TwsError,
    Limits,
    MaybeTlsStream,
    Message,
    WebSocketStream,
};
use tracing::{debug, instrument};
use url::Url;

/// Read buffer of the voice gateway. tungstenite keeps 128 KiB per socket for
/// the life of the call and zeroes it on every read, while voice messages are a
/// few hundred bytes; a larger frame, such as a DAVE commit, still reserves its
/// whole length.
#[cfg(feature = "tungstenite")]
const VOICE_WS_READ_BUFFER: usize = 1024;

/// Number of the last numbered message of a voice session. It outlives a
/// connection: a resume names it, and the server sends again what came after.
#[derive(Clone, Debug)]
pub(crate) struct LastSeq(Arc<AtomicI64>);

impl LastSeq {
    pub(crate) fn none() -> Self {
        Self(Arc::new(AtomicI64::new(-1)))
    }

    pub(crate) fn get(&self) -> i64 {
        self.0.load(Ordering::Relaxed)
    }

    /// Notes the number of what was read, understood or not.
    fn note<E>(&self, read: Numbered<E>) -> std::result::Result<Event, E> {
        if let Some(seq) = read.seq {
            self.0.store(seq, Ordering::Relaxed);
        }
        read.event
    }
}

pub struct WsStream {
    socket: WebSocketStream<MaybeTlsStream<TcpStream>>,
    last_seq: LastSeq,
}

impl WsStream {
    #[instrument]
    pub(crate) async fn connect(url: Url, last_seq: LastSeq) -> Result<Self> {
        #[cfg(feature = "tungstenite")]
        let (stream, _) = tokio_tungstenite::connect_async_with_config::<Url>(
            url,
            Some(
                Config::default()
                    .max_message_size(None)
                    .max_frame_size(None)
                    .read_buffer_size(VOICE_WS_READ_BUFFER),
            ),
            true,
        )
        .await?;
        #[cfg(feature = "tws")]
        let (stream, _) = tokio_websockets::ClientBuilder::new()
            .limits(Limits::unlimited())
            .uri(url.as_str())
            .unwrap() // Any valid URL is a valid URI.
            .connect()
            .await?;

        Ok(Self {
            socket: stream,
            last_seq,
        })
    }

    /// Number of the last numbered message, or -1 if there was none.
    pub(crate) fn last_seq(&self) -> i64 {
        self.last_seq.get()
    }

    pub(crate) async fn recv_event(&mut self) -> Result<Option<Event>> {
        const TIMEOUT: Duration = Duration::from_millis(500);

        let ws_message = match timeout(TIMEOUT, self.socket.next()).await {
            Ok(Some(Ok(v))) => Some(v),
            Ok(Some(Err(e))) => return Err(e.into()),
            Ok(None) => return Err(Error::WsClosed(None)),
            Err(_) => None,
        };

        convert_ws_message(ws_message, &self.last_seq)
    }

    pub(crate) async fn recv_event_no_timeout(&mut self) -> Result<Option<Event>> {
        // A stream that has ended answers at once, so that a caller who took it
        // for "nothing yet" would never sleep again.
        let message = self.socket.try_next().await?.ok_or(Error::WsClosed(None))?;
        convert_ws_message(Some(message), &self.last_seq)
    }

    pub(crate) async fn send_json(&mut self, value: &Event) -> Result<()> {
        let res = crate::json::to_string(value);
        let res = res.map(Message::text);
        Ok(res.map_err(Error::from).map(|m| self.socket.send(m))?.await?)
    }

    pub(crate) async fn send_binary(&mut self, value: &Event) -> Result<()> {
        let res = serialize_binary_event(value);
        let res = res.map(Message::binary);

        Ok(res.map_err(Error::from).map(|m| self.socket.send(m))?.await?)
    }
}

pub type Result<T> = std::result::Result<T, Error>;

#[derive(Debug)]
pub enum Error {
    Json(JsonError),

    /// The discord voice gateway does not support or offer zlib compression.
    /// As a result, only text messages are expected.
    UnexpectedBinaryMessage(Bytes),

    #[cfg(feature = "tungstenite")]
    Ws(Box<TungsteniteError>),
    #[cfg(feature = "tws")]
    Ws(TwsError),

    #[cfg(feature = "tungstenite")]
    WsClosed(Option<CloseFrame>),
    #[cfg(feature = "tws")]
    WsClosed(Option<CloseCode>),

    Binary(BinaryError),
}

impl From<JsonError> for Error {
    fn from(e: JsonError) -> Error {
        Error::Json(e)
    }
}

#[cfg(feature = "tungstenite")]
impl From<TungsteniteError> for Error {
    fn from(e: TungsteniteError) -> Error {
        Error::Ws(Box::new(e))
    }
}

#[cfg(feature = "tws")]
impl From<TwsError> for Error {
    fn from(e: TwsError) -> Self {
        Error::Ws(e)
    }
}

impl From<BinaryError> for Error {
    fn from(value: BinaryError) -> Self {
        Error::Binary(value)
    }
}

#[inline]
pub(crate) fn convert_ws_message(
    message: Option<Message>,
    last_seq: &LastSeq,
) -> Result<Option<Event>> {
    #[cfg(feature = "tungstenite")]
    match message {
        Some(Message::Text(ref payload)) =>
            return Ok(Numbered::from_json(payload)
                .and_then(|read| last_seq.note(read))
                .map_err(|e| {
                    debug!("Unexpected JSON: {e}. Payload: {payload}");
                    e
                })
                .ok()),
        Some(Message::Binary(bytes)) => {
            return Ok(deserialize_binary_event(&bytes)
                .and_then(|read| last_seq.note(read))
                .map_err(|e| {
                    debug!("Unexpected binary: {e}");
                    e
                })
                .ok());
        },
        Some(Message::Close(frame)) => return Err(Error::WsClosed(frame)),
        // Ping/Pong message behaviour is internally handled by tungstenite.
        _ => return Ok(None),
    };

    #[cfg(feature = "tws")]
    match message {
        Some(ref message) if message.is_text() => {
            if let Some(text) = message.as_text() {
                Ok(Numbered::from_json(text)
                    .and_then(|read| last_seq.note(read))
                    .map_err(|e| {
                        debug!("Unexpected JSON: {e}. Payload: {text}");
                        e
                    })
                    .ok())
            } else {
                Ok(None)
            }
        },
        Some(message) if message.is_binary() => {
            Ok(deserialize_binary_event(&message.into_payload())
                .and_then(|read| last_seq.note(read))
                .map_err(|e| {
                    debug!("Unexpected binary: {e}");
                    e
                })
                .ok())
        },
        Some(message) if message.is_close() => {
            Err(Error::WsClosed(message.as_close().map(|(c, _)| c)))
        },
        // ping/pong; will also be internally handled by tokio-websockets.
        _ => Ok(None),
    }
}

#[cfg(all(test, feature = "tungstenite"))]
mod tests {
    use super::*;
    use tokio::net::TcpListener;

    #[test]
    fn strange_binary_messages_are_refused() {
        let mut state = 1_u64;
        let mut below = |sides: usize| {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            (state >> 11) as usize % sides
        };
        for _ in 0..200_000 {
            let mut bytes: Vec<u8> = (0..below(40)).map(|_| below(256) as u8).collect();
            // The opcode, of those that are sent in binary.
            if let Some(opcode) = bytes.get_mut(2) {
                *opcode = 24 + below(8) as u8;
            }
            let _ = deserialize_binary_event(&bytes);
        }
    }

    #[test]
    fn a_message_larger_than_the_read_buffer_arrives_whole() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        runtime.block_on(async {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let address = listener.local_addr().unwrap();
            let large: Vec<u8> = (0..20 * VOICE_WS_READ_BUFFER).map(|i| i as u8).collect();
            let sent = large.clone();
            let server = tokio::spawn(async move {
                let (socket, _) = listener.accept().await.unwrap();
                let mut ws = tokio_tungstenite::accept_async(socket).await.unwrap();
                ws.send(Message::binary(sent)).await.unwrap();
                ws.send(Message::text("{}")).await.unwrap();
                ws
            });
            let url = Url::parse(&format!("ws://{address}")).unwrap();
            let mut client = WsStream::connect(url, LastSeq::none()).await.unwrap();
            let first = client.socket.next().await.unwrap().unwrap();
            assert_eq!(first.into_data().as_ref(), large.as_slice());
            let second = client.socket.next().await.unwrap().unwrap();
            assert_eq!(second.into_text().unwrap().as_str(), "{}");
            drop(server.await.unwrap());
        });
    }

    /// Closes a connection from the server's side and returns what each of the
    /// client's two ways to read makes of it.
    async fn after_close(frame: Option<CloseFrame>) -> [Result<Option<Event>>; 2] {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = Url::parse(&format!("ws://{}", listener.local_addr().unwrap())).unwrap();
        tokio::spawn(async move {
            while let Ok((socket, _)) = listener.accept().await {
                let frame = frame.clone();
                tokio::spawn(async move {
                    let mut ws = tokio_tungstenite::accept_async(socket).await.unwrap();
                    ws.close(frame).await.unwrap();
                    while let Some(Ok(_)) = ws.next().await {}
                });
            }
        });
        let mut first = WsStream::connect(url.clone(), LastSeq::none()).await.unwrap();
        let mut second = WsStream::connect(url, LastSeq::none()).await.unwrap();
        [
            first.recv_event_no_timeout().await,
            second.recv_event().await,
        ]
    }

    #[tokio::test]
    async fn a_close_without_a_code_is_an_error() {
        // Anything else is read again at once, and a closed stream never waits.
        for read in after_close(None).await {
            assert!(matches!(read, Err(Error::WsClosed(None))), "{read:?}");
        }
    }

    #[tokio::test]
    async fn a_stream_that_has_ended_is_an_error() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = Url::parse(&format!("ws://{}", listener.local_addr().unwrap())).unwrap();
        tokio::spawn(async move {
            let (socket, _) = listener.accept().await.unwrap();
            let mut ws = tokio_tungstenite::accept_async(socket).await.unwrap();
            ws.close(None).await.unwrap();
            while let Some(Ok(_)) = ws.next().await {}
        });
        let mut client = WsStream::connect(url, LastSeq::none()).await.unwrap();
        while client.socket.next().await.is_some() {}
        for _ in 0..2 {
            assert!(client.recv_event_no_timeout().await.is_err());
            assert!(client.recv_event().await.is_err());
        }
    }

    #[tokio::test]
    async fn the_number_of_the_last_message_outlives_its_connection() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = Url::parse(&format!("ws://{}", listener.local_addr().unwrap())).unwrap();
        tokio::spawn(async move {
            let (socket, _) = listener.accept().await.unwrap();
            let mut ws = tokio_tungstenite::accept_async(socket).await.unwrap();
            for message in [
                Message::text(r#"{"op":6,"d":{"t":5}}"#),
                Message::text(r#"{"op":13,"d":{"user_id":"1"},"seq":7}"#),
                Message::text(r#"{"op":99,"d":{},"seq":8}"#),
                // The external sender of a DAVE group, number 9.
                Message::binary(vec![0, 9, 25, 1, 2]),
            ] {
                ws.send(message).await.unwrap();
            }
            while let Some(Ok(_)) = ws.next().await {}
        });

        let last_seq = LastSeq::none();
        let mut client = WsStream::connect(url, last_seq.clone()).await.unwrap();
        let answer = client.recv_event().await.unwrap();
        assert!(matches!(answer, Some(Event::HeartbeatAck(ack)) if ack.nonce == 5));
        assert_eq!(client.last_seq(), -1);
        let left = client.recv_event().await.unwrap();
        assert!(matches!(left, Some(Event::ClientDisconnect(_))), "{left:?}");
        assert_eq!(client.last_seq(), 7);
        assert!(client.recv_event().await.unwrap().is_none());
        assert_eq!(client.last_seq(), 8);
        let sender = client.recv_event().await.unwrap();
        assert!(
            matches!(&sender, Some(Event::DaveMlsExternalSender(s)) if s.external_sender == [1, 2]),
            "{sender:?}"
        );
        drop(client);
        assert_eq!(last_seq.get(), 9);
    }
}
