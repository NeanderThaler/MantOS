//! Allocation-free, fixed-layout diagnostic records for offline inspection.
//!
//! A record is exactly [`HEADER_LEN`] bytes of header followed by its UTF-8
//! payload and a two-byte integrity checksum. All integer fields are big-endian.
//! The checksum is CRC-16/CCITT-FALSE over every preceding record byte. Encoding
//! borrows the payload; decoding borrows it from the input record. Neither API
//! allocates or performs I/O.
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
