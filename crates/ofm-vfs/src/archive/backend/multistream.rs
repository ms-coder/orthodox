//! Compressed files made of several streams (gzip members, bzip2/xz streams, zstd frames), as
//! written by `pbzip2`, `pzstd` or `cat a.gz b.gz`.
//!
//! [`MultiStream`] runs one single-stream decoder after another over the same input, so all four
//! codecs share one rule for what may follow a stream:
//!
//! - another stream of the same codec (zstd: also skippable frames) is decoded;
//! - zero padding is ignored;
//! - anything else is an error. A tar reader stops at its end-of-archive marker and never gets
//!   there, so garbage behind a complete archive is harmless, while a damaged stream header
//!   cannot silently shorten the listing of an archive that still needs data.
//!
//! Codec memory limits apply to every stream. A decoder that failed is dropped, never called
//! again (see [`super::stream::Fused`]).

use std::io::{self, BufRead, Read};
use std::path::{Path, PathBuf};

use crate::archive::error::{ArchiveError, LimitKind};
use crate::archive::limits::ArchiveLimits;

/// Streams in a row that may decode to nothing. Bounds the work done without producing output
/// (and so without the caller getting to check for cancellation).
const MAX_EMPTY_STREAMS: u32 = 10_000;

const INPUT_BUFFER: usize = 64 * 1024;

/// Longest zstd frame header.
const ZSTD_HEADER_MAX: usize = 18;

/// Which compression wraps the tar stream.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Codec {
    Gzip,
    Bzip2,
    Xz,
    Zstd,
}

impl Codec {
    /// Whether `head` starts like a stream of this codec.
    fn starts_stream(self, head: &[u8]) -> bool {
        match self {
            Codec::Gzip => head.starts_with(&[0x1F, 0x8B]),
            Codec::Bzip2 => head.starts_with(b"BZh"),
            Codec::Xz => head.starts_with(&[0xFD, b'7', b'z', b'X', b'Z', 0x00]),
            Codec::Zstd => head.starts_with(&[0x28, 0xB5, 0x2F, 0xFD]),
        }
    }
}

/// Whether `head` starts a zstd skippable frame (`pzstd` writes one before every frame).
pub(crate) fn is_zstd_skippable(head: &[u8]) -> bool {
    matches!(head, [0x50..=0x5F, 0x2A, 0x4D, 0x18, ..])
}

/// A buffered input that can look ahead further than what one `fill_buf` happened to read.
struct Input<R> {
    inner: R,
    buf: Box<[u8]>,
    start: usize,
    end: usize,
}

impl<R: Read> Input<R> {
    fn new(inner: R) -> Self {
        Input {
            inner,
            buf: vec![0; INPUT_BUFFER].into_boxed_slice(),
            start: 0,
            end: 0,
        }
    }

    /// The next `n` bytes (`n <= INPUT_BUFFER`), fewer only at the end of the input.
    fn peek(&mut self, n: usize) -> io::Result<&[u8]> {
        if self.end - self.start < n {
            self.buf.copy_within(self.start..self.end, 0);
            self.end -= self.start;
            self.start = 0;
            while self.end < n {
                match self.inner.read(&mut self.buf[self.end..]) {
                    Ok(0) => break,
                    Ok(got) => self.end += got,
                    Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                    Err(e) => return Err(e),
                }
            }
        }
        Ok(&self.buf[self.start..self.end.min(self.start + n)])
    }
}

impl<R: Read> Read for Input<R> {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        let n = self.fill_buf()?.read(out)?;
        self.consume(n);
        Ok(n)
    }
}

impl<R: Read> BufRead for Input<R> {
    fn fill_buf(&mut self) -> io::Result<&[u8]> {
        if self.start == self.end {
            self.start = 0;
            self.end = self.inner.read(&mut self.buf)?;
        }
        Ok(&self.buf[self.start..self.end])
    }

    fn consume(&mut self, amount: usize) {
        self.start = self.end.min(self.start + amount);
    }
}

/// The decoder of one stream. Each one consumes exactly its own stream from the input.
enum Member<R: Read> {
    Gzip(Box<flate2::bufread::GzDecoder<Input<R>>>),
    Bzip2(bzip2::bufread::BzDecoder<Input<R>>),
    Xz(Box<lzma_rust2::XzReader<Input<R>>>),
    Zstd(zstd::stream::read::Decoder<'static, Input<R>>),
}

impl<R: Read> Member<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        match self {
            Member::Gzip(d) => d.read(buf),
            Member::Bzip2(d) => d.read(buf),
            Member::Xz(d) => d.read(buf),
            Member::Zstd(d) => d.read(buf),
        }
    }

    /// The input behind the finished stream.
    fn into_input(self) -> Input<R> {
        match self {
            Member::Gzip(d) => d.into_inner(),
            Member::Bzip2(d) => d.into_inner(),
            Member::Xz(d) => d.into_inner(),
            Member::Zstd(d) => d.finish(),
        }
    }
}

enum State<R: Read> {
    Between(Input<R>),
    Inside(Member<R>),
    End,
    Failed,
}

/// Decodes every stream of a compressed input, one after the other.
pub(crate) struct MultiStream<R: Read> {
    codec: Codec,
    limits: ArchiveLimits,
    /// For error reports.
    path: PathBuf,
    state: State<R>,
    /// A stream (or skippable frame) has been seen.
    started: bool,
    /// End with the current stream instead of looking for another one.
    last: bool,
    empty_streams: u32,
}

impl<R: Read> MultiStream<R> {
    /// Decode `inner` (the file at `path`) as one or more streams of `codec`.
    pub(crate) fn new(inner: R, codec: Codec, limits: &ArchiveLimits, path: &Path) -> Self {
        MultiStream {
            codec,
            limits: *limits,
            path: path.to_owned(),
            state: State::Between(Input::new(inner)),
            started: false,
            last: false,
            empty_streams: 0,
        }
    }

    /// Report the end where the stream being decoded ends: what follows it is not looked at.
    /// Reading up to there is what makes the codec compare its checksum.
    pub(crate) fn stop_after_current(&mut self) {
        self.last = true;
    }

    /// Look at what follows: the next stream, or the end.
    fn next_stream(&mut self, mut input: Input<R>) -> io::Result<State<R>> {
        loop {
            if self.started {
                skip_zeros(&mut input)?;
            }
            let head = input.peek(ZSTD_HEADER_MAX)?;
            if head.is_empty() && self.started {
                return Ok(State::End);
            }
            if self.codec == Codec::Zstd && is_zstd_skippable(head) {
                skip_frame(&mut input)?;
                self.started = true;
                self.count_empty()?;
                continue;
            }
            if !self.codec.starts_stream(head) {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    if self.started {
                        "unknown data after a compressed stream"
                    } else {
                        "no compressed stream"
                    },
                ));
            }
            self.started = true;
            return Ok(State::Inside(self.open_member(input)?));
        }
    }

    fn open_member(&self, mut input: Input<R>) -> io::Result<Member<R>> {
        let max_memory = self.limits.max_codec_memory;
        Ok(match self.codec {
            Codec::Gzip => Member::Gzip(Box::new(flate2::bufread::GzDecoder::new(input))),
            Codec::Bzip2 => Member::Bzip2(bzip2::bufread::BzDecoder::new(input)),
            Codec::Xz => {
                let max_kb = u32::try_from(max_memory / 1024).unwrap_or(u32::MAX).max(1);
                Member::Xz(Box::new(lzma_rust2::XzReader::new_mem_limit(
                    input, false, max_kb,
                )))
            }
            Codec::Zstd => {
                // The exact cap is checked on the frame header; the decoder's own limit (a power
                // of two, 128 MiB unless set) only has to be no tighter.
                if zstd_frame_window(input.peek(ZSTD_HEADER_MAX)?)
                    .is_some_and(|window| window > max_memory)
                {
                    return Err(io::Error::other(ArchiveError::LimitExceeded {
                        archive: self.path.clone(),
                        kind: LimitKind::CodecMemory,
                    }));
                }
                let mut decoder = zstd::stream::read::Decoder::with_buffer(input)?.single_frame();
                let log = max_memory.max(1).next_power_of_two().ilog2();
                decoder.window_log_max(log.clamp(10, 30))?;
                Member::Zstd(decoder)
            }
        })
    }

    fn count_empty(&mut self) -> io::Result<()> {
        self.empty_streams += 1;
        if self.empty_streams > MAX_EMPTY_STREAMS {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "too many empty compressed streams",
            ));
        }
        Ok(())
    }
}

impl<R: Read> Read for MultiStream<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        loop {
            // `Failed` stays behind on every early return.
            match std::mem::replace(&mut self.state, State::Failed) {
                State::Between(input) => self.state = self.next_stream(input)?,
                State::Inside(mut member) => match member.read(buf) {
                    Ok(0) if self.last => self.state = State::End,
                    Ok(0) => {
                        self.state = State::Between(member.into_input());
                        self.count_empty()?;
                    }
                    Ok(n) => {
                        self.state = State::Inside(member);
                        self.empty_streams = 0;
                        return Ok(n);
                    }
                    Err(e) => {
                        if e.kind() == io::ErrorKind::Interrupted {
                            self.state = State::Inside(member);
                        }
                        return Err(e);
                    }
                },
                State::End => {
                    self.state = State::End;
                    return Ok(0);
                }
                State::Failed => {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "compressed stream failed earlier",
                    ));
                }
            }
        }
    }
}

/// Consume zero bytes up to the next other byte or the end.
fn skip_zeros(input: &mut impl BufRead) -> io::Result<()> {
    loop {
        let buf = match input.fill_buf() {
            Ok(buf) => buf,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        };
        let zeros = buf.iter().take_while(|b| **b == 0).count();
        let done = zeros < buf.len() || buf.is_empty();
        input.consume(zeros);
        if done {
            return Ok(());
        }
    }
}

/// Consume a skippable frame: magic, 4-byte length, that many bytes.
fn skip_frame(input: &mut impl BufRead) -> io::Result<()> {
    let mut header = [0u8; 8];
    input.read_exact(&mut header)?;
    let [.., a, b, c, d] = header;
    let len = u64::from(u32::from_le_bytes([a, b, c, d]));
    if io::copy(&mut input.take(len), &mut io::sink())? < len {
        return Err(io::ErrorKind::UnexpectedEof.into());
    }
    Ok(())
}

/// Window size declared by a zstd frame header (`None` when unparseable; the decoder will
/// reject a truly broken frame itself).
fn zstd_frame_window(buf: &[u8]) -> Option<u64> {
    if buf.len() < 6 || buf[0..4] != [0x28, 0xB5, 0x2F, 0xFD] {
        return None;
    }
    let fhd = buf[4];
    let single_segment = fhd & 0x20 != 0;
    let dict_flag = fhd & 0x03;
    let fcs_flag = (fhd >> 6) & 0x03;
    let mut pos = 5usize;
    let window = if single_segment {
        None
    } else {
        let wd = *buf.get(pos)?;
        pos += 1;
        let log = 10 + u32::from(wd >> 3);
        let base = 1u64.checked_shl(log)?;
        Some(base + u64::from(wd & 7) * (base / 8))
    };
    pos += match dict_flag {
        0x01 => 1usize,
        0x02 => 2,
        0x03 => 4,
        _ => 0,
    };
    let fcs_size = match (fcs_flag, single_segment) {
        (0, true) => 1,
        (0, false) => 0,
        (1, _) => 2,
        (2, _) => 4,
        _ => 8,
    };
    match window {
        Some(w) => Some(w),
        None => {
            // Single-segment: the window equals the frame content size.
            let fcs = match fcs_size {
                1 => u64::from(*buf.get(pos)?),
                2 => u64::from(u16::from_le_bytes(buf.get(pos..pos + 2)?.try_into().ok()?)) + 256,
                4 => u64::from(u32::from_le_bytes(buf.get(pos..pos + 4)?.try_into().ok()?)),
                8 => u64::from_le_bytes(buf.get(pos..pos + 8)?.try_into().ok()?),
                _ => return None,
            };
            Some(fcs)
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    #[test]
    fn zstd_window_header_parsing() {
        // Minimal synthetic frames: magic + fhd + window descriptor.
        let frame = |fhd: u8, wd: u8| {
            [
                0x28, 0xB5, 0x2F, 0xFD, fhd, wd, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
            ]
        };
        // Not single segment, window descriptor 0 -> windowLog 10 -> 1 KiB.
        assert_eq!(zstd_frame_window(&frame(0x00, 0x00)), Some(1024));
        // windowLog 20 base + add 7 * base/8.
        let wd = 10 << 3 | 7;
        assert_eq!(
            zstd_frame_window(&frame(0x00, wd)),
            Some((1 << 20) + 7 * (1 << 20) / 8)
        );
        // Single segment, fcs flag 1 (2-byte fcs at offset 5); stored value is FCS - 256.
        let mut f = frame(0x40 | 0x20, 0);
        f[5..7].copy_from_slice(&300u16.to_le_bytes());
        assert_eq!(zstd_frame_window(&f), Some(556));
        // Garbage / short input.
        assert_eq!(zstd_frame_window(&[0u8; 6]), None);
        assert_eq!(zstd_frame_window(&[]), None);
    }

    /// Hands out one byte per read: lookahead must not depend on the read sizes.
    struct Trickle<'a>(&'a [u8]);

    impl Read for Trickle<'_> {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            let n = buf.len().min(1).min(self.0.len());
            buf[..n].copy_from_slice(&self.0[..n]);
            self.0 = &self.0[n..];
            Ok(n)
        }
    }

    #[test]
    fn peek_collects_across_short_reads() {
        let mut input = Input::new(Trickle(b"abcdef"));
        assert_eq!(input.peek(4).unwrap(), b"abcd");
        input.consume(3);
        assert_eq!(input.peek(8).unwrap(), b"def");
        let mut rest = Vec::new();
        input.read_to_end(&mut rest).unwrap();
        assert_eq!(rest, b"def");
    }

    #[test]
    fn members_survive_short_reads_and_a_failure_is_final() {
        use std::io::Write;
        let gz = |data: &[u8]| {
            let mut e = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
            e.write_all(data).unwrap();
            e.finish().unwrap()
        };
        fn open(bytes: &[u8]) -> MultiStream<Trickle<'_>> {
            let limits = ArchiveLimits::default();
            MultiStream::new(Trickle(bytes), Codec::Gzip, &limits, Path::new("/a"))
        }
        let mut file = [gz(b"one "), gz(b""), gz(b"two"), vec![0; 7]].concat();
        let mut out = String::new();
        open(&file).read_to_string(&mut out).unwrap();
        assert_eq!(out, "one two");

        file.extend(b"garbage");
        let mut stream = open(&file);
        let mut out = Vec::new();
        assert!(stream.read_to_end(&mut out).is_err());
        assert_eq!(out, b"one two");
        assert!(stream.read(&mut [0; 4]).is_err(), "never a quiet EOF");
    }
}
