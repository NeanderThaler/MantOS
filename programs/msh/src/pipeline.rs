pub const MAX_STAGES: usize = 8;

#[derive(Clone, Copy, Eq, PartialEq)]
enum Kind {
    Word,
    Pipe,
    Input,
    Output,
    Append,
}

#[derive(Clone, Copy)]
struct Token<'a> {
    kind: Kind,
    start: usize,
    end: usize,
    text: &'a [u8],
}

#[derive(Debug)]
pub struct Stage<'a> {
    pub command: &'a [u8],
    pub input: Option<&'a [u8]>,
    pub output: Option<&'a [u8]>,
    pub append: bool,
}

impl<'a> Stage<'a> {
    const EMPTY: Self = Self { command: b"", input: None, output: None, append: false };
}

#[derive(Debug)]
pub struct Pipeline<'a> {
    pub stages: [Stage<'a>; MAX_STAGES],
    pub count: usize,
    pub operators: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Error {
    MissingCommand,
    MissingPath,
    TooManyStages,
    UnexpectedOperator,
    MultipleRedirection,
    UnclosedQuote,
}

fn whitespace(byte: u8) -> bool {
    matches!(byte, b' ' | b'\t' | b'\r')
}

fn operator(byte: u8) -> bool {
    matches!(byte, b'|' | b'<' | b'>')
}

struct Cursor<'a> {
    line: &'a [u8],
    at: usize,
    peeked: Option<Token<'a>>,
}

impl<'a> Cursor<'a> {
    fn new(line: &'a [u8]) -> Self {
        Self { line, at: 0, peeked: None }
    }

    fn next(&mut self) -> Result<Option<Token<'a>>, Error> {
        if let Some(token) = self.peeked.take() {
            return Ok(Some(token));
        }
        while self.at < self.line.len() && whitespace(self.line[self.at]) {
            self.at += 1;
        }
        if self.at == self.line.len() {
            return Ok(None);
        }
        let start = self.at;
        if operator(self.line[self.at]) {
            let kind = match self.line[self.at] {
                b'|' => Kind::Pipe,
                b'<' => Kind::Input,
                b'>' if self.at + 1 < self.line.len() && self.line[self.at + 1] == b'>' => Kind::Append,
                b'>' => Kind::Output,
                _ => return Err(Error::UnexpectedOperator),
            };
            self.at += if kind == Kind::Append { 2 } else { 1 };
            return Ok(Some(Token { kind, start, end: self.at, text: &self.line[start..self.at] }));
        }
        let mut quote = 0;
        while self.at < self.line.len() {
            let byte = self.line[self.at];
            if quote != 0 {
                if byte == quote {
                    quote = 0;
                }
                self.at += 1;
                continue;
            }
            if matches!(byte, b'\'' | b'"') {
                quote = byte;
                self.at += 1;
            } else if whitespace(byte) || operator(byte) {
                break;
            } else {
                self.at += 1;
            }
        }
        if quote != 0 {
            return Err(Error::UnclosedQuote);
        }
        Ok(Some(Token { kind: Kind::Word, start, end: self.at, text: &self.line[start..self.at] }))
    }

    fn peek(&mut self) -> Result<Option<Token<'a>>, Error> {
        if self.peeked.is_none() {
            self.peeked = self.next()?;
        }
        Ok(self.peeked)
    }
}

pub fn parse(line: &[u8]) -> Result<Pipeline<'_>, Error> {
    let mut cursor = Cursor::new(line);
    let mut pipeline = Pipeline {
        stages: [Stage::EMPTY; MAX_STAGES],
        count: 0,
        operators: false,
    };
    loop {
        let Some(first) = cursor.peek()? else {
            break;
        };
        if pipeline.count == MAX_STAGES {
            return Err(Error::TooManyStages);
        }
        if first.kind != Kind::Word {
            return Err(Error::MissingCommand);
        }
        let first = cursor.next()?.unwrap();
        let mut last = first;
        while cursor.peek()?.is_some_and(|token| token.kind == Kind::Word) {
            last = cursor.next()?.unwrap();
        }
        let mut stage = Stage {
            command: &line[first.start..last.end],
            input: None,
            output: None,
            append: false,
        };
        while cursor.peek()?.is_some_and(|token| {
            matches!(token.kind, Kind::Input | Kind::Output | Kind::Append)
        }) {
            let kind = cursor.next()?.unwrap().kind;
            let Some(path) = cursor.next()? else {
                return Err(Error::MissingPath);
            };
            if path.kind != Kind::Word {
                return Err(Error::MissingPath);
            }
            pipeline.operators = true;
            // The pipe before this command is its input already.
            if kind == Kind::Input && pipeline.count != 0 {
                return Err(Error::MultipleRedirection);
            }
            match kind {
                Kind::Input if stage.input.is_none() => stage.input = Some(path.text),
                Kind::Output if stage.output.is_none() => {
                    stage.output = Some(path.text);
                    stage.append = false;
                }
                Kind::Append if stage.output.is_none() => {
                    stage.output = Some(path.text);
                    stage.append = true;
                }
                _ => return Err(Error::MultipleRedirection),
            }
        }
        if cursor.peek()?.is_some_and(|token| token.kind == Kind::Pipe) {
            if stage.output.is_some() {
                return Err(Error::MultipleRedirection);
            }
            pipeline.operators = true;
            pipeline.stages[pipeline.count] = stage;
            pipeline.count += 1;
            cursor.next()?;
            if cursor.peek()?.is_none() {
                return Err(Error::MissingCommand);
            }
            continue;
        }
        if cursor.peek()?.is_some() {
            return Err(Error::UnexpectedOperator);
        }
        pipeline.stages[pipeline.count] = stage;
        pipeline.count += 1;
        break;
    }
    Ok(pipeline)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_operators_without_spaces_and_quoted_operators() {
        let line = b"ls|grep txt>out";
        let parsed = parse(line).unwrap();
        assert_eq!(parsed.count, 2);
        assert_eq!(parsed.stages[0].command, b"ls");
        assert_eq!(parsed.stages[1].command, b"grep txt");
        assert_eq!(parsed.stages[1].output, Some(&b"out"[..]));
        let quoted = parse(b"grep \"a|b\"|cat").unwrap();
        assert_eq!(quoted.count, 2);
        assert_eq!(quoted.stages[0].command, b"grep \"a|b\"");
    }

    #[test]
    fn rejects_missing_names_and_repeated_redirection() {
        assert_eq!(parse(b"ls | | cat").unwrap_err(), Error::MissingCommand);
        assert_eq!(parse(b"ls >").unwrap_err(), Error::MissingPath);
        assert_eq!(parse(b"ls >a >b").unwrap_err(), Error::MultipleRedirection);
        assert_eq!(parse(b">a").unwrap_err(), Error::MissingCommand);
        assert_eq!(parse(b"ls >a | cat").unwrap_err(), Error::MultipleRedirection);
        assert_eq!(parse(b"ls | cat <a").unwrap_err(), Error::MultipleRedirection);
        assert!(parse(b"cat <a | cat >b").is_ok());
    }
}
