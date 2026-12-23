//! The only way out of a vendor program's room: passes connections on to a
//! fixed list of the vendor's names, and never into the server's own networks.
use rustix::event::{PollFd, PollFlags, Timespec, poll};
use rustix::net::sockopt::socket_peercred;
use std::collections::HashMap;
use std::io::{self, Read, Write};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, Shutdown, TcpStream, ToSocketAddrs};
use std::os::{fd::AsFd, unix::net::UnixListener, unix::net::UnixStream};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};
use std::{env, fs, process::exit, thread};

/// Without a connection for this long it ends. The socket starts it again.
const IDLE: Duration = Duration::from_secs(60);
/// For the request and the greeting together.
const PATIENCE: Duration = Duration::from_secs(10);
const LARGEST_HEAD: usize = 4096;
/// Connections open at once, in all and for one room's user, so that one room
/// can't keep the others from going out.
const MOST: usize = 128;
const MOST_PER_USER: usize = 32;

fn names(program: &str) -> &'static [&'static str] {
    match program {
        "codex" => &["api.openai.com", "auth.openai.com", "chatgpt.com"],
        "claude" => &[
            "api.anthropic.com",
            "claude.ai",
            "claude.com",
            "platform.claude.com",
        ],
        "antigravity" => &[
            "accounts.google.com",
            "cloudcode-pa.googleapis.com",
            "daily-cloudcode-pa.googleapis.com",
            "generativelanguage.googleapis.com",
            "oauth2.googleapis.com",
            "www.googleapis.com",
        ],
        _ => &[],
    }
}

/// Antigravity's greeting always has a field for an encrypted second one, filled
/// with a placeholder. Google's servers have no keys to open one. The others'
/// network does, and would go by the hidden name. Check this again with every new
/// version of Antigravity.
fn may_look_encrypted(program: &str) -> bool {
    program == "antigravity"
}

fn main() {
    let program = env::args().nth(1).unwrap_or_default();
    let (names, placeholder) = (names(&program), may_look_encrypted(&program));
    let Some(listener) = (!names.is_empty()).then(listener).flatten() else {
        eprintln!("Start this through its socket, with the name of a program");
        exit(2)
    };
    let open = Arc::new(Open::default());
    loop {
        let idle = Timespec::try_from(IDLE).ok();
        match poll(&mut [PollFd::new(&listener, PollFlags::IN)], idle.as_ref()) {
            Ok(0) if open.count() == 0 => return,
            Ok(1..) => {}
            _ => continue,
        }
        let Ok((near, _)) = listener.accept() else {
            continue;
        };
        // Beyond the limit the connection just closes.
        let user = socket_peercred(&near).map(|peer| peer.uid.as_raw());
        if let Some(place) = user.ok().and_then(|user| open.take(user)) {
            thread::spawn(move || {
                let _place = place;
                let _ = serve(near, names, placeholder);
            });
        }
    }
}

/// How many connections each user has open.
#[derive(Default)]
struct Open(Mutex<HashMap<u32, usize>>);

/// One open connection, counted until it is dropped.
struct Place(Arc<Open>, u32);

impl Open {
    fn count(&self) -> usize {
        let users = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        users.values().sum()
    }

    fn take(self: &Arc<Self>, user: u32) -> Option<Place> {
        let mut users = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        let all: usize = users.values().sum();
        let own = users.get(&user).copied().unwrap_or(0);
        if all >= MOST || own >= MOST_PER_USER {
            return None;
        }
        users.insert(user, own + 1);
        Some(Place(self.clone(), user))
    }
}

impl Drop for Place {
    fn drop(&mut self) {
        let mut users = self.0.0.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(own) = users.get_mut(&self.1) {
            *own -= 1;
            if *own == 0 {
                users.remove(&self.1);
            }
        }
    }
}

/// systemd passes the socket as standard input.
fn listener() -> Option<UnixListener> {
    let listener = UnixListener::from(io::stdin().as_fd().try_clone_to_owned().ok()?);
    listener.local_addr().is_ok().then_some(listener)
}

fn serve(mut near: UnixStream, names: &[&str], placeholder: bool) -> io::Result<()> {
    let mut asking = Asking {
        near: near.try_clone()?,
        until: Instant::now() + PATIENCE,
    };
    let head = head(&mut asking)?;
    let Some(name) = wanted(&head, names) else {
        // The name is the program's own text, so it is logged escaped and short.
        let line = head.lines().next().unwrap_or_default();
        eprintln!("Refused: {:?}", line.chars().take(120).collect::<String>());
        return near.write_all(b"HTTP/1.1 403 Forbidden\r\nContent-Length: 0\r\n\r\n");
    };
    // The address alone doesn't settle where this goes: large networks serve
    // many sites from the same ones and choose by the name in the greeting.
    near.write_all(b"HTTP/1.1 200 OK\r\n\r\n")?;
    let hello = hello(&mut asking)?;
    if greeted(&hello, placeholder) != Some(name.as_bytes()) {
        eprintln!("Refused: the connection to {name} doesn't greet {name}");
        return Ok(());
    }
    let Some(mut far) = connect(name) else {
        eprintln!("No connection to {name}");
        return Ok(());
    };
    far.write_all(&hello)?;
    near.set_read_timeout(None)?;
    let (mut from, mut to) = (near.try_clone()?, far.try_clone()?);
    let up = thread::spawn(move || {
        let _ = io::copy(&mut from, &mut to);
        let _ = to.shutdown(Shutdown::Write);
    });
    let (mut from, mut to) = (far, near);
    let _ = io::copy(&mut from, &mut to);
    let _ = to.shutdown(Shutdown::Write);
    let _ = up.join();
    Ok(())
}

/// Everything read before the connection goes through shares one time limit.
struct Asking {
    near: UnixStream,
    until: Instant,
}

impl Read for Asking {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        let left = self.until.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Err(io::ErrorKind::TimedOut.into());
        }
        self.near.set_read_timeout(Some(left))?;
        self.near.read(buffer)
    }
}

/// The first TLS record, which must hold the whole greeting.
fn hello(near: &mut impl Read) -> io::Result<Vec<u8>> {
    let mut record = vec![0; 5];
    near.read_exact(&mut record)?;
    let length = usize::from(u16::from_be_bytes([record[3], record[4]]));
    if record[..2] != [22, 3] || length > 1 << 14 {
        return Err(io::ErrorKind::InvalidData.into());
    }
    record.resize(5 + length, 0);
    near.read_exact(&mut record[5..])?;
    Ok(record)
}

/// The name a TLS ClientHello asks for. None if there isn't exactly one, or
/// if an encrypted greeting could hide a second.
fn greeted(record: &[u8], placeholder: bool) -> Option<&[u8]> {
    /// Splits off a part that starts with its length in `size` bytes.
    fn part<'a>(rest: &mut &'a [u8], size: usize) -> Option<&'a [u8]> {
        let (length, after) = rest.split_at_checked(size)?;
        let length = length.iter().fold(0, |n, b| n << 8 | usize::from(*b));
        let (part, after) = after.split_at_checked(length)?;
        *rest = after;
        Some(part)
    }
    let mut rest = record.get(5..)?.strip_prefix(&[1])?;
    let mut hello = part(&mut rest, 3)?;
    // Version and random bytes.
    hello = hello.get(34..)?;
    let (_session, _ciphers) = (part(&mut hello, 1)?, part(&mut hello, 2)?);
    let _compression = part(&mut hello, 1)?;
    let mut extensions = part(&mut hello, 2)?;
    if !rest.is_empty() || !hello.is_empty() {
        return None;
    }
    let mut found = None;
    while !extensions.is_empty() {
        let (kind, after) = extensions.split_at_checked(2)?;
        extensions = after;
        let mut data = part(&mut extensions, 2)?;
        match kind {
            [0, 0] => {
                let mut list = part(&mut data, 2)?.strip_prefix(&[0])?;
                let name = part(&mut list, 2)?;
                if !data.is_empty() || !list.is_empty() || found.replace(name).is_some() {
                    return None;
                }
            }
            // Encrypted ClientHello
            [0xfe, 0x0d] if !placeholder => return None,
            _ => {}
        }
    }
    found
}

/// Reads up to the empty line and no further: what follows is for the vendor.
fn head(near: &mut impl Read) -> io::Result<String> {
    let mut head = Vec::new();
    let mut byte = [0];
    while !head.ends_with(b"\r\n\r\n") && head.len() < LARGEST_HEAD {
        near.read_exact(&mut byte)?;
        head.push(byte[0]);
    }
    Ok(String::from_utf8_lossy(&head).into_owned())
}

/// The name from our list that is asked for, never the program's own text.
fn wanted<'a>(head: &str, names: &[&'a str]) -> Option<&'a str> {
    let target = head
        .strip_suffix("\r\n\r\n")?
        .lines()
        .next()?
        .strip_prefix("CONNECT ")?;
    let name = target
        .strip_suffix(" HTTP/1.1")
        .or_else(|| target.strip_suffix(" HTTP/1.0"))?
        .strip_suffix(":443")?;
    names.iter().find(|known| **known == name).copied()
}

fn connect(name: &str) -> Option<TcpStream> {
    let Ok(own) = own_networks() else {
        eprintln!("The server's own networks can't be read");
        return None;
    };
    (name, 443).to_socket_addrs().ok()?.find_map(|address| {
        if !allowed(address.ip(), &own) {
            return None;
        }
        let far = TcpStream::connect_timeout(&address, Duration::from_secs(10)).ok()?;
        // A public address of the server itself.
        (far.local_addr().ok()?.ip() != address.ip()).then_some(far)
    })
}

type Network = (IpAddr, u32);

/// The networks this server is connected to directly. With IPv6 they usually
/// have public addresses.
fn own_networks() -> io::Result<Vec<Network>> {
    let v4 = fs::read_to_string("/proc/net/route")?;
    let v6 = match fs::read_to_string("/proc/net/ipv6_route") {
        // IPv6 is switched off.
        Err(e) if e.kind() == io::ErrorKind::NotFound => String::new(),
        read => read?,
    };
    let v4 = v4.lines().filter_map(|line| {
        let field: Vec<_> = line.split_whitespace().collect();
        let number = |at: usize| {
            u32::from_str_radix(field.get(at)?, 16)
                .ok()
                .map(u32::swap_bytes)
        };
        let (to, gateway, mask) = (number(1)?, number(2)?, number(7)?);
        (gateway == 0 && mask != 0).then(|| (Ipv4Addr::from(to).into(), mask.leading_ones()))
    });
    let v6 = v6.lines().filter_map(|line| {
        let field: Vec<_> = line.split_whitespace().collect();
        let number = |at: usize| u128::from_str_radix(field.get(at)?, 16).ok();
        let (to, length, gateway) = (number(0)?, number(1)? as u32, number(4)?);
        (gateway == 0 && length != 0).then(|| (Ipv6Addr::from(to).into(), length))
    });
    Ok(v4.chain(v6).collect())
}

fn allowed(ip: IpAddr, own: &[Network]) -> bool {
    public(ip)
        && !own.iter().any(|(network, length)| match (network, ip) {
            (IpAddr::V4(net), IpAddr::V4(ip)) => {
                (net.to_bits() ^ ip.to_bits()).leading_zeros() >= *length
            }
            (IpAddr::V6(net), IpAddr::V6(ip)) => {
                (net.to_bits() ^ ip.to_bits()).leading_zeros() >= *length
            }
            _ => false,
        })
}

fn public(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(ip) => {
            let [a, b, c, _] = ip.octets();
            !(a == 0
                || a == 10
                || a == 127
                || a >= 224
                || (a, b) == (169, 254)
                || (a, b) == (192, 168)
                || a == 172 && b & 0xf0 == 16
                || a == 100 && b & 0xc0 == 64
                || a == 198 && b & 0xfe == 18
                || matches!(
                    (a, b, c),
                    (192, 0, 0 | 2) | (192, 88, 99) | (198, 51, 100) | (203, 0, 113)
                ))
        }
        // Only the assigned global range, without the parts that wrap an IPv4
        // address (Teredo, 6to4) or are for documentation.
        IpAddr::V6(ip) => {
            let [a, b, ..] = ip.segments();
            a & 0xe000 == 0x2000
                && a != 0x2002
                && !(a == 0x2001 && (b < 0x200 || b == 0xdb8))
                && a != 0x3fff
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_greeting_must_carry_exactly_the_name() {
        fn part(size: usize, data: &[u8]) -> Vec<u8> {
            let length = (data.len() as u32).to_be_bytes();
            [&length[4 - size..], data].concat()
        }
        fn record(extensions: &[Vec<u8>]) -> Vec<u8> {
            let hello = [
                vec![3; 34],
                part(1, &[7; 32]),
                part(2, &[0x13, 1]),
                part(1, &[0]),
                part(2, &extensions.concat()),
            ]
            .concat();
            [
                vec![22, 3, 1],
                part(2, &[vec![1], part(3, &hello)].concat()),
            ]
            .concat()
        }
        let named = |name: &[u8]| {
            let list = part(2, &[vec![0], part(2, name)].concat());
            [vec![0, 0], part(2, &list)].concat()
        };
        let other = [vec![0, 43], part(2, &[2, 3, 4])].concat();
        let hidden = [vec![0xfe, 0x0d], part(2, &[0])].concat();
        let site = named(b"chatgpt.com");

        let good = record(&[other.clone(), site.clone()]);
        let read = hello(&mut [&good[..], b"more"].concat().as_slice()).unwrap();
        assert_eq!(
            (greeted(&read, false), read == good),
            (Some(&b"chatgpt.com"[..]), true)
        );
        assert_eq!(
            greeted(&record(&[named(b"example.com")]), false),
            Some(&b"example.com"[..])
        );
        let placeholder = record(&[site.clone(), hidden.clone()]);
        assert_eq!(greeted(&placeholder, true), Some(&b"chatgpt.com"[..]));
        for refused in [
            record(&[other]),
            record(&[site.clone(), hidden]),
            record(&[site.clone(), site]),
        ] {
            assert_eq!(greeted(&refused, false), None);
        }
        for end in 0..good.len() {
            assert!(hello(&mut &good[..end]).is_err() && greeted(&good[..end], false).is_none());
        }
        assert!(hello(&mut &b"GET / HTTP/1.1\r\n\r\n"[..]).is_err());
    }

    #[test]
    fn one_user_cannot_take_every_place() {
        let open = Arc::new(Open::default());
        let mut places: Vec<_> = (0..MOST).map_while(|_| open.take(1)).collect();
        assert_eq!(places.len(), MOST_PER_USER);
        places.pop();
        assert!(open.take(1).is_some());
        let others: Vec<_> = (2..200).filter_map(|user| open.take(user)).collect();
        assert_eq!(places.len() + others.len(), MOST);
        drop((places, others));
        assert_eq!(open.count(), 0);
    }

    #[test]
    fn only_the_vendors_names_and_public_addresses_are_allowed() {
        let names = names("codex");
        let ask = |line: &str| wanted(&format!("{line}\r\nHost: x\r\n\r\n"), names);
        assert_eq!(ask("CONNECT chatgpt.com:443 HTTP/1.1"), Some("chatgpt.com"));
        for refused in [
            "CONNECT chatgpt.com:80 HTTP/1.1",
            "CONNECT example.com:443 HTTP/1.1",
            "CONNECT x.chatgpt.com:443 HTTP/1.1",
            "CONNECT chatgpt.com.:443 HTTP/1.1",
            "CONNECT x@chatgpt.com:443 HTTP/1.1",
            "CONNECT 192.168.1.1:443 HTTP/1.1",
            "GET https://chatgpt.com/ HTTP/1.1",
            "CONNECT  chatgpt.com:443 HTTP/1.1",
        ] {
            assert_eq!(ask(refused), None, "{refused}");
        }
        assert_eq!(wanted("CONNECT chatgpt.com:443 HTTP/1.1\r\n", names), None);

        let own = [
            ("93.184.216.0".parse().unwrap(), 24),
            ("2a00:1:2:3::".parse().unwrap(), 64),
        ];
        let may = |ip: &str| allowed(ip.parse().unwrap(), &own);
        assert!(
            may("1.1.1.1") && may("172.64.0.1") && may("2606:4700::1111") && may("2a00:1:2:4::1")
        );
        for refused in [
            "0.0.0.0",
            "10.0.0.1",
            "127.0.0.1",
            "100.100.0.1",
            "169.254.169.254",
            "172.17.0.1",
            "192.168.1.1",
            "224.0.0.1",
            "255.255.255.255",
            "93.184.216.34",
            "::",
            "::1",
            "::ffff:127.0.0.1",
            "64:ff9b::a00:1",
            "fe80::1",
            "fd00::1",
            "2002:a00:1::1",
            "2001::1",
            "2a00:1:2:3::9",
        ] {
            assert!(!may(refused), "{refused}");
        }
    }
}
