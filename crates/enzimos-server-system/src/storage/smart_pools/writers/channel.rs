//! One authenticated Samba VFS invocation. No path, UID or operation
//! from another session is accepted on an already admitted connection.
use super::super::{Result, require, unavailable};
use super::request::Request;
use std::io::{BufRead, BufReader, Read, Write};

use std::os::unix::fs::MetadataExt;
use std::os::unix::net::UnixStream;
use std::time::{Duration, Instant};

pub struct Channel {
    stream: UnixStream,
    request: Request,
    since: Instant,
}

/// Long enough for a sleeping disk to start. Samba gives up after 45 seconds,
/// and the last try needs some of them.
const PATIENCE: Duration = Duration::from_secs(35);
/// Another wait for the lock takes up to 20 seconds.
const BUSY_PATIENCE: Duration = Duration::from_secs(22);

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
    pub(super) fn frame(mut stream: UnixStream) -> Result<Self> {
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
        Ok(Self {
            stream,
            request,
            since: Instant::now(),
        })
    }
    pub fn request(&self) -> &Request {
        &self.request
    }
    /// Whether a request refused by this error should be tried again. A disk
    /// that has not answered yet proves nothing.
    pub(super) fn wait_for_disk(&self, e: &crate::operation::Refusal) -> bool {
        let limit = if super::super::parity::pending(e) {
            PATIENCE
        } else if e.1 == super::super::BUSY {
            BUSY_PATIENCE
        } else {
            return false;
        };
        self.since.elapsed() < limit
    }
    /// Samba is about to give up, or has. A permit it never reads would look
    /// like a failed write and close the folder for everyone.
    pub(super) fn too_late(&self) -> bool {
        self.since.elapsed() > Duration::from_secs(40)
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
    pub(super) fn stream(&self) -> Result<UnixStream> {
        self.stream.try_clone().map_err(unavailable)
    }
    /// Admit a connection that stays open, with its shared pages.
    pub(super) fn hand_over(&self, pages: &[std::os::fd::BorrowedFd<'_>]) -> Result<()> {
        use rustix::net::{SendAncillaryBuffer, SendAncillaryMessage, SendFlags, sendmsg};
        let mut space = [std::mem::MaybeUninit::uninit(); rustix::cmsg_space!(ScmRights(2))];
        let mut rights = SendAncillaryBuffer::new(&mut space);
        require(
            rights.push(SendAncillaryMessage::ScmRights(pages)),
            "too many shared pages",
        )?;
        let sent = sendmsg(
            &self.stream,
            &[std::io::IoSlice::new(b"A")],
            &mut rights,
            SendFlags::NOSIGNAL,
        )
        .map_err(unavailable)?;
        require(sent == 1, "Samba did not take its permit")
    }
    pub(super) fn permit(mut self) -> Result<Flight> {
        self.stream.set_nonblocking(true).map_err(unavailable)?;
        self.stream.write_all(b"A").map_err(unavailable)?;
        Ok(Flight(self.stream))
    }
}
pub(super) struct Flight(UnixStream);
impl Flight {
    /// Nothing if Samba went away before it read the permit.
    pub(super) fn wait(mut self) -> Result<Option<Completion>> {
        self.0.set_nonblocking(false).map_err(unavailable)?;
        self.0
            .set_read_timeout(Some(Duration::from_secs(40)))
            .map_err(unavailable)?;
        let mut message = [0u8; 5];
        match self.0.read_exact(&mut message) {
            // The kernel says so when something unread is thrown away.
            Err(e) if e.kind() == std::io::ErrorKind::ConnectionReset => return Ok(None),
            done => done.map_err(unavailable)?,
        }
        require(&message == b"DONE\n", "missing Samba completion")?;
        self.0.set_nonblocking(true).map_err(unavailable)?;
        Ok(Some(Completion(self.0)))
    }
}
pub enum Refusal {
    Busy,
    Full,
    Denied,
}
pub struct Completion(UnixStream);
impl Completion {
    /// Release only the VFS callback. Network delivery belongs to Samba. What
    /// was written is safe, even if nobody waits to hear it.
    pub fn complete(mut self) {
        let _ = self.0.write_all(b"V");
    }
}

/// A concurrent loss can occur between permit and DONE. Hold a pidfd
/// until the actual syscall returns, even if the VFS socket goes away.
pub(super) struct Worker(pub(super) std::os::fd::OwnedFd);

impl Worker {
    pub(super) fn terminate(&self) -> Result<()> {
        require(self.kill(3)?, "Samba worker still executing")
    }
    /// Whether it is gone. A disk can keep it for longer.
    pub(super) fn end(&self) -> Result<bool> {
        self.kill(0)
    }
    fn kill(&self, seconds: i64) -> Result<bool> {
        use rustix::{
            event::{PollFd, PollFlags, Timespec, poll},
            process::{Signal, pidfd_send_signal},
        };
        match pidfd_send_signal(&self.0, Signal::KILL) {
            Ok(()) | Err(rustix::io::Errno::SRCH) => {}
            Err(e) => return Err(unavailable(e)),
        }
        let mut fds = [PollFd::new(&self.0, PollFlags::IN)];
        poll(
            &mut fds,
            Some(&Timespec {
                tv_sec: seconds,
                tv_nsec: 0,
            }),
        )
        .map_err(unavailable)?;
        Ok(fds[0].revents().contains(PollFlags::IN))
    }
}

impl Channel {
    pub(super) fn worker(&self) -> Result<Worker> {
        let peer = rustix::net::sockopt::socket_peercred(&self.stream).map_err(unavailable)?;
        let fd = rustix::process::pidfd_open(peer.pid, rustix::process::PidfdFlags::empty())
            .map_err(unavailable)?;
        trusted(&self.stream)?;
        #[cfg(all(feature = "m0-guest", debug_assertions, not(test)))]
        if super::super::readiness::qualification_guest()
            && std::fs::remove_file("/root/spf/stall-worker").is_ok()
        {
            rustix::process::pidfd_send_signal(&fd, rustix::process::Signal::STOP)
                .map_err(unavailable)?;
            std::fs::write(
                "/root/spf/out/stalled",
                peer.pid.as_raw_nonzero().to_string(),
            )
            .map_err(unavailable)?;
        }
        Ok(Worker(fd))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const FRAME: &[u8] =
        b"SP1 0123456789abcdef0123456789abcdef 11 20000 S-1-5-21-3-4-5-6 3 2 8388608\n";
    #[test]
    fn vfs_release_requires_completion() {
        for (read, done) in [(true, true), (true, false), (false, false)] {
            let (mut client, server) = UnixStream::pair().unwrap();
            assert!(trusted(&server).is_err());
            let worker = std::thread::spawn(move || {
                client.write_all(FRAME).unwrap();
                let mut b = [0; 1];
                if !read {
                    let client = rustix::event::PollFd::new(&client, rustix::event::PollFlags::IN);
                    rustix::event::poll(&mut [client], None).unwrap();
                    return;
                }
                client.read_exact(&mut b).unwrap();
                assert_eq!(&b, b"A");
                if done {
                    client.write_all(b"DONE\n").unwrap();
                    client.read_exact(&mut b).unwrap();
                    assert_eq!(&b, b"V");
                }
            });
            let flight = Channel::frame(server).unwrap().permit().unwrap();
            match flight.wait() {
                Ok(Some(completion)) if done => completion.complete(),
                Ok(None) => assert!(!read),
                other => assert!(other.is_err() && read && !done),
            }
            worker.join().unwrap();
        }
    }
}
