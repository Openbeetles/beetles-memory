use std::io::{self, Read, Write};
use std::net::{Shutdown, SocketAddr, TcpListener, TcpStream};
use std::time::{Duration, Instant};

/// A TCP stream inseparably bound to peer identity returned by `TcpListener::accept`.
///
/// There is intentionally no constructor from `TcpStream` or `SocketAddr`: production
/// transports must obtain this value from the listener that accepted the connection.
#[derive(Debug)]
pub struct EntryAcceptedTcpStream {
    stream: TcpStream,
    peer_addr: SocketAddr,
    read_deadline: Option<Instant>,
    header_read_timeout: Option<Duration>,
}

impl EntryAcceptedTcpStream {
    pub fn accept(listener: &TcpListener) -> io::Result<Self> {
        let (stream, accepted_peer_addr) = listener.accept()?;
        let observed_peer_addr = stream.peer_addr()?;
        if observed_peer_addr != accepted_peer_addr {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "accepted TCP peer identity changed before authority binding",
            ));
        }
        Ok(Self {
            stream,
            peer_addr: accepted_peer_addr,
            read_deadline: None,
            header_read_timeout: None,
        })
    }

    pub fn local_addr(&self) -> io::Result<SocketAddr> {
        self.stream.local_addr()
    }

    pub fn read_timeout(&self) -> io::Result<Option<Duration>> {
        self.stream.read_timeout()
    }

    pub fn set_read_timeout(&self, timeout: Option<Duration>) -> io::Result<()> {
        self.stream.set_read_timeout(timeout)
    }

    pub fn set_read_deadline(&mut self, deadline: Option<Instant>) {
        self.read_deadline = deadline;
    }

    pub const fn read_deadline(&self) -> Option<Instant> {
        self.read_deadline
    }

    pub fn set_header_read_timeout(&mut self, timeout: Option<Duration>) {
        self.header_read_timeout = timeout;
    }

    pub const fn header_read_timeout(&self) -> Option<Duration> {
        self.header_read_timeout
    }

    pub fn set_write_timeout(&self, timeout: Option<Duration>) -> io::Result<()> {
        self.stream.set_write_timeout(timeout)
    }

    pub fn try_clone_transport(&self) -> io::Result<TcpStream> {
        self.stream.try_clone()
    }

    pub fn shutdown(&self, how: Shutdown) -> io::Result<()> {
        self.stream.shutdown(how)
    }

    /// Discards only bytes already queued by the kernel without waiting for a
    /// peer, bounded to a fixed cap so a streaming peer cannot pin a worker.
    /// HTTP ingress uses this after writing an early auth rejection so a close
    /// does not turn the response into a reset because of unread input.
    pub fn discard_currently_buffered_input(&mut self) -> io::Result<()> {
        const MAX_DISCARD_BYTES: usize = 64 * 1024;
        self.stream.set_nonblocking(true)?;
        let result = (|| {
            let mut buffer = [0_u8; 8192];
            let mut discarded = 0_usize;
            while discarded < MAX_DISCARD_BYTES {
                let to_read = buffer.len().min(MAX_DISCARD_BYTES - discarded);
                match self.stream.read(&mut buffer[..to_read]) {
                    Ok(0) => return Ok(()),
                    Ok(read) => discarded += read,
                    Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                    Err(error) if error.kind() == io::ErrorKind::WouldBlock => return Ok(()),
                    Err(error) => return Err(error),
                }
            }
            Ok(())
        })();
        let restore = self.stream.set_nonblocking(false);
        result.and(restore)
    }

    pub(crate) fn peek(&self, buffer: &mut [u8]) -> io::Result<usize> {
        self.stream.peek(buffer)
    }

    pub(crate) const fn peer_addr(&self) -> SocketAddr {
        self.peer_addr
    }
}

impl Read for EntryAcceptedTcpStream {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        self.stream.read(buffer)
    }
}

impl Write for EntryAcceptedTcpStream {
    fn write(&mut self, buffer: &[u8]) -> io::Result<usize> {
        self.stream.write(buffer)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.stream.flush()
    }
}
