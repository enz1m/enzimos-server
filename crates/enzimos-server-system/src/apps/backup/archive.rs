//! An authenticated header followed by bounded STREAM frames. A distinct final
//! frame is mandatory even for an empty VM definition archive.
use super::{Job, Point, Result};
use aead::stream::{DecryptorBE32, EncryptorBE32};
use chacha20poly1305::XChaCha20Poly1305;
use enzimos_server_vms::backup::NEWER;
use std::io::{Read, Write};

/// The digits are the version. Every version from 1 on must stay readable for
/// good: a backup can be the only copy of an app's data.
const MAGIC: &[u8; 8] = b"ENZAPP01";
const BLOCK: usize = 1024 * 1024;
const INVALID: &str = "Damaged backup or incorrect recovery key";

fn frame(out: &mut impl Write, body: Vec<u8>) -> Result<()> {
    out.write_all(&(body.len() as u32).to_be_bytes())?;
    out.write_all(&body)?;
    Ok(())
}

pub(super) fn write(
    out: &mut impl Write,
    key: &[u8; 32],
    point: &Point,
    mut input: impl Read,
    job: &Job,
) -> Result<()> {
    let nonce = super::random::<19>().map_err(|_| "Random source unavailable")?;
    let mut enc = EncryptorBE32::<XChaCha20Poly1305>::new(key.into(), (&nonce).into());
    let header = serde_json::to_vec(point)?;
    if header.len() > BLOCK {
        return Err("Configuration exceeds 1 MiB".into());
    }
    out.write_all(MAGIC)?;
    out.write_all(&nonce)?;
    frame(
        out,
        enc.encrypt_next(header.as_slice()).map_err(|_| INVALID)?,
    )?;
    let mut buf = vec![0; BLOCK];
    loop {
        job.check()?;
        let n = input.read(&mut buf)?;
        if n == 0 {
            break;
        }
        frame(out, enc.encrypt_next(&buf[..n]).map_err(|_| INVALID)?)?;
        job.advance(n);
    }
    frame(out, enc.encrypt_last(&[][..]).map_err(|_| INVALID)?)
}

fn read_frame(input: &mut impl Read) -> Result<Vec<u8>> {
    let mut len = [0; 4];
    input.read_exact(&mut len)?;
    let len = u32::from_be_bytes(len) as usize;
    if !(16..=BLOCK + 16).contains(&len) {
        return Err(INVALID.into());
    }
    let mut data = vec![0; len];
    input.read_exact(&mut data)?;
    Ok(data)
}

pub(super) struct Reader<R> {
    pub point: Point,
    input: R,
    dec: DecryptorBE32<XChaCha20Poly1305>,
}

impl<R: Read> Reader<R> {
    pub fn open(mut input: R, key: &[u8; 32]) -> Result<Self> {
        let mut magic = [0; 8];
        input.read_exact(&mut magic)?;
        if magic.starts_with(b"ENZAPP")
            && magic[6..].iter().all(u8::is_ascii_digit)
            && magic > *MAGIC
        {
            return Err(NEWER.into());
        }
        if &magic != MAGIC {
            return Err(INVALID.into());
        }
        let mut nonce = [0; 19];
        input.read_exact(&mut nonce)?;
        let mut dec = DecryptorBE32::<XChaCha20Poly1305>::new(key.into(), (&nonce).into());
        let header = dec
            .decrypt_next(read_frame(&mut input)?.as_slice())
            .map_err(|_| INVALID)?;
        let point = serde_json::from_slice(&header)?;
        Ok(Self { point, input, dec })
    }
    pub fn extract(mut self, mut output: impl Write, job: &Job) -> Result<()> {
        loop {
            job.check()?;
            let frame = read_frame(&mut self.input)?;
            if frame.len() == 16 {
                self.dec
                    .decrypt_last(frame.as_slice())
                    .map_err(|_| INVALID)?;
                if self.input.read(&mut [0])? != 0 {
                    return Err(INVALID.into());
                }
                return Ok(());
            }
            let bytes = self
                .dec
                .decrypt_next(frame.as_slice())
                .map_err(|_| INVALID)?;
            output.write_all(&bytes)?;
            job.advance(bytes.len());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn encrypted_roundtrip_requires_the_key_and_complete_stream() {
        let point = Point {
            config: serde_json::json!({"secret":"not public"}),
            ..Default::default()
        };
        let mut data = vec![];
        let job = Job::default();
        let body = vec![9; BLOCK + 1];
        write(&mut data, &[4; 32], &point, &body[..], &job).unwrap();
        assert!(!data.windows(10).any(|s| s == b"not public"));
        assert!(Reader::open(&data[..], &[0; 32]).is_err());
        let mut recovered = vec![];
        Reader::open(&data[..], &[4; 32])
            .unwrap()
            .extract(&mut recovered, &job)
            .unwrap();
        assert_eq!(body, recovered);
        data.pop();
        assert!(
            Reader::open(&data[..], &[4; 32])
                .unwrap()
                .extract(std::io::sink(), &job)
                .is_err()
        );
        let mut newer = data.clone();
        newer[7] = b'2';
        let refused = Reader::open(&newer[..], &[4; 32]).err().unwrap();
        assert_eq!(refused.to_string(), NEWER);
        data[200] ^= 1;
        assert!(
            Reader::open(&data[..], &[4; 32])
                .unwrap()
                .extract(std::io::sink(), &job)
                .is_err()
        );
    }
}
