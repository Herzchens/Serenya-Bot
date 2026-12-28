//! A limit for what the system holds of a response that is read slowly.

use std::io::{self, IoSlice};
use std::pin::Pin;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::task::{Context, Poll};

use hyper::rt::{Read, ReadBufCursor, Write};
use hyper_util::client::legacy::connect::{Connected, Connection};
use tokio::net::TcpStream;

/// How much of a response the system may hold before it is read.
///
/// Found in the [extensions](crate::Response::extensions) of a response that has
/// its connection to itself, which is not so with HTTP/2. Missing as well with
/// `native-tls` and with HTTPS through a proxy. A server that sends faster than
/// the response is read fills the buffer of the system, which grows to several
/// MiB for each connection.
#[derive(Clone, Debug, Default)]
pub struct ReceiveBuffer(Arc<AtomicUsize>);

impl ReceiveBuffer {
    /// Limits the buffer to `bytes`, of which the system may make more. Takes
    /// effect the next time something is read, and does not drop what is there.
    ///
    /// This is for good: the buffer does not grow any more, also for the next
    /// response on that connection, which a far server then sends slower.
    pub fn limit(&self, bytes: usize) {
        self.0.store(bytes, Ordering::Relaxed);
    }

    /// The limit, or 0 if there is none.
    pub fn limited(&self) -> usize {
        self.0.load(Ordering::Relaxed)
    }
}

/// A connection for one response at a time, whose [`ReceiveBuffer`] can be set.
pub(crate) struct Limited<T> {
    io: T,
    tcp: fn(&T) -> &TcpStream,
    buffer: ReceiveBuffer,
    applied: usize,
}

impl<T> Limited<T> {
    pub(crate) fn new(io: T, tcp: fn(&T) -> &TcpStream) -> Self {
        Self {
            io,
            tcp,
            buffer: ReceiveBuffer::default(),
            applied: 0,
        }
    }
}

impl<T: Read + Unpin> Read for Limited<T> {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: ReadBufCursor<'_>,
    ) -> Poll<io::Result<()>> {
        let wanted = self.buffer.limited();
        if wanted != self.applied {
            self.applied = wanted;
            let socket = socket2::SockRef::from((self.tcp)(&self.io));
            if let Err(error) = socket.set_recv_buffer_size(wanted) {
                log::debug!("cannot limit the receive buffer: {error}");
            }
        }
        Pin::new(&mut self.io).poll_read(cx, buf)
    }
}

impl<T: Write + Unpin> Write for Limited<T> {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        Pin::new(&mut self.io).poll_write(cx, buf)
    }

    fn poll_write_vectored(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        bufs: &[IoSlice<'_>],
    ) -> Poll<io::Result<usize>> {
        Pin::new(&mut self.io).poll_write_vectored(cx, bufs)
    }

    fn is_write_vectored(&self) -> bool {
        self.io.is_write_vectored()
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.io).poll_flush(cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.io).poll_shutdown(cx)
    }
}

impl<T: Connection> Connection for Limited<T> {
    fn connected(&self) -> Connected {
        self.io.connected().extra(self.buffer.clone())
    }
}

impl<T: crate::connect::TlsInfoFactory> crate::connect::TlsInfoFactory for Limited<T> {
    fn tls_info(&self) -> Option<crate::tls::TlsInfo> {
        self.io.tls_info()
    }
}
