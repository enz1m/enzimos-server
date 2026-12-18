//! Single-substream framing for the pinned OpenZFS 2.4 ABI on x86-64.
//! Layout: include/sys/zfs_ioctl.h, dmu_replay_record_t. Do not feed a
//! partial header, a package stream or an uninterpreted tail to receive.
//! Native receive must independently verify checksums and crypto metadata.
use std::io::{self, Write};
const HEADER: usize = 312;
const RAW: u64 = 1 << 24;
const RESUMING: u64 = 1 << 20;
const ALLOWED: u64 = (1 << 2)
    | (1 << 17)
    | (1 << 19)
    | RESUMING
    | (1 << 22)
    | (1 << 23)
    | RAW
    | (1 << 25)
    | (1 << 27)
    | (1 << 28)
    | (1 << 29);
fn invalid() -> io::Error {
    io::Error::other("Unexpected replication stream")
}
fn word(h: &[u8; HEADER], at: usize) -> u64 {
    u64::from_le_bytes(h[at..at + 8].try_into().unwrap())
}
fn small(h: &[u8; HEADER], at: usize) -> u32 {
    u32::from_le_bytes(h[at..at + 4].try_into().unwrap())
}
pub struct Expected {
    pub name: String,
    pub base: Option<u64>,
    pub end: u64,
    pub raw: bool,
    pub resume: bool,
    pub max_bytes: u64,
}
impl Expected {
    fn begin(&self, h: &[u8; HEADER]) -> io::Result<u64> {
        let version = word(h, 16);
        let features = version >> 2;
        let name = h[56..].split(|b| *b == 0).next().ok_or_else(invalid)?;
        let len = u64::from(small(h, 4));
        if word(h, 8) != 0x2f5bacbac
            || version & 3 != 1
            || features & !ALLOWED != 0
            || (features & RAW != 0) != self.raw
            || (features & RESUMING != 0) != self.resume
            || small(h, 32) != 2
            || small(h, 36) & !14 != 0
            || self.end == 0
            || word(h, 40) != self.end
            || word(h, 48) != self.base.unwrap_or_default()
            || name != self.name.as_bytes()
            || name.len() >= 256
            || len > 1024 * 1024
            || (len > 0) != (self.resume || self.raw)
        {
            return Err(invalid());
        }
        Ok(len)
    }
}
pub struct Filter {
    spec: Expected,
    header: [u8; HEADER],
    filled: usize,
    remaining: u64,
    bytes: u64,
    begun: bool,
    ended: bool,
}
impl Filter {
    pub fn new(spec: Expected) -> Self {
        Self {
            spec,
            header: [0; HEADER],
            filled: 0,
            remaining: 0,
            bytes: 0,
            begun: false,
            ended: false,
        }
    }
    fn record(&mut self) -> io::Result<u64> {
        let h = &self.header;
        let kind = small(h, 0);
        if !self.begun {
            if kind != 0 {
                return Err(invalid());
            }
            let len = self.spec.begin(h)?;
            self.begun = true;
            return Ok(len);
        }
        let (guid, len) = match kind {
            1 => {
                let raw = small(h, 36);
                if raw != 0 && !self.spec.raw {
                    return Err(invalid());
                }
                (
                    40,
                    if raw != 0 {
                        u64::from(raw)
                    } else {
                        u64::from(small(h, 28)).next_multiple_of(8)
                    },
                )
            }
            2 => (24, 0),
            3 => (40, if h[50] == 0 { word(h, 32) } else { word(h, 96) }),
            4 => (32, 0),
            5 => {
                self.ended = true;
                (40, 0)
            }
            7 => (
                24,
                if word(h, 40) == 0 {
                    word(h, 16)
                } else {
                    word(h, 40)
                },
            ),
            9 if self.spec.raw => (24, 0),
            _ => return Err(invalid()),
        };
        let declared = u64::from(small(h, 4));
        if word(h, guid) != self.spec.end
            || len > 16 * 1024 * 1024
            || (declared != 0 && declared != len)
            || (matches!(kind, 3 | 7) && len == 0)
        {
            return Err(invalid());
        }
        Ok(len)
    }
    pub fn push(&mut self, mut data: &[u8], output: &mut impl Write) -> io::Result<()> {
        self.bytes = self
            .bytes
            .checked_add(data.len() as u64)
            .filter(|b| *b <= self.spec.max_bytes)
            .ok_or_else(invalid)?;
        while !data.is_empty() {
            if self.ended {
                return Err(invalid());
            }
            if self.remaining != 0 {
                let n = data.len().min(self.remaining as usize);
                output.write_all(&data[..n])?;
                self.remaining -= n as u64;
                data = &data[n..];
                continue;
            }
            let n = data.len().min(HEADER - self.filled);
            self.header[self.filled..self.filled + n].copy_from_slice(&data[..n]);
            self.filled += n;
            data = &data[n..];
            if self.filled == HEADER {
                self.remaining = self.record()?;
                self.filled = 0;
                // Withhold END until the authenticated stream is closed.
                if !self.ended {
                    output.write_all(&self.header)?;
                }
            }
        }
        Ok(())
    }
    pub fn finish(self, output: &mut impl Write) -> io::Result<()> {
        if !self.ended || self.filled != 0 || self.remaining != 0 {
            return Err(invalid());
        }
        output.write_all(&self.header)
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    fn fixture() -> (Filter, Vec<u8>) {
        let s = Expected {
            name: "tank/docs@r".into(),
            base: Some(6),
            end: 7,
            raw: false,
            resume: false,
            max_bytes: 4096,
        };
        let mut data = vec![0; HEADER * 2];
        for (off, value) in [
            (8, 0x2f5bacbacu64),
            (16, 1),
            (32, 2),
            (40, 7),
            (48, 6),
            (HEADER, 5),
            (HEADER + 40, 7),
        ] {
            data[off..off + 8].copy_from_slice(&value.to_le_bytes());
        }
        data[56..56 + s.name.len()].copy_from_slice(s.name.as_bytes());
        (Filter::new(s), data)
    }
    #[test]
    fn short_reads_and_deferred_end() {
        for n in [1, 17, 312, 413, 1024] {
            let (mut f, data) = fixture();
            let mut out = vec![];
            for chunk in data.chunks(n) {
                f.push(chunk, &mut out).unwrap();
            }
            assert_eq!(out.len(), HEADER);
            f.finish(&mut out).unwrap();
            assert_eq!(out, data);
        }
    }
    #[test]
    fn reject_packages_wrong_lineage_truncation_and_trailing_data() {
        for off in [0, 4, 8, 16, 19, 32, 36, 40, 48, 56, HEADER, HEADER + 40] {
            let (mut f, mut bytes) = fixture();
            bytes[off] ^= if off == 19 { 4 } else { 1 };
            assert!(
                f.push(&bytes, &mut io::sink())
                    .and_then(|_| f.finish(&mut io::sink()))
                    .is_err(),
                "{off}"
            );
        }
        let (mut f, bytes) = fixture();
        f.push(&bytes[..HEADER + 12], &mut io::sink()).unwrap();
        assert!(f.finish(&mut io::sink()).is_err());
        let (mut f, bytes) = fixture();
        f.push(&bytes, &mut io::sink()).unwrap();
        assert!(f.push(&[0], &mut io::sink()).is_err());
    }
}
