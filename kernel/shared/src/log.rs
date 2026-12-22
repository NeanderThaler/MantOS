//! Allocation-free, fixed-layout diagnostic records for offline inspection.
//!
//! A record is exactly [`HEADER_LEN`] bytes of header followed by its UTF-8
//! payload and a two-byte integrity checksum. All integer fields are big-endian.
//! The checksum is CRC-16/CCITT-FALSE over every preceding record byte. Encoding
//! borrows the payload; decoding borrows it from the input record. Neither API
//! allocates or performs I/O. [`StreamWriter`] appends records to a bounded
//! buffer, and [`StreamDecoder`] recovers a stream of concatenated records.
//!
//! ```text
//! offset  size  field
//! 0       4     magic `MLGR`
//! 4       1     format version (`VERSION`)
//! 5       1     payload length (`u8`, at most `MAX_PAYLOAD_LEN`)
//! 6       4     nonzero run ID (`u32`)
//! 10      8     sequence (`u64`)
//! 18      1     stage (`u8`, currently unrestricted for forward compatibility)
//! 19      8     elapsed microseconds (`u64`)
//! 27      4     error code (`u32`; zero means no error)
//! 31      N     payload (valid UTF-8)
//! 31+N    2     CRC-16/CCITT-FALSE
//! ```

/// The currently supported record format version.
pub const VERSION: u8 = 1;
/// The four-byte record magic: `MLGR`.
pub const MAGIC: [u8; 4] = *b"MLGR";
/// Maximum payload size in bytes, excluding the checksum.
/// Length values above this limit are reserved and rejected by the decoder.
pub const MAX_PAYLOAD_LEN: usize = 240;
/// Number of bytes before the payload.
pub const HEADER_LEN: usize = 31;
/// Number of bytes after the payload.
pub const CHECKSUM_LEN: usize = 2;

/// A validated diagnostic record borrowing its payload.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Record<'a> {
    run_id: u32,
    sequence: u64,
    stage: u8,
    elapsed_micros: u64,
    error_code: u32,
    payload: &'a str,
}

impl<'a> Record<'a> {
    /// Creates a record, rejecting a zero run ID or an oversized payload.
    pub const fn new(
        run_id: u32,
        sequence: u64,
        stage: u8,
        elapsed_micros: u64,
        error_code: u32,
        payload: &'a str,
    ) -> Result<Self, EncodeError> {
        if run_id == 0 {
            return Err(EncodeError::ZeroRunId);
        }
        if payload.len() > MAX_PAYLOAD_LEN {
            return Err(EncodeError::PayloadTooLarge);
        }
        Ok(Self {
            run_id,
            sequence,
            stage,
            elapsed_micros,
            error_code,
            payload,
        })
    }

    pub const fn run_id(self) -> u32 {
        self.run_id
    }

    pub const fn sequence(self) -> u64 {
        self.sequence
    }

    pub const fn stage(self) -> u8 {
        self.stage
    }

    pub const fn elapsed_micros(self) -> u64 {
        self.elapsed_micros
    }

    pub const fn error_code(self) -> u32 {
        self.error_code
    }

    pub const fn payload(self) -> &'a str {
        self.payload
    }

    /// Returns the complete encoded size, including header and checksum.
    pub const fn encoded_len(self) -> usize {
        HEADER_LEN + self.payload.len() + CHECKSUM_LEN
    }

    /// Encodes this record into `output`, returning the number of bytes written.
    /// The output is not modified when validation or size checking fails.
    pub fn encode(self, output: &mut [u8]) -> Result<usize, EncodeError> {
        let record_len = HEADER_LEN
            .checked_add(self.payload.len())
            .and_then(|length| length.checked_add(CHECKSUM_LEN))
            .ok_or(EncodeError::LengthOverflow)?;
        if output.len() < record_len {
            return Err(EncodeError::BufferTooSmall);
        }

        output[..4].copy_from_slice(&MAGIC);
        output[4] = VERSION;
        output[5] = self.payload.len() as u8;
        output[6..10].copy_from_slice(&self.run_id.to_be_bytes());
        output[10..18].copy_from_slice(&self.sequence.to_be_bytes());
        output[18] = self.stage;
        output[19..27].copy_from_slice(&self.elapsed_micros.to_be_bytes());
        output[27..31].copy_from_slice(&self.error_code.to_be_bytes());
        output[HEADER_LEN..HEADER_LEN + self.payload.len()]
            .copy_from_slice(self.payload.as_bytes());

        let checksum = checksum(&output[..record_len - CHECKSUM_LEN]);
        output[record_len - CHECKSUM_LEN..record_len].copy_from_slice(&checksum.to_be_bytes());
        Ok(record_len)
    }

    /// Decodes exactly one complete record from `bytes`.
    ///
    /// Truncated input, trailing bytes, invalid UTF-8, and invalid metadata are
    /// rejected rather than silently ignored.
    pub fn decode(bytes: &'a [u8]) -> Result<Self, DecodeError> {
        if bytes.len() < HEADER_LEN + CHECKSUM_LEN {
            return Err(DecodeError::Truncated);
        }
        if bytes[..4] != MAGIC {
            return Err(DecodeError::BadMagic);
        }
        if bytes[4] != VERSION {
            return Err(DecodeError::UnsupportedVersion);
        }

        let payload_len = bytes[5] as usize;
        if payload_len > MAX_PAYLOAD_LEN {
            return Err(DecodeError::PayloadTooLarge);
        }
        let record_len = HEADER_LEN
            .checked_add(payload_len)
            .and_then(|length| length.checked_add(CHECKSUM_LEN))
            .ok_or(DecodeError::LengthOverflow)?;
        if bytes.len() < record_len {
            return Err(DecodeError::Truncated);
        }
        if bytes.len() != record_len {
            return Err(DecodeError::TrailingBytes);
        }

        let run_id = read_u32(&bytes[6..10]);
        if run_id == 0 {
            return Err(DecodeError::ZeroRunId);
        }

        let expected = read_u16(&bytes[record_len - CHECKSUM_LEN..record_len]);
        if checksum(&bytes[..record_len - CHECKSUM_LEN]) != expected {
            return Err(DecodeError::BadChecksum);
        }

        let payload = core::str::from_utf8(&bytes[HEADER_LEN..HEADER_LEN + payload_len])
            .map_err(|_| DecodeError::InvalidUtf8)?;
        Ok(Self {
            run_id,
            sequence: read_u64(&bytes[10..18]),
            stage: bytes[18],
            elapsed_micros: read_u64(&bytes[19..27]),
            error_code: read_u32(&bytes[27..31]),
            payload,
        })
    }
}

/// Largest possible encoded record, including its header and checksum.
pub const MAX_RECORD_LEN: usize = HEADER_LEN + MAX_PAYLOAD_LEN + CHECKSUM_LEN;

/// A bounded, append-only view of an MLGR stream.
///
/// `StreamWriter` never grows its buffer and never overwrites an existing
/// prefix. Use [`StreamWriter::with_len`] when the buffer already contains a
/// stream prefix. A record is appended only when the whole record fits; a
/// failed append leaves both the prefix and the unused buffer unchanged.
pub struct StreamWriter<'a> {
    buffer: &'a mut [u8],
    len: usize,
}

impl<'a> StreamWriter<'a> {
    /// Starts an empty stream in `buffer`.
    pub const fn new(buffer: &'a mut [u8]) -> Self {
        Self { buffer, len: 0 }
    }

    /// Starts a stream after an existing `len`-byte prefix.
    pub fn with_len(buffer: &'a mut [u8], len: usize) -> Result<Self, EncodeError> {
        if len > buffer.len() {
            return Err(EncodeError::BufferTooSmall);
        }
        Ok(Self { buffer, len })
    }

    /// Number of initialized stream bytes.
    pub const fn len(&self) -> usize {
        self.len
    }

    /// Number of bytes still available for appends.
    pub const fn remaining(&self) -> usize {
        self.buffer.len() - self.len
    }

    /// Returns the initialized stream prefix.
    pub fn as_bytes(&self) -> &[u8] {
        &self.buffer[..self.len]
    }

    /// Appends one complete record, returning its encoded length.
    pub fn append(&mut self, record: Record<'_>) -> Result<usize, EncodeError> {
        let record_len = record.encoded_len();
        if record_len > self.remaining() {
            return Err(EncodeError::BufferTooSmall);
        }
        let written = record.encode(&mut self.buffer[self.len..])?;
        self.len += written;
        Ok(written)
    }
}

/// One item produced while recovering an MLGR stream.
///
/// Offsets are relative to the slice passed to [`StreamDecoder::new`]. A
/// `Record` event is followed by the next unconsumed byte. `Garbage` contains
/// bytes before the next magic (or to EOF). `Invalid` contains a complete
/// candidate rejected by [`Record::decode`], or a header with an unsupported
/// version/oversized payload, or an incomplete candidate followed by another
/// magic. `Truncated` is a final partial record, including a final prefix of
/// the four-byte magic.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum StreamEvent<'a> {
    Record {
        offset: usize,
        record: Record<'a>,
    },
    Garbage {
        offset: usize,
        len: usize,
    },
    Invalid {
        offset: usize,
        len: usize,
        error: DecodeError,
    },
    Truncated {
        offset: usize,
        len: usize,
    },
}

impl<'a> StreamEvent<'a> {
    pub const fn offset(self) -> usize {
        match self {
            Self::Record { offset, .. }
            | Self::Garbage { offset, .. }
            | Self::Invalid { offset, .. }
            | Self::Truncated { offset, .. } => offset,
        }
    }

    /// Number of input bytes consumed by this event.
    pub const fn len(self) -> usize {
        match self {
            Self::Record { record, .. } => record.encoded_len(),
            Self::Garbage { len, .. } | Self::Invalid { len, .. } | Self::Truncated { len, .. } => {
                len
            }
        }
    }
}

/// Allocation-free decoder for concatenated MLGR records and damaged input.
///
/// The decoder borrows the input and returns borrowed records. At a magic
/// boundary it uses the payload length to bound the candidate. Complete bad
/// candidates are skipped by their declared length when possible. If a later
/// magic lies inside a bad candidate, recovery ends at that magic instead of
/// trusting its corrupted length.
/// An incomplete candidate with no later magic produces one `Truncated` event
/// and ends the stream; a later magic is recovered as a new candidate. No
/// bytes are invented or allocated.
pub struct StreamDecoder<'a> {
    bytes: &'a [u8],
    offset: usize,
}

impl<'a> StreamDecoder<'a> {
    pub const fn new(bytes: &'a [u8]) -> Self {
        Self { bytes, offset: 0 }
    }

    /// Byte offset of the next unconsumed input.
    pub const fn offset(&self) -> usize {
        self.offset
    }

    /// Returns the next event, or `None` after EOF.
    pub fn next_event(&mut self) -> Option<StreamEvent<'a>> {
        if self.offset == self.bytes.len() {
            return None;
        }
        let start = self.offset;
        let bytes = &self.bytes[start..];

        if bytes.len() < MAGIC.len() || bytes[..MAGIC.len()] != MAGIC {
            if let Some(relative) = find_magic(bytes, 1) {
                self.offset = start + relative;
                return Some(StreamEvent::Garbage {
                    offset: start,
                    len: relative,
                });
            }
            if let Some(relative) = partial_magic_suffix(bytes) {
                if relative != 0 {
                    self.offset = start + relative;
                    return Some(StreamEvent::Garbage {
                        offset: start,
                        len: relative,
                    });
                }
            }
            self.offset = self.bytes.len();
            let event = if is_partial_magic(bytes) {
                StreamEvent::Truncated {
                    offset: start,
                    len: bytes.len(),
                }
            } else {
                StreamEvent::Garbage {
                    offset: start,
                    len: bytes.len(),
                }
            };
            return Some(event);
        }

        // Even an empty payload needs a header and a two-byte checksum.
        if bytes.len() < HEADER_LEN + CHECKSUM_LEN {
            if let Some(relative) = find_magic(bytes, 1) {
                self.offset = start + relative;
                return Some(StreamEvent::Invalid {
                    offset: start,
                    len: relative,
                    error: DecodeError::Truncated,
                });
            }
            self.offset = self.bytes.len();
            return Some(StreamEvent::Truncated {
                offset: start,
                len: bytes.len(),
            });
        }

        if bytes[4] != VERSION {
            return Some(self.reject_header(start, DecodeError::UnsupportedVersion));
        }
        let payload_len = bytes[5] as usize;
        if payload_len > MAX_PAYLOAD_LEN {
            return Some(self.reject_header(start, DecodeError::PayloadTooLarge));
        }
        let record_len = HEADER_LEN + payload_len + CHECKSUM_LEN;
        if bytes.len() < record_len {
            if let Some(relative) = find_magic(bytes, 1) {
                self.offset = start + relative;
                return Some(StreamEvent::Invalid {
                    offset: start,
                    len: relative,
                    error: DecodeError::Truncated,
                });
            }
            self.offset = self.bytes.len();
            return Some(StreamEvent::Truncated {
                offset: start,
                len: bytes.len(),
            });
        }

        match Record::decode(&bytes[..record_len]) {
            Ok(record) => {
                self.offset = start + record_len;
                Some(StreamEvent::Record {
                    offset: start,
                    record,
                })
            }
            Err(error) => {
                if let Some(relative) = find_magic(bytes, 1) {
                    if relative < record_len {
                        self.offset = start + relative;
                        return Some(StreamEvent::Invalid {
                            offset: start,
                            len: relative,
                            error,
                        });
                    }
                }
                self.offset = start + record_len;
                Some(StreamEvent::Invalid {
                    offset: start,
                    len: record_len,
                    error,
                })
            }
        }
    }

    fn reject_header(&mut self, start: usize, error: DecodeError) -> StreamEvent<'a> {
        let bytes = &self.bytes[start..];
        if let Some(relative) = find_magic(bytes, 1) {
            self.offset = start + relative;
            StreamEvent::Invalid {
                offset: start,
                len: relative,
                error,
            }
        } else {
            if let Some(relative) = partial_magic_suffix(bytes) {
                if relative != 0 {
                    self.offset = start + relative;
                    return StreamEvent::Invalid {
                        offset: start,
                        len: relative,
                        error,
                    };
                }
            }
            self.offset = self.bytes.len();
            StreamEvent::Invalid {
                offset: start,
                len: bytes.len(),
                error,
            }
        }
    }
}

impl<'a> Iterator for StreamDecoder<'a> {
    type Item = StreamEvent<'a>;

    fn next(&mut self) -> Option<Self::Item> {
        self.next_event()
    }
}

/// Starts decoding a borrowed MLGR stream.
pub fn decode_stream(bytes: &[u8]) -> StreamDecoder<'_> {
    StreamDecoder::new(bytes)
}

fn find_magic(bytes: &[u8], start: usize) -> Option<usize> {
    let mut index = start;
    while index <= bytes.len() && bytes.len() - index >= MAGIC.len() {
        if bytes[index..index + MAGIC.len()] == MAGIC {
            return Some(index);
        }
        index += 1;
    }
    None
}

fn is_partial_magic(bytes: &[u8]) -> bool {
    !bytes.is_empty() && bytes.len() < MAGIC.len() && bytes == &MAGIC[..bytes.len()]
}

/// Returns the start of a final proper prefix of magic, if present.
fn partial_magic_suffix(bytes: &[u8]) -> Option<usize> {
    let maximum = bytes.len().min(MAGIC.len() - 1);
    let mut length = maximum;
    while length > 0 {
        if bytes[bytes.len() - length..] == MAGIC[..length] {
            return Some(bytes.len() - length);
        }
        length -= 1;
    }
    None
}

/// Validation failures while constructing or encoding a record.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum EncodeError {
    ZeroRunId,
    PayloadTooLarge,
    BufferTooSmall,
    LengthOverflow,
}

/// Validation failures while decoding a record.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DecodeError {
    Truncated,
    TrailingBytes,
    BadMagic,
    UnsupportedVersion,
    ZeroRunId,
    InvalidUtf8,
    PayloadTooLarge,
    BadChecksum,
    LengthOverflow,
}

/// Writes a complete encoded record to a caller-owned sink.
///
/// This adapter handles short writes and invalid write counts without allocating.
/// The sink may be serial, storage, or another diagnostic destination.
pub struct LogSink<W> {
    writer: W,
}

impl<W> LogSink<W> {
    pub const fn new(writer: W) -> Self {
        Self { writer }
    }

    pub fn writer(&self) -> &W {
        &self.writer
    }

    pub fn writer_mut(&mut self) -> &mut W {
        &mut self.writer
    }

    pub fn into_inner(self) -> W {
        self.writer
    }

    /// Encodes and writes one record, returning its byte length on success.
    pub fn write_record(
        &mut self,
        record: Record<'_>,
        buffer: &mut [u8],
    ) -> Result<usize, LogWriteError<W::Error>>
    where
        W: crate::Diagnostic,
    {
        let length = record.encode(buffer).map_err(LogWriteError::Encode)?;
        crate::Diagnostic::write_all(&mut self.writer, &buffer[..length])
            .map_err(LogWriteError::Diagnostic)?;
        Ok(length)
    }
}

/// Encoding, decoding-sink, or device failures from [`LogSink::write_record`].
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum LogWriteError<E> {
    Encode(EncodeError),
    Diagnostic(crate::DiagnosticError<E>),
}

fn read_u16(bytes: &[u8]) -> u16 {
    u16::from_be_bytes([bytes[0], bytes[1]])
}

fn read_u32(bytes: &[u8]) -> u32 {
    u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]])
}

fn read_u64(bytes: &[u8]) -> u64 {
    u64::from_be_bytes([
        bytes[0], bytes[1], bytes[2], bytes[3], bytes[4], bytes[5], bytes[6], bytes[7],
    ])
}

/// CRC-16/CCITT-FALSE: polynomial `0x1021`, initial value `0xffff`.
pub const fn checksum(bytes: &[u8]) -> u16 {
    let mut crc = 0xffffu16;
    let mut index = 0;
    while index < bytes.len() {
        crc ^= (bytes[index] as u16) << 8;
        let mut bit = 0;
        while bit < 8 {
            crc = if crc & 0x8000 != 0 {
                (crc << 1) ^ 0x1021
            } else {
                crc << 1
            };
            bit += 1;
        }
        index += 1;
    }
    crc
}

#[cfg(test)]
mod tests {
    extern crate std;

    use super::*;
    use crate::{Diagnostic, DiagnosticError};

    fn record(payload: &'static str) -> Record<'static> {
        Record::new(0x0102_0304, u64::MAX - 1, 7, 1_234_567, 42, payload).unwrap()
    }

    fn encoded(payload: &'static str) -> ([u8; HEADER_LEN + MAX_PAYLOAD_LEN + CHECKSUM_LEN], usize) {
        let mut bytes = [0; HEADER_LEN + MAX_PAYLOAD_LEN + CHECKSUM_LEN];
        let length = record(payload).encode(&mut bytes).unwrap();
        (bytes, length)
    }

    #[test]
    fn valid_records_round_trip_all_fields() {
        let (bytes, length) = encoded("boot \u{2603}");
        let decoded = Record::decode(&bytes[..length]).unwrap();
        assert_eq!(decoded.run_id(), 0x0102_0304);
        assert_eq!(decoded.sequence(), u64::MAX - 1);
        assert_eq!(decoded.stage(), 7);
        assert_eq!(decoded.elapsed_micros(), 1_234_567);
        assert_eq!(decoded.error_code(), 42);
        assert_eq!(decoded.payload(), "boot \u{2603}");
        assert_eq!(decoded.encoded_len(), length);
        assert_eq!(checksum(b"123456789"), 0x29b1);
    }

    #[test]
    fn empty_and_maximum_payloads_are_supported() {
        for payload in ["", "x"] {
            let (bytes, length) = encoded(payload);
            assert_eq!(Record::decode(&bytes[..length]).unwrap().payload(), payload);
        }

        let payload = "x".repeat(MAX_PAYLOAD_LEN);
        let mut bytes = [0; HEADER_LEN + MAX_PAYLOAD_LEN + CHECKSUM_LEN];
        let record = Record::new(1, 0, 0, 0, 0, &payload).unwrap();
        let length = record.encode(&mut bytes).unwrap();
        assert_eq!(length, HEADER_LEN + MAX_PAYLOAD_LEN + CHECKSUM_LEN);
        assert_eq!(Record::decode(&bytes).unwrap().payload(), payload);
    }

    #[test]
    fn truncation_and_trailing_bytes_are_rejected() {
        let (bytes, length) = encoded("abc");
        for truncated in 0..length {
            assert_eq!(
                Record::decode(&bytes[..truncated]),
                Err(DecodeError::Truncated)
            );
        }

        let mut trailing = bytes;
        trailing[length] = 0;
        assert_eq!(
            Record::decode(&trailing[..length + 1]),
            Err(DecodeError::TrailingBytes)
        );
    }

    #[test]
    fn bad_magic_version_and_checksum_are_rejected() {
        let (mut bytes, length) = encoded("abc");
        bytes[0] ^= 1;
        assert_eq!(
            Record::decode(&bytes[..length]),
            Err(DecodeError::BadMagic)
        );

        let (mut bytes, length) = encoded("abc");
        bytes[4] = VERSION + 1;
        assert_eq!(
            Record::decode(&bytes[..length]),
            Err(DecodeError::UnsupportedVersion)
        );

        let (mut bytes, length) = encoded("abc");
        bytes[HEADER_LEN] ^= 1;
        assert_eq!(
            Record::decode(&bytes[..length]),
            Err(DecodeError::BadChecksum)
        );

        let (mut bytes, length) = encoded("abc");
        bytes[length - 1] ^= 1;
        assert_eq!(
            Record::decode(&bytes[..length]),
            Err(DecodeError::BadChecksum)
        );
    }

    #[test]
    fn zero_run_id_is_rejected_by_encode_and_decode() {
        assert_eq!(
            Record::new(0, 0, 0, 0, 0, ""),
            Err(EncodeError::ZeroRunId)
        );

        let (mut bytes, length) = encoded("abc");
        bytes[6..10].fill(0);
        let checksum = checksum(&bytes[..length - CHECKSUM_LEN]);
        bytes[length - CHECKSUM_LEN..length].copy_from_slice(&checksum.to_be_bytes());
        assert_eq!(
            Record::decode(&bytes[..length]),
            Err(DecodeError::ZeroRunId)
        );
    }

    #[test]
    fn invalid_utf8_is_rejected_after_checksum_validation() {
        let (mut bytes, length) = encoded("x");
        bytes[HEADER_LEN] = 0xff;
        let checksum = checksum(&bytes[..length - CHECKSUM_LEN]);
        bytes[length - CHECKSUM_LEN..length].copy_from_slice(&checksum.to_be_bytes());
        assert_eq!(
            Record::decode(&bytes[..length]),
            Err(DecodeError::InvalidUtf8)
        );
    }

    #[test]
    fn oversized_payloads_are_rejected() {
        let payload = "x".repeat(MAX_PAYLOAD_LEN + 1);
        assert_eq!(
            Record::new(1, 0, 0, 0, 0, &payload),
            Err(EncodeError::PayloadTooLarge)
        );

        let (mut bytes, length) = encoded("");
        bytes[5] = (MAX_PAYLOAD_LEN + 1) as u8;
        assert_eq!(
            Record::decode(&bytes[..length]),
            Err(DecodeError::PayloadTooLarge)
        );
    }

    #[test]
    fn sequence_and_run_id_boundaries_are_preserved() {
        for run_id in [1, u32::MAX] {
            for sequence in [0, 1, u64::MAX] {
                let record = Record::new(run_id, sequence, u8::MAX, u64::MAX, u32::MAX, "").unwrap();
                let mut bytes = [0; HEADER_LEN + CHECKSUM_LEN];
                let length = record.encode(&mut bytes).unwrap();
                let decoded = Record::decode(&bytes[..length]).unwrap();
                assert_eq!(decoded.run_id(), run_id);
                assert_eq!(decoded.sequence(), sequence);
                assert_eq!(decoded.stage(), u8::MAX);
                assert_eq!(decoded.elapsed_micros(), u64::MAX);
                assert_eq!(decoded.error_code(), u32::MAX);
            }
        }
    }

    #[test]
    fn encode_checks_capacity_before_writing() {
        let mut bytes = [0xa5; HEADER_LEN + 4];
        let original = bytes;
        assert_eq!(
            record("abc").encode(&mut bytes),
            Err(EncodeError::BufferTooSmall)
        );
        assert_eq!(bytes, original);
    }

    fn stream_record(run_id: u32, sequence: u64, payload: &'static str) -> Record<'static> {
        Record::new(run_id, sequence, 9, 5_000, 0, payload).unwrap()
    }

    fn append_record(
        bytes: &mut [u8],
        offset: usize,
        run_id: u32,
        sequence: u64,
        payload: &'static str,
    ) -> usize {
        let mut writer = StreamWriter::with_len(bytes, offset).unwrap();
        writer
            .append(stream_record(run_id, sequence, payload))
            .unwrap()
    }

    #[test]
    fn stream_writer_appends_concatenated_records_without_overwriting() {
        let mut bytes = [0xa5; 2 * MAX_RECORD_LEN];
        let first_len = append_record(&mut bytes, 0, 1, 0, "boot");
        let mut writer = StreamWriter::with_len(&mut bytes, first_len).unwrap();
        assert_eq!(writer.remaining(), 2 * MAX_RECORD_LEN - first_len);
        let second_len = writer
            .append(stream_record(2, u64::MAX, "snowman \u{2603}"))
            .unwrap();
        assert_eq!(writer.len(), first_len + second_len);
        assert_eq!(writer.remaining(), 2 * MAX_RECORD_LEN - writer.len());

        let records: [Record<'_>; 2] = decode_stream(writer.as_bytes())
            .map(|event| match event {
                StreamEvent::Record { record, .. } => record,
                other => panic!("unexpected stream event: {other:?}"),
            })
            .collect::<std::vec::Vec<_>>()
            .try_into()
            .unwrap();
        assert_eq!(records[0].run_id(), 1);
        assert_eq!(records[0].sequence(), 0);
        assert_eq!(records[0].payload(), "boot");
        assert_eq!(records[1].run_id(), 2);
        assert_eq!(records[1].sequence(), u64::MAX);
        assert_eq!(records[1].payload(), "snowman \u{2603}");
        assert!(writer.as_bytes()[writer.len()..]
            .iter()
            .all(|byte| *byte == 0xa5));
    }

    #[test]
    fn stream_writer_rejects_partial_append_without_mutating_prefix() {
        let mut bytes = [0xa5; 64];
        let first_len = append_record(&mut bytes, 0, 1, 0, "first");
        let original = bytes;
        let mut writer = StreamWriter::with_len(&mut bytes, first_len).unwrap();
        assert_eq!(
            writer.append(stream_record(2, 1, "too large for remaining buffer")),
            Err(EncodeError::BufferTooSmall)
        );
        assert_eq!(writer.len(), first_len);
        assert_eq!(writer.as_bytes(), &original[..first_len]);
        assert!(writer.as_bytes()[first_len..]
            .iter()
            .all(|byte| *byte == 0xa5));
        let capacity = bytes.len();
        assert!(StreamWriter::with_len(&mut bytes, capacity + 1).is_err());
    }

    #[test]
    fn stream_decodes_records_and_preserves_run_sequence_metadata() {
        let mut bytes = [0; 2 * MAX_RECORD_LEN];
        let first_len = append_record(&mut bytes, 0, 0x0102_0304, 7, "one");
        let second_len = {
            let mut writer = StreamWriter::with_len(&mut bytes, first_len).unwrap();
            writer.append(stream_record(0x0102_0304, 8, "two")).unwrap()
        };
        let events: std::vec::Vec<_> = decode_stream(&bytes[..first_len + second_len]).collect();
        assert_eq!(events.len(), 2);
        match events[0] {
            StreamEvent::Record { offset, record } => {
                assert_eq!(offset, 0);
                assert_eq!(record.run_id(), 0x0102_0304);
                assert_eq!(record.sequence(), 7);
                assert_eq!(record.stage(), 9);
                assert_eq!(record.elapsed_micros(), 5_000);
                assert_eq!(record.error_code(), 0);
                assert_eq!(record.payload(), "one");
            }
            other => panic!("unexpected event: {other:?}"),
        }
        match events[1] {
            StreamEvent::Record { offset, record } => {
                assert_eq!(offset, first_len);
                assert_eq!(record.run_id(), 0x0102_0304);
                assert_eq!(record.sequence(), 8);
                assert_eq!(record.payload(), "two");
            }
            other => panic!("unexpected event: {other:?}"),
        }
    }

    #[test]
    fn stream_reports_garbage_and_recovers_at_next_magic() {
        let mut bytes = [0; MAX_RECORD_LEN * 2 + 5];
        let first_len = append_record(&mut bytes, 3, 1, 1, "ok");
        bytes[..3].copy_from_slice(b"bad");
        let mut writer = StreamWriter::with_len(&mut bytes, 3 + first_len).unwrap();
        writer.append(stream_record(2, 2, "after")).unwrap();
        let events: std::vec::Vec<_> = decode_stream(writer.as_bytes()).collect();
        assert_eq!(events[0], StreamEvent::Garbage { offset: 0, len: 3 });
        match events[1] {
            StreamEvent::Record { offset, record } => {
                assert_eq!(offset, 3);
                assert_eq!(record.payload(), "ok");
            }
            other => panic!("unexpected event: {other:?}"),
        }
        match events[2] {
            StreamEvent::Record { offset, record } => {
                assert_eq!(offset, 3 + first_len);
                assert_eq!(record.payload(), "after");
            }
            other => panic!("unexpected event: {other:?}"),
        }
    }

    #[test]
    fn stream_reports_bad_checksum_and_continues() {
        let mut bytes = [0; 2 * MAX_RECORD_LEN];
        let first_len = append_record(&mut bytes, 0, 1, 1, "bad crc");
        bytes[HEADER_LEN] ^= 1;
        let mut writer = StreamWriter::with_len(&mut bytes, first_len).unwrap();
        writer.append(stream_record(2, 2, "good")).unwrap();
        let events: std::vec::Vec<_> = decode_stream(writer.as_bytes()).collect();
        assert_eq!(
            events[0],
            StreamEvent::Invalid {
                offset: 0,
                len: first_len,
                error: DecodeError::BadChecksum,
            }
        );
        assert!(matches!(
            events[1],
            StreamEvent::Record { record, .. } if record.payload() == "good"
        ));
    }

    #[test]
    fn stream_recovers_after_invalid_header_without_trusting_length() {
        let mut bytes = [0; 2 * MAX_RECORD_LEN];
        let first_len = append_record(&mut bytes, 0, 1, 1, "bad version");
        bytes[4] = VERSION + 1;
        let mut writer = StreamWriter::with_len(&mut bytes, 2 + first_len).unwrap();
        writer.append(stream_record(2, 2, "good")).unwrap();
        let events: std::vec::Vec<_> = decode_stream(writer.as_bytes()).collect();
        assert!(matches!(
            events[0],
            StreamEvent::Invalid {
                error: DecodeError::UnsupportedVersion,
                ..
            }
        ));
        assert!(matches!(
            events[1],
            StreamEvent::Record { record, .. } if record.payload() == "good"
        ));
    }

    #[test]
    fn stream_recovers_when_bad_length_precedes_next_record() {
        let mut bytes = [0; 2 * MAX_RECORD_LEN];
        let first_len = append_record(&mut bytes, 0, 1, 1, "bad");
        let second_len = append_record(&mut bytes, first_len, 2, 2, "good");
        bytes[5] = 10;
        let events: std::vec::Vec<_> = decode_stream(&bytes[..first_len + second_len]).collect();
        assert!(matches!(
            events[0],
            StreamEvent::Invalid { len, error: DecodeError::BadChecksum, .. } if len == first_len
        ));
        assert!(matches!(
            events[1],
            StreamEvent::Record { record, .. } if record.payload() == "good"
        ));
    }

    #[test]
    fn stream_arbitrary_inputs_make_progress_without_panicking() {
        let mut bytes = [0; 512];
        let mut state = 0x4d4c_4752u32;
        for length in 0..=bytes.len() {
            for _ in 0..8 {
                for byte in &mut bytes {
                    state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                    *byte = (state >> 24) as u8;
                }
                let mut offset = 0;
                for event in decode_stream(&bytes[..length]) {
                    assert_eq!(event.offset(), offset);
                    assert!(event.len() > 0);
                    offset += event.len();
                    assert!(offset <= length);
                }
                assert_eq!(offset, length);
            }
        }
    }

    #[test]
    fn stream_distinguishes_torn_header_payload_and_checksum() {
        let (mut bytes, length) = encoded("torn payload");
        for truncated in 0..length {
            let events: std::vec::Vec<_> = decode_stream(&bytes[..truncated]).collect();
            if truncated == 0 {
                assert!(events.is_empty());
                continue;
            }
            assert_eq!(events.len(), 1, "truncated length {truncated}");
            assert!(
                matches!(
                    events[0],
                    StreamEvent::Truncated { offset: 0, len } if len == truncated
                ),
                "truncated length {truncated}: {:?}",
                events[0]
            );
        }

        bytes[length - 1] ^= 1;
        let events: std::vec::Vec<_> = decode_stream(&bytes[..length]).collect();
        assert_eq!(events.len(), 1);
        assert!(matches!(
            events[0],
            StreamEvent::Invalid {
                error: DecodeError::BadChecksum,
                ..
            }
        ));
    }

    #[test]
    fn stream_handles_trailing_garbage_and_partial_magic() {
        let (bytes, length) = encoded("ok");
        let mut stream = [0; MAX_RECORD_LEN + 4];
        stream[..length].copy_from_slice(&bytes[..length]);
        stream[length..length + 3].copy_from_slice(b"jun");
        stream[length + 3] = b'M';
        let events: std::vec::Vec<_> = decode_stream(&stream[..length + 4]).collect();
        assert_eq!(events.len(), 3);
        assert_eq!(
            events[1],
            StreamEvent::Garbage {
                offset: length,
                len: 3
            }
        );
        assert_eq!(
            events[2],
            StreamEvent::Truncated {
                offset: length + 3,
                len: 1
            }
        );

        let events: std::vec::Vec<_> = decode_stream(b"not an mlgr stream").collect();
        assert_eq!(events, [StreamEvent::Garbage { offset: 0, len: 18 }]);
    }

    #[test]
    fn stream_never_consumes_zero_bytes() {
        let mut decoder = StreamDecoder::new(b"garbage");
        let event = decoder.next_event().unwrap();
        assert!(event.len() > 0);
        assert!(decoder.next_event().is_none());
    }

    struct ShortWriter {
        limit: usize,
        bytes: [u8; 64],
        len: usize,
    }

    impl Default for ShortWriter {
        fn default() -> Self {
            Self {
                limit: 0,
                bytes: [0; 64],
                len: 0,
            }
        }
    }

    impl Diagnostic for ShortWriter {
        type Error = ();

        fn write(&mut self, bytes: &[u8]) -> Result<usize, Self::Error> {
            let count = self.limit.min(bytes.len());
            self.bytes[self.len..self.len + count].copy_from_slice(&bytes[..count]);
            self.len += count;
            Ok(count)
        }
    }

    #[test]
    fn sink_handles_partial_writes_and_propagates_errors() {
        let mut sink = LogSink::new(ShortWriter {
            limit: 2,
            ..ShortWriter::default()
        });
        let mut buffer = [0; HEADER_LEN + 5];
        let length = sink.write_record(record("abc"), &mut buffer).unwrap();
        assert_eq!(length, HEADER_LEN + 3 + CHECKSUM_LEN);
        assert_eq!(&sink.writer().bytes[..sink.writer().len], &buffer[..length]);

        let mut zero = LogSink::new(ShortWriter::default());
        assert_eq!(
            zero.write_record(record("abc"), &mut buffer),
            Err(LogWriteError::Diagnostic(DiagnosticError::WriteZero))
        );

        let mut small = LogSink::new(ShortWriter::default());
        assert_eq!(
            small.write_record(record("abc"), &mut [0; 2]),
            Err(LogWriteError::Encode(EncodeError::BufferTooSmall))
        );
    }
}
