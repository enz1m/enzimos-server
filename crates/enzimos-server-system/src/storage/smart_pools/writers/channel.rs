//! One authenticated smbd dispatch and response. No path, UID or operation
//! from another session is accepted on an already admitted connection.
use super::super::{Result, require, unavailable};
use super::request::Request;
use std::io::{BufRead, BufReader, Read, Write};

use std::os::unix::fs::MetadataExt;
use std::os::unix::net::UnixStream;
use std::time::Duration;

pub struct Channel {
    stream: UnixStream,
    request: Request,
}

fn trusted(stream: &UnixStream) -> Result<()> {
    let peer = rustix::net::sockopt::socket_peercred(stream).map_err(unavailable)?;
    require(
        peer.uid.is_root() && peer.pid.as_raw_nonzero().get() > 1,
        "not a privileged Samba peer",
    )?;
    let actual = std::fs::metadata(format!("/proc/{}/exe", peer.pid.as_raw_nonzero()))
        .map_err(unavailable)?;
    let server = std::fs::metadata("/usr/bin/smbd").map_err(unavailable)?;
    require(
        server.uid() == 0
            && server.mode() & 0o022 == 0
            && server.is_file()
            && server.dev() == actual.dev()
            && server.ino() == actual.ino(),
        "wrong Samba executable",
    )
}

impl Channel {
    pub fn accept(stream: UnixStream) -> Result<Self> {
        trusted(&stream)?;
        Self::frame(stream)
    }
    fn frame(mut stream: UnixStream) -> Result<Self> {
        stream
            .set_read_timeout(Some(Duration::from_secs(3)))
            .map_err(unavailable)?;
        stream
            .set_write_timeout(Some(Duration::from_secs(3)))
            .map_err(unavailable)?;
        let mut line = String::new();
        let mut reader = BufReader::new((&mut stream).take(384));
        reader.read_line(&mut line).map_err(unavailable)?;
        require(reader.buffer().is_empty(), "premature completion")?;
        let request = Request::parse(&line)?;
        Ok(Self { stream, request })
    }
    pub fn request(&self) -> &Request {
        &self.request
    }
    pub fn refuse(mut self, reason: Refusal) -> Result<()> {
        self.stream
            .write_all(match reason {
                Refusal::Full => b"F",
                Refusal::Busy => b"B",
                Refusal::Denied => b"D",
            })
            .map_err(unavailable)
    }
    pub(super) fn permit(mut self) -> Result<Flight> {
        self.stream.set_nonblocking(true).map_err(unavailable)?;
        self.stream.write_all(b"A").map_err(unavailable)?;
        Ok(Flight(self.stream))
    }
}
pub(super) struct Flight(UnixStream);
impl Flight {
    pub(super) fn wait(mut self) -> Result<Completion> {
        self.0.set_nonblocking(false).map_err(unavailable)?;
        self.0
            .set_read_timeout(Some(Duration::from_secs(40)))
            .map_err(unavailable)?;
        let mut message = [0u8; 5];
        self.0.read_exact(&mut message).map_err(unavailable)?;
        require(&message == b"DONE\n", "missing Samba completion")?;
        self.0.set_nonblocking(true).map_err(unavailable)?;
        Ok(Completion(self.0))
    }
}
pub enum Refusal {
    Busy,
    Full,
    Denied,
}
pub struct Completion(UnixStream);
pub struct Handoff(UnixStream);
impl Completion {
    /// The only socket operation allowed under the short loss interlock.
    pub fn queue(mut self) -> Result<Handoff> {
        self.0.write_all(b"Q").map_err(unavailable)?;
        Ok(Handoff(self.0))
    }
}
impl Handoff {
    /// The caller still owns Store. Do not release it to revocation until
    /// the authenticated worker confirms the response entered its queue.
    pub fn confirm(mut self) -> Result<()> {
        self.0.set_nonblocking(false).map_err(unavailable)?;
        self.0
            .set_read_timeout(Some(Duration::from_secs(3)))
            .map_err(unavailable)?;
        let mut ack = [0u8; 1];
        self.0.read_exact(&mut ack).map_err(unavailable)?;
        require(ack == *b"K", "missing Samba queue handoff")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const FRAME: &[u8] =
        b"SP1 0123456789abcdef0123456789abcdef 11 20000 S-1-5-21-3-4-5-6 3 2 8388608\n";
    #[test]
    fn completion_requires_a_separate_queue_receipt() {
        for ack in [true, false] {
            let (mut client, server) = UnixStream::pair().unwrap();
            assert!(trusted(&server).is_err());
            let worker = std::thread::spawn(move || {
                client.write_all(FRAME).unwrap();
                let mut b = [0; 1];
                client.read_exact(&mut b).unwrap();
                assert_eq!(&b, b"A");
                client.write_all(b"DONE\n").unwrap();
                client.read_exact(&mut b).unwrap();
                assert_eq!(&b, b"Q");
                if ack {
                    client.write_all(b"K").unwrap();
                }
            });
            let receipt = Channel::frame(server)
                .unwrap()
                .permit()
                .unwrap()
                .wait()
                .unwrap()
                .queue()
                .unwrap();
            assert_eq!(receipt.confirm().is_ok(), ack);
            worker.join().unwrap();
        }
    }
}
