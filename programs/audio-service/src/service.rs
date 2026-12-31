use crate::core::Mixer;
use crate::protocol::{self, BrokerResponse, MAX_MESSAGE_SIZE};
use mantos_sdk::audio_abi::AudioError;
use mantos_sdk::service::Error;

pub const RECEIVE_TIMEOUT: u64 = 400;

pub struct Message {
    pub caller: u32,
    pub length: usize,
}

/// The small part of the named-service API needed by the service loop.
/// Tests provide a scripted bus; the target adapter uses `Service` directly.
pub trait Bus {
    fn receive(&mut self, buffer: &mut [u8], timeout: u64) -> Result<Message, Error>;
    fn reply(&mut self, answer: &[u8]) -> Result<(), Error>;
    fn alive(&mut self) -> Result<(), Error> {
        Ok(())
    }
}

struct Shutdown<'a>(&'a mut Mixer);

impl Drop for Shutdown<'_> {
    fn drop(&mut self) {
        self.0.shutdown();
    }
}

fn reply<B: Bus>(bus: &mut B, response: BrokerResponse) -> Result<(), Error> {
    let answer = response.encode();
    bus.reply(&answer)
}

fn handle_message<B: Bus>(
    bus: &mut B,
    mixer: &mut Mixer,
    buffer: &mut [u8; MAX_MESSAGE_SIZE],
    message: Message,
) -> Result<(), Error> {
    if message.length > buffer.len() {
        return reply(bus, BrokerResponse::error(AudioError::InvalidBuffer));
    }
    let response = protocol::dispatch(mixer, message.caller, &buffer[..message.length]);
    reply(bus, response)
}

#[cfg(test)]
fn run_service_loop<B: Bus>(
    bus: &mut B,
    mixer: &mut Mixer,
    buffer: &mut [u8; MAX_MESSAGE_SIZE],
) -> u64 {
    let _shutdown = Shutdown(mixer);
    loop {
        match bus.receive(buffer, RECEIVE_TIMEOUT) {
            Ok(message) => {
                if handle_message(bus, &mut *_shutdown.0, buffer, message).is_err()
                    || bus.alive().is_err()
                {
                    return 1;
                }
            }
            Err(Error::Timeout) => {
                if bus.alive().is_err() {
                    return 1;
                }
            }
            Err(Error::Ended) => return 0,
            Err(_) => return 1,
        }
    }
}

/// Runs the named service and always releases mixer state on exit.
#[cfg(not(test))]
pub fn run<B: Bus>(bus: &mut B, mixer: &mut Mixer, buffer: &mut [u8; MAX_MESSAGE_SIZE]) -> u64 {
    let _shutdown = Shutdown(mixer);
    loop {
        match bus.receive(buffer, RECEIVE_TIMEOUT) {
            Ok(message) => {
                if handle_message(bus, &mut *_shutdown.0, buffer, message).is_err()
                    || bus.alive().is_err()
                {
                    return 1;
                }
            }
            Err(Error::Timeout) => {
                if bus.alive().is_err() {
                    return 1;
                }
            }
            Err(Error::Ended) => return 0,
            Err(_) => return 1,
        }
    }
}

#[cfg(not(test))]
pub struct ServiceBus<'a> {
    service: &'a mantos_sdk::service::Service,
    request: Option<mantos_sdk::service::Request<'a>>,
}

#[cfg(not(test))]
impl<'a> ServiceBus<'a> {
    pub fn new(service: &'a mantos_sdk::service::Service) -> Self {
        Self {
            service,
            request: None,
        }
    }
}

#[cfg(not(test))]
impl Bus for ServiceBus<'_> {
    fn receive(&mut self, buffer: &mut [u8], timeout: u64) -> Result<Message, Error> {
        self.request = None;
        let request = self.service.receive(buffer, timeout)?;
        let message = Message {
            caller: request.caller(),
            length: request.len(),
        };
        self.request = Some(request);
        Ok(message)
    }

    fn reply(&mut self, answer: &[u8]) -> Result<(), Error> {
        self.request
            .take()
            .ok_or(Error::InvalidHandle)?
            .reply(answer)
    }

    fn alive(&mut self) -> Result<(), Error> {
        self.service.alive()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::Mixer;
    use crate::protocol::{BrokerRequest, BROKER_RELEASE_PROCESS, BROKER_REQUEST_SIZE};
    use mantos_sdk::audio_abi::{AudioFormat, AUDIO_OPEN, AUDIO_STATUS, AUDIO_WRITE};
    use std::vec;
    use std::vec::Vec;

    struct FakeBus {
        commands: Vec<(u32, Vec<u8>)>,
        replies: Vec<Vec<u8>>,
        timeouts: usize,
        fail_reply: bool,
        alive_error: bool,
        alive_calls: usize,
    }

    impl FakeBus {
        fn scripted(commands: Vec<(u32, Vec<u8>)>) -> Self {
            Self {
                commands,
                replies: Vec::new(),
                timeouts: 0,
                fail_reply: false,
                alive_error: false,
                alive_calls: 0,
            }
        }

        fn ended() -> Self {
            Self::scripted(Vec::new())
        }
    }

    impl Bus for FakeBus {
        fn receive(&mut self, buffer: &mut [u8], _timeout: u64) -> Result<Message, Error> {
            if self.timeouts != 0 {
                self.timeouts -= 1;
                return Err(Error::Timeout);
            }
            if self.commands.is_empty() {
                return Err(Error::Ended);
            }
            let (caller, command) = self.commands.remove(0);
            let length = command.len();
            let copied = length.min(buffer.len());
            buffer[..copied].copy_from_slice(&command[..copied]);
            Ok(Message { caller, length })
        }

        fn reply(&mut self, answer: &[u8]) -> Result<(), Error> {
            if self.fail_reply {
                return Err(Error::InvalidHandle);
            }
            self.replies.push(answer.to_vec());
            Ok(())
        }

        fn alive(&mut self) -> Result<(), Error> {
            self.alive_calls += 1;
            if self.alive_error {
                Err(Error::Ended)
            } else {
                Ok(())
            }
        }
    }

    fn run_service(bus: &mut FakeBus, mixer: &mut Mixer) -> u64 {
        let mut buffer = [0u8; MAX_MESSAGE_SIZE];
        run_service_loop(bus, mixer, &mut buffer)
    }

    fn audio_message(request: &BrokerRequest, payload: &[u8]) -> Vec<u8> {
        let mut bytes = Vec::new();
        bytes.extend_from_slice(&request.encode());
        bytes.extend_from_slice(payload);
        bytes
    }

    fn open_request(handle: u64) -> BrokerRequest {
        let mut request = BrokerRequest::new(AUDIO_OPEN);
        request.handle = handle;
        request.set_format(AudioFormat::mono_s16(48_000));
        request
    }

    #[test]
    fn service_dispatches_audio_and_encodes_fixed_responses() {
        let mut mixer = Mixer::new();
        let open = open_request(41);
        let mut write = BrokerRequest::new(AUDIO_WRITE);
        write.handle = 41;
        write.frames = 1;
        write.length = 2;
        let mut status = BrokerRequest::new(AUDIO_STATUS);
        status.handle = 41;
        let mut bus = FakeBus::scripted(vec![
            (7, audio_message(&open, &[])),
            (7, audio_message(&write, &[1, 2])),
            (7, audio_message(&status, &[])),
        ]);
        assert_eq!(run_service(&mut bus, &mut mixer), 0);
        assert_eq!(bus.replies.len(), 3);
        let opened = BrokerResponse::decode(&bus.replies[0]).unwrap();
        assert_eq!(opened.result, 0);
        assert_eq!(opened.state.handle, 41);
        let written = BrokerResponse::decode(&bus.replies[1]).unwrap();
        assert_eq!(written.result, 1);
        assert_eq!(
            written.state,
            mantos_sdk::audio_abi::AudioStreamState::EMPTY
        );
        let status = BrokerResponse::decode(&bus.replies[2]).unwrap();
        assert_eq!(status.state.buffered_frames, 1);
        assert!(bus.replies.iter().all(|reply| reply.len() == 128));
        assert_eq!(mixer.active_streams(), 0);
    }

    #[test]
    fn release_process_uses_only_the_trusted_caller() {
        let mut mixer = Mixer::new();
        mixer.open(7, 1, AudioFormat::stereo_s16(48_000)).unwrap();
        mixer.open(8, 2, AudioFormat::stereo_s16(48_000)).unwrap();
        let request = BrokerRequest::new(BROKER_RELEASE_PROCESS);
        let mut bus = FakeBus::scripted(Vec::new());
        let mut buffer = [0u8; MAX_MESSAGE_SIZE];
        buffer[..BROKER_REQUEST_SIZE].copy_from_slice(&request.encode());
        let message = Message {
            caller: 7,
            length: BROKER_REQUEST_SIZE,
        };
        handle_message(&mut bus, &mut mixer, &mut buffer, message).unwrap();
        assert_eq!(mixer.status(7, 1), Err(AudioError::InvalidHandle));
        assert!(mixer.status(8, 2).is_ok());
        assert_eq!(mixer.active_streams(), 1);
        let response = BrokerResponse::decode(&bus.replies[0]).unwrap();
        assert_eq!(response.result, 0);
        assert_eq!(
            response.state,
            mantos_sdk::audio_abi::AudioStreamState::EMPTY
        );
    }

    #[test]
    fn public_end_is_an_error_not_a_control_command() {
        let mut mixer = Mixer::new();
        mixer.open(7, 1, AudioFormat::stereo_s16(48_000)).unwrap();
        let mut bus = FakeBus::scripted(Vec::new());
        let mut buffer = [0u8; MAX_MESSAGE_SIZE];
        buffer[..3].copy_from_slice(b"end");
        let message = Message {
            caller: 7,
            length: 3,
        };
        handle_message(&mut bus, &mut mixer, &mut buffer, message).unwrap();
        assert_eq!(mixer.active_streams(), 1);
        let response = BrokerResponse::decode(&bus.replies[0]).unwrap();
        assert_eq!(response.result, AudioError::InvalidArgument.code());
        assert_eq!(
            response.state,
            mantos_sdk::audio_abi::AudioStreamState::EMPTY
        );
    }

    #[test]
    fn oversized_messages_get_an_error_response() {
        let mut mixer = Mixer::new();
        let mut bus = FakeBus::scripted(vec![(7, vec![0u8; MAX_MESSAGE_SIZE + 1])]);
        assert_eq!(run_service(&mut bus, &mut mixer), 0);
        assert_eq!(bus.replies.len(), 1);
        let response = BrokerResponse::decode(&bus.replies[0]).unwrap();
        assert_eq!(response.result, AudioError::InvalidBuffer.code());
        assert_eq!(
            response.state,
            mantos_sdk::audio_abi::AudioStreamState::EMPTY
        );
    }

    #[test]
    fn multiple_streams_for_one_owner_are_supported() {
        let mut mixer = Mixer::new();
        let first = open_request(1);
        let response = protocol::dispatch(&mut mixer, 7, &audio_message(&first, &[]));
        assert_eq!(response.result, 0);

        let second = open_request(2);
        let response = protocol::dispatch(&mut mixer, 7, &audio_message(&second, &[]));
        assert_eq!(response.result, 0);
        assert!(mixer.status(7, 1).is_ok());
        assert!(mixer.status(7, 2).is_ok());
        assert_eq!(mixer.active_streams(), 2);
    }

    #[test]
    fn heartbeat_failure_stops_the_service_and_wipes_streams() {
        let mut mixer = Mixer::new();
        mixer.open(7, 1, AudioFormat::stereo_s16(48_000)).unwrap();
        let mut bus = FakeBus::ended();
        bus.timeouts = 1;
        bus.alive_error = true;
        assert_eq!(run_service(&mut bus, &mut mixer), 1);
        assert_eq!(bus.alive_calls, 1);
        assert_eq!(mixer.active_streams(), 0);
    }

    #[test]
    fn ended_and_reply_failure_clean_up() {
        let mut mixer = Mixer::new();
        mixer.open(7, 1, AudioFormat::stereo_s16(48_000)).unwrap();
        let mut bus = FakeBus::ended();
        assert_eq!(run_service(&mut bus, &mut mixer), 0);
        assert_eq!(mixer.active_streams(), 0);

        mixer.open(7, 1, AudioFormat::stereo_s16(48_000)).unwrap();
        let open = open_request(1);
        let mut bus = FakeBus::scripted(vec![(7, audio_message(&open, &[]))]);
        bus.fail_reply = true;
        assert_eq!(run_service(&mut bus, &mut mixer), 1);
        assert_eq!(mixer.active_streams(), 0);
        assert!(bus.replies.is_empty());
    }
}
