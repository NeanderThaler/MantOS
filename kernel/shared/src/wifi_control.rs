//! What calls 84 to 87 see and what they want from the driver, which is a thread
//! of the kernel or a module. Nothing here waits.

use crate::net::wpa::wipe;
use crate::wifi::{
    WifiCredentials, WifiNetwork, WifiStatus, ERROR_DEVICE, ERROR_LINK_LOST, STATE_CONNECTED,
    STATE_CONNECTING, STATE_ERROR, STATE_SCANNING, STATE_UNAVAILABLE,
};

/// The most networks which are kept.
pub const KEPT: usize = 32;
/// How long a module may take for a command, in hundredths of a second.
pub const COMMAND_TIME: u64 = 60 * 100;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Command {
    None,
    Scan,
    /// With the name and password of [`Control::take`].
    Connect,
}

pub struct Control {
    status: WifiStatus,
    networks: [WifiNetwork; KEPT],
    command: Command,
    /// The one copy of a password which waits for the driver.
    credentials: WifiCredentials,
    /// The process of the module; 0 without one. The kernel's own driver has none.
    owner: u32,
    /// The number of the latest command, so that a late answer changes nothing.
    serial: u32,
    deadline: u64,
}

const NOTHING: WifiStatus =
    WifiStatus { state: STATE_UNAVAILABLE, error: 0, count: 0, active: u32::MAX };

impl Control {
    pub const fn new() -> Self {
        Self {
            status: NOTHING,
            networks: [WifiNetwork::EMPTY; KEPT],
            command: Command::None,
            credentials: WifiCredentials::EMPTY,
            owner: 0,
            serial: 0,
            deadline: 0,
        }
    }

    fn busy(&self) -> bool {
        matches!(self.status.state, STATE_SCANNING | STATE_CONNECTING)
            || self.command != Command::None
    }

    /// Gives up a command which a module has not answered in time.
    fn expire(&mut self, now: u64) {
        if self.owner != 0 && self.busy() && now >= self.deadline {
            self.command = Command::None;
            wipe(&mut self.credentials.password);
            self.serial = next(self.serial);
            self.set(STATE_ERROR, ERROR_DEVICE, None);
        }
    }

    pub fn status(&mut self, now: u64) -> WifiStatus {
        self.expire(now);
        self.status
    }

    pub fn networks(&mut self, now: u64) -> ([WifiNetwork; KEPT], usize) {
        self.expire(now);
        (self.networks, self.status.count as usize)
    }

    /// Takes a request, unless there is no driver (-1) or one is being worked
    /// on (-2).
    pub fn request(
        &mut self,
        state: u32,
        command: Command,
        credentials: Option<&WifiCredentials>,
        now: u64,
    ) -> i64 {
        self.expire(now);
        if self.status.state == STATE_UNAVAILABLE {
            return -1;
        }
        if self.busy() {
            return -2;
        }
        self.command = command;
        if let Some(credentials) = credentials {
            self.credentials = *credentials;
        }
        self.serial = next(self.serial);
        self.deadline = now.saturating_add(COMMAND_TIME);
        self.status.state = state;
        self.status.error = 0;
        self.status.active = u32::MAX;
        0
    }

    /// The waiting command with its serial number and credentials.
    pub fn take(&mut self) -> (Command, u32, WifiCredentials) {
        let taken = (self.command, self.serial, self.credentials);
        wipe(&mut self.credentials.password);
        self.command = Command::None;
        taken
    }

    pub fn publish(&mut self, networks: &[WifiNetwork]) {
        let count = networks.len().min(KEPT);
        self.networks[..count].copy_from_slice(&networks[..count]);
        self.status.count = count as u32;
    }

    fn set(&mut self, state: u32, error: i32, active: Option<[u8; 6]>) {
        self.status.state = state;
        self.status.error = error;
        let count = self.status.count as usize;
        self.status.active = active
            .and_then(|bssid| self.networks[..count].iter().position(|known| known.bssid == bssid))
            .map_or(u32::MAX, |index| index as u32);
    }

    /// The answer to the command with this serial number. Returns whether
    /// anything changed.
    pub fn finish(
        &mut self,
        serial: u32,
        state: u32,
        error: i32,
        active: Option<[u8; 6]>,
    ) -> bool {
        if serial != self.serial || self.command != Command::None {
            return false;
        }
        self.set(state, error, active);
        true
    }

    /// News of the driver which answers no command. A request which waits keeps
    /// its own state.
    pub fn report(&mut self, state: u32, error: i32, active: Option<[u8; 6]>) -> bool {
        if state != STATE_UNAVAILABLE && self.busy() {
            return false;
        }
        if error == ERROR_LINK_LOST && self.status.state != STATE_CONNECTED {
            return false;
        }
        self.set(state, error, active);
        true
    }

    /// Makes this process the driver. `false` if another one is.
    pub fn attach(&mut self, process: u32) -> bool {
        if self.owner != 0 && self.owner != process {
            return false;
        }
        self.owner = process;
        true
    }

    pub fn owner(&self) -> u32 {
        self.owner
    }

    /// The driver has ended: nothing of it stays. Returns whether it was one.
    pub fn detach(&mut self, process: u32) -> bool {
        if process == 0 || self.owner != process {
            return false;
        }
        wipe(&mut self.credentials.password);
        let serial = next(self.serial);
        *self = Self::new();
        self.serial = serial;
        true
    }
}

impl Default for Control {
    fn default() -> Self {
        Self::new()
    }
}

/// 0 stands for news which answers no command.
fn next(serial: u32) -> u32 {
    serial.wrapping_add(1).max(1) & 0x7fff_ffff
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::wifi::{ERROR_WRONG_PASSWORD, STATE_IDLE};

    const AP: [u8; 6] = [2, 0, 0, 0, 0, 1];

    fn credentials() -> WifiCredentials {
        let mut credentials = WifiCredentials::EMPTY;
        credentials.password[..8].copy_from_slice(b"password");
        credentials.password_length = 8;
        credentials
    }

    /// A module which has attached and published one network.
    fn module() -> Control {
        let mut control = Control::new();
        assert!(control.attach(7));
        let mut network = WifiNetwork::EMPTY;
        network.bssid = AP;
        control.publish(&[network]);
        assert!(control.report(STATE_IDLE, 0, None));
        control
    }

    #[test]
    fn without_a_driver_requests_are_refused() {
        let mut control = Control::new();
        assert_eq!(control.request(STATE_SCANNING, Command::Scan, None, 0), -1);
        assert!(control.attach(7));
        assert_eq!(control.request(STATE_SCANNING, Command::Scan, None, 0), -1);
        assert!(!control.attach(8));
    }

    #[test]
    fn the_driver_takes_a_password_once_and_answers() {
        let mut control = module();
        let given = credentials();
        assert_eq!(control.request(STATE_CONNECTING, Command::Connect, Some(&given), 0), 0);
        assert_eq!(control.request(STATE_SCANNING, Command::Scan, None, 1), -2);
        let (command, serial, taken) = control.take();
        assert_eq!((command, taken.password()), (Command::Connect, &b"password"[..]));
        assert_eq!(control.credentials.password, [0; 64]);
        assert_eq!(control.take().0, Command::None);
        // News of its own does not end the request.
        assert!(!control.report(STATE_IDLE, 0, None));
        assert!(control.finish(serial, STATE_CONNECTED, 0, Some(AP)));
        let status = control.status(2);
        assert_eq!((status.state, status.active), (STATE_CONNECTED, 0));
        assert!(control.report(STATE_ERROR, ERROR_LINK_LOST, None));
        assert!(!control.report(STATE_ERROR, ERROR_LINK_LOST, None));
    }

    #[test]
    fn a_driver_which_hangs_runs_out_of_time() {
        for taken in [false, true] {
            let mut control = module();
            let given = credentials();
            assert_eq!(control.request(STATE_CONNECTING, Command::Connect, Some(&given), 0), 0);
            let serial = if taken { control.take().1 } else { control.serial };
            assert_eq!(control.status(COMMAND_TIME - 1).state, STATE_CONNECTING);
            let status = control.status(COMMAND_TIME);
            assert_eq!((status.state, status.error), (STATE_ERROR, ERROR_DEVICE));
            assert_eq!(control.credentials.password, [0; 64]);
            assert_eq!(control.take().0, Command::None);
            // Its late answer changes nothing.
            assert!(!control.finish(serial, STATE_ERROR, ERROR_WRONG_PASSWORD, None));
            assert_eq!(control.status(COMMAND_TIME).error, ERROR_DEVICE);
            assert_eq!(control.request(STATE_SCANNING, Command::Scan, None, COMMAND_TIME), 0);
        }
    }

    #[test]
    fn the_thread_of_the_kernel_has_no_time_limit() {
        let mut control = Control::new();
        control.report(STATE_IDLE, 0, None);
        assert_eq!(control.request(STATE_SCANNING, Command::Scan, None, 0), 0);
        assert_eq!(control.status(COMMAND_TIME * 2).state, STATE_SCANNING);
    }

    #[test]
    fn nothing_stays_of_a_driver_which_ends() {
        let mut control = module();
        let given = credentials();
        assert_eq!(control.request(STATE_CONNECTING, Command::Connect, Some(&given), 0), 0);
        let serial = control.serial;
        assert!(!control.detach(8));
        assert!(control.detach(7));
        assert_eq!(control.status(0), NOTHING);
        assert_eq!(control.credentials.password, [0; 64]);
        assert!(control.attach(8));
        assert!(!control.finish(serial, STATE_IDLE, 0, None));
        assert_eq!(control.status(0).state, STATE_UNAVAILABLE);
    }
}
