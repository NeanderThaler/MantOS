//! A client that has not given the password yet.

use mantos_sdk as sdk;
use sdk::password::{self, AuthResult, Entry, Login};

use crate::keys::{self, Decoder, Event, Key};
use crate::{Input, Output, NEGOTIATION};

const TIME_LIMIT: u64 = 3000;
const MAX_TRIES: u32 = 3;

pub enum State {
    Waiting,
    Accepted,
    Closed,
}

pub struct Visitor {
    pub fd: u64,
    pub decoder: Decoder,
    /// May already contain what follows the password.
    pub input: Input,
    /// Clients report the size of their window at once.
    pub size: Option<(u16, u16)>,
    output: Output,
    password: Entry,
    tries: u32,
    since: u64,
}

impl Visitor {
    pub fn new(fd: u64, now: u64) -> Self {
        let mut output = Output::new(&NEGOTIATION);
        output.append(b"Password: ");
        Self {
            fd,
            decoder: Decoder::new(),
            input: Input::new(),
            size: None,
            output,
            password: Entry::new(),
            tries: 0,
            since: now,
        }
    }

    /// Does whatever is possible without waiting for the client.
    pub fn poll(&mut self, now: u64, login: &mut Login) -> State {
        if now - self.since >= TIME_LIMIT {
            return State::Closed;
        }
        loop {
            if !self.output.send(self.fd) {
                return State::Closed;
            }
            let event = match self.input.next(self.fd, &mut self.decoder) {
                Ok(Some(event)) => event,
                Ok(None) => return State::Waiting,
                Err(()) => return State::Closed,
            };
            match event {
                Event::Size(columns, rows) => self.size = Some((columns, rows)),
                Event::Key(Key::Text(character)) => self.password.push(character),
                Event::Key(key) if key == keys::BACKSPACE => self.password.backspace(),
                Event::Key(key) if key == keys::ENTER => match self.check(now, login) {
                    AuthResult::Ok => return State::Accepted,
                    AuthResult::Unauthorized if self.tries < MAX_TRIES => {
                        self.output = Output::new(b"\r\nWrong password\r\nPassword: ");
                    }
                    _ => {
                        let _ = sdk::send(self.fd, b"\r\nToo many wrong passwords\r\n");
                        return State::Closed;
                    }
                },
                Event::Key(_) => {}
            }
        }
    }

    fn check(&mut self, now: u64, login: &mut Login) -> AuthResult {
        let password = core::mem::replace(&mut self.password, Entry::new());
        self.tries += 1;
        if login.locked(now) {
            return AuthResult::Locked;
        }
        let password = password.get();
        let accepts = |record: password::Record| password.is_some_and(|text| record.accepts(text));
        if password::load().is_ok_and(accepts) {
            login.correct();
            self.output = Output::new(b"\r\n");
            let _ = self.output.send(self.fd);
            AuthResult::Ok
        } else {
            login.wrong(now)
        }
    }
}
