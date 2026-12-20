pub const USER_IMAGE_START: u64 = 0x400000;
pub const USER_STACK_TOP: u64 = 0x800000;
pub const MAX_MESSAGES: usize = 32;
pub const MAX_MESSAGE_BYTES: usize = 4096;

const ELF_HEADER_SIZE: usize = 64;
const PROGRAM_HEADER_SIZE: usize = 56;
const CODE_OFFSET: usize = 256;
const START_CODE_SIZE: usize = 10;
const MESSAGE_CODE_SIZE: usize = 27;
const EXIT_CODE_SIZE: usize = 8;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CompileError {
    InvalidUtf8,
    ExpectedMain,
    ExpectedPrint,
    ExpectedString,
    ExpectedSemicolon,
    TrailingInput,
    TooManyMessages,
    MessageTooLong,
    OutputTooSmall,
}

#[derive(Clone, Copy)]
struct Message {
    start: usize,
    end: usize,
    decoded_len: usize,
}

impl Message {
    const EMPTY: Self = Self {
        start: 0,
        end: 0,
        decoded_len: 0,
    };
}

struct Program {
    messages: [Message; MAX_MESSAGES],
    message_count: usize,
}

struct Parser<'a> {
    source: &'a [u8],
    position: usize,
}

impl<'a> Parser<'a> {
    fn new(source: &'a [u8]) -> Self {
        Self {
            source,
            position: 0,
        }
    }

    fn skip_whitespace(&mut self) {
        while self.position < self.source.len()
            && matches!(self.source[self.position], b' ' | b'\t' | b'\r' | b'\n')
        {
            self.position += 1;
        }
    }

    fn keyword(&mut self, keyword: &[u8], error: CompileError) -> Result<(), CompileError> {
        self.skip_whitespace();
        let remaining = self.source.get(self.position..).ok_or(error)?;
        if !remaining.starts_with(keyword) {
            return Err(error);
        }
        let end = self.position + keyword.len();
        if end < self.source.len() && is_identifier_byte(self.source[end]) {
            return Err(error);
        }
        self.position = end;
        Ok(())
    }

    fn byte(&mut self, expected: u8, error: CompileError) -> Result<(), CompileError> {
        self.skip_whitespace();
        let actual = self.source.get(self.position).ok_or(error)?;
        if *actual != expected {
            return Err(error);
        }
        self.position += 1;
        Ok(())
    }

    fn consume_byte(&mut self, expected: u8) -> bool {
        self.skip_whitespace();
        if self.source.get(self.position) == Some(&expected) {
            self.position += 1;
            true
        } else {
            false
        }
    }

    fn string(&mut self) -> Result<Message, CompileError> {
        self.byte(b'"', CompileError::ExpectedString)?;
        let start = self.position;
        let mut decoded_len = 0usize;
        while self.position < self.source.len() {
            match self.source[self.position] {
                b'"' => {
                    let message = Message {
                        start,
                        end: self.position,
                        decoded_len,
                    };
                    self.position += 1;
                    return Ok(message);
                }
                b'\\' => {
                    self.position += 1;
                    let escaped = *self
                        .source
                        .get(self.position)
                        .ok_or(CompileError::ExpectedString)?;
                    if !matches!(escaped, b'n' | b'r' | b't' | b'\\' | b'"') {
                        return Err(CompileError::ExpectedString);
                    }
                    decoded_len += 1;
                    self.position += 1;
                }
                _ => {
                    decoded_len += 1;
                    self.position += 1;
                }
            }
            if decoded_len > MAX_MESSAGE_BYTES {
                return Err(CompileError::MessageTooLong);
            }
        }
        Err(CompileError::ExpectedString)
    }
}

fn is_identifier_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_'
}

fn parse(source: &[u8]) -> Result<Program, CompileError> {
    let mut parser = Parser::new(source);
    parser.keyword(b"fn", CompileError::ExpectedMain)?;
    parser.keyword(b"main", CompileError::ExpectedMain)?;
    parser.byte(b'(', CompileError::ExpectedMain)?;
    parser.byte(b')', CompileError::ExpectedMain)?;
    parser.byte(b'{', CompileError::ExpectedMain)?;

    let mut messages = [Message::EMPTY; MAX_MESSAGES];
    let mut message_count = 0usize;
    loop {
        if parser.consume_byte(b'}') {
            break;
        }
        if message_count == MAX_MESSAGES {
            return Err(CompileError::TooManyMessages);
        }
        parser.keyword(b"print", CompileError::ExpectedPrint)?;
        parser.byte(b'(', CompileError::ExpectedPrint)?;
        messages[message_count] = parser.string()?;
        message_count += 1;
        parser.byte(b')', CompileError::ExpectedPrint)?;
        parser.byte(b';', CompileError::ExpectedSemicolon)?;
    }
    parser.skip_whitespace();
    if parser.position != source.len() {
        return Err(CompileError::TrailingInput);
    }
    Ok(Program {
        messages,
        message_count,
    })
}

fn align16(value: usize) -> Option<usize> {
    value.checked_add(15).map(|value| value & !15)
}

fn put_u16(output: &mut [u8], offset: usize, value: u16) {
    output[offset..offset + 2].copy_from_slice(&value.to_le_bytes());
}

fn put_u32(output: &mut [u8], offset: usize, value: u32) {
    output[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
}

fn put_u64(output: &mut [u8], offset: usize, value: u64) {
    output[offset..offset + 8].copy_from_slice(&value.to_le_bytes());
}

fn write_message(
    output: &mut [u8],
    source: &[u8],
    message: Message,
    destination: usize,
) -> usize {
    let mut read = message.start;
    let mut written = destination;
    while read < message.end {
        let byte = source[read];
        read += 1;
        let decoded = if byte == b'\\' {
            let escaped = source[read];
            read += 1;
            match escaped {
                b'n' => b'\n',
                b'r' => b'\r',
                b't' => b'\t',
                b'\\' => b'\\',
                b'"' => b'"',
                _ => escaped,
            }
        } else {
            byte
        };
        output[written] = decoded;
        written += 1;
    }
    written - destination
}

pub fn compile(source: &[u8], output: &mut [u8]) -> Result<usize, CompileError> {
    if core::str::from_utf8(source).is_err() {
        return Err(CompileError::InvalidUtf8);
    }
    let program = parse(source)?;
    let code_size = START_CODE_SIZE
        .checked_add(MESSAGE_CODE_SIZE.checked_mul(program.message_count).ok_or(
            CompileError::OutputTooSmall,
        )?)
        .and_then(|size| size.checked_add(EXIT_CODE_SIZE))
        .ok_or(CompileError::OutputTooSmall)?;
    let data_start = align16(CODE_OFFSET + code_size).ok_or(CompileError::OutputTooSmall)?;
    let mut message_offsets = [0usize; MAX_MESSAGES];
    let mut next = data_start;
    for index in 0..program.message_count {
        let message = program.messages[index];
        message_offsets[index] = next;
        next = next
            .checked_add(message.decoded_len)
            .ok_or(CompileError::OutputTooSmall)?;
    }
    let total_size = align16(next).ok_or(CompileError::OutputTooSmall)?;
    if output.len() < total_size {
        return Err(CompileError::OutputTooSmall);
    }
    for byte in &mut output[..total_size] {
        *byte = 0;
    }

    output[0..4].copy_from_slice(b"\x7fELF");
    output[4] = 2;
    output[5] = 1;
    output[6] = 1;
    put_u16(output, 16, 2);
    put_u16(output, 18, 62);
    put_u32(output, 20, 1);
    put_u64(output, 24, USER_IMAGE_START + CODE_OFFSET as u64);
    put_u64(output, 32, ELF_HEADER_SIZE as u64);
    put_u16(output, 52, ELF_HEADER_SIZE as u16);
    put_u16(output, 54, PROGRAM_HEADER_SIZE as u16);
    put_u16(output, 56, 1);
    put_u16(output, 58, ELF_HEADER_SIZE as u16);

    put_u32(output, 64, 1);
    put_u32(output, 68, 5);
    put_u64(output, 72, 0);
    put_u64(output, 80, USER_IMAGE_START);
    put_u64(output, 88, USER_IMAGE_START);
    put_u64(output, 96, total_size as u64);
    put_u64(output, 104, total_size as u64);
    put_u64(output, 112, 0x1000);

    let mut code = CODE_OFFSET;
    output[code] = 0x48;
    output[code + 1] = 0xbc;
    put_u64(output, code + 2, USER_STACK_TOP);
    code += START_CODE_SIZE;
    for index in 0..program.message_count {
        let message = program.messages[index];
        let address = USER_IMAGE_START + message_offsets[index] as u64;
        output[code] = 0x48;
        output[code + 1] = 0xbf;
        put_u64(output, code + 2, address);
        code += 10;
        output[code] = 0x48;
        output[code + 1] = 0xbe;
        put_u64(output, code + 2, message.decoded_len as u64);
        code += 10;
        output[code] = 0xb8;
        put_u32(output, code + 1, 22);
        code += 5;
        output[code] = 0xcd;
        output[code + 1] = 0x80;
        code += 2;
    }
    output[code..code + EXIT_CODE_SIZE].copy_from_slice(&[
        0x31, 0xc0, 0x31, 0xff, 0xcd, 0x80, 0xeb, 0xfe,
    ]);

    for index in 0..program.message_count {
        let message = program.messages[index];
        let written = write_message(
            output,
            source,
            message,
            message_offsets[index],
        );
        if written != message.decoded_len {
            return Err(CompileError::OutputTooSmall);
        }
    }
    Ok(total_size)
}

pub fn error_message(error: CompileError) -> &'static str {
    match error {
        CompileError::InvalidUtf8 => "source is not UTF-8",
        CompileError::ExpectedMain => "expected fn main()",
        CompileError::ExpectedPrint => "expected print(...)",
        CompileError::ExpectedString => "expected a valid string literal",
        CompileError::ExpectedSemicolon => "expected ';' after print",
        CompileError::TrailingInput => "unexpected input after main",
        CompileError::TooManyMessages => "too many print statements",
        CompileError::MessageTooLong => "string exceeds 4096 bytes",
        CompileError::OutputTooSmall => "output image is too large",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compiles_multiple_prints_and_escapes() {
        let source = b"fn main() { print(\"Hello\\n\"); print(\"\\\"\"); }";
        let mut output = [0u8; 4096];
        let length = compile(source, &mut output).unwrap();
        assert_eq!(&output[..4], b"\x7fELF");
        assert_eq!(u64::from_le_bytes(output[24..32].try_into().unwrap()), USER_IMAGE_START + 256);
        assert!(output[..length].windows(6).any(|window| window == b"Hello\n"));
        assert!(output[..length].windows(1).any(|window| window == b"\""));
    }

    #[test]
    fn rejects_invalid_syntax_and_small_outputs() {
        let mut output = [0u8; 4096];
        assert_eq!(
            compile(b"fn main() { print(\"missing semicolon\") }", &mut output),
            Err(CompileError::ExpectedSemicolon)
        );
        assert_eq!(
            compile(b"fn main() { print(\"unterminated); }", &mut output),
            Err(CompileError::ExpectedString)
        );
        assert_eq!(
            compile(b"fn main() { print(\"x\"); }", &mut [0u8; 32]),
            Err(CompileError::OutputTooSmall)
        );
    }

    #[test]
    fn generated_segment_covers_code_and_messages() {
        let source = b"fn main(){print(\"hello\");}";
        let mut output = [0u8; 4096];
        let length = compile(source, &mut output).unwrap();
        assert_eq!(u64::from_le_bytes(output[96..104].try_into().unwrap()), length as u64);
        assert_eq!(u64::from_le_bytes(output[104..112].try_into().unwrap()), length as u64);
        assert!(length > CODE_OFFSET);
    }
}
