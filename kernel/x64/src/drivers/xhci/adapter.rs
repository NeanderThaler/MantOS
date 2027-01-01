//! Fixed-capacity device and transfer records for the shared USB host contract.
//!
//! The hardware driver owns the rings and bounce pages referenced here. Records
//! are kept separate from the legacy single-device and class-driver paths so a
//! stale event or handle can never be routed to a replacement device.

use core::sync::atomic::{compiler_fence, Ordering};

use mantos_core::usb::{DeviceDescriptor, Error, Setup};
use mantos_core::usb_abi::{USB_ENDPOINTS, USB_TRANSFER_BYTES};
use mantos_core::usb_descriptors::parse_configuration;
use mantos_core::usb_model::{
    DeviceState, DeviceStatus, DisconnectReason, EndpointDirection, HubRoute, SetupPacket,
    TransferResult, TransferStatus, TransferType,
};
use mantos_core::usb_transfers::{DeviceHandle, Host as UsbHost, TransferHandle};

use super::{
    context_of, disk_index, interval, load, page, pause, physical, store, timer, Controller, Ring,
    SlotMemory, Trb, CYCLE, INTERRUPT_ON_COMPLETION, INTERRUPT_ON_SHORT, RING_ENTRIES,
    SHORT_PACKET, STALLED, SUCCESS, TRB_COMMAND_COMPLETION, TRB_TRANSFER_EVENT,
};

pub(super) const MAX_ADAPTER_TRANSFERS: usize = 32;
pub(super) const MAX_ADAPTER_COMMANDS: usize = 64;
pub(super) const MAX_HUB_PORTS: usize = 15;

#[derive(Clone, Copy)]
pub(super) struct AdapterLocation {
    pub(super) root_port: u32,
    pub(super) route: HubRoute,
    /// Parent xHCI slot and downstream port, if this device is behind a hub.
    pub(super) parent: Option<(DeviceHandle, u8)>,
    pub(super) parent_speed: u32,
    pub(super) parent_multi: bool,
}

impl AdapterLocation {
    pub(super) fn root(port: u32) -> Self {
        Self {
            root_port: port,
            route: HubRoute::new(),
            parent: None,
            parent_speed: 0,
            parent_multi: false,
        }
    }
}

#[derive(Clone, Copy)]
struct AdapterHubInfo {
    handle: DeviceHandle,
    root_port: u32,
    route: HubRoute,
    speed: u32,
    ports: u8,
    power: u8,
    multi: bool,
}

const HUB_PORT_CONNECTION: u16 = 1;
const HUB_PORT_ENABLE: u16 = 1 << 1;
const HUB_PORT_SUSPEND: u16 = 1 << 2;
const HUB_PORT_OVER_CURRENT: u16 = 1 << 3;
const HUB_PORT_RESET: u16 = 1 << 4;
const HUB_PORT_POWER: u16 = 1 << 8;
const HUB_PORT_LOW_SPEED: u16 = 1 << 9;
const HUB_PORT_HIGH_SPEED: u16 = 1 << 10;
const HUB_SS_PORT_POWER: u16 = 1 << 9;
const HUB_SS_RESET_CHANGE: u16 = 1 << 5;
const HUB_SS_LINK_CHANGE: u16 = 1 << 6;
const HUB_SS_CONFIG_CHANGE: u16 = 1 << 7;
const HUB_PORT_RESET_CHANGE_FEATURE: u16 = 29;

fn hub_power_present(hub_speed: u32, status: u16) -> bool {
    if hub_speed >= 4 {
        status & HUB_SS_PORT_POWER != 0
    } else {
        status & HUB_PORT_POWER != 0
    }
}

fn hub_connected(hub_speed: u32, status: u16) -> bool {
    status & HUB_PORT_CONNECTION != 0 && hub_power_present(hub_speed, status)
}

fn parse_hub_descriptor(bytes: &[u8], speed: u32, protocol: u8) -> Result<(u8, u8, bool), Error> {
    if bytes.len() < 7 {
        return Err(Error::Descriptor);
    }
    let descriptor_type = if speed >= 4 { 0x2a } else { 0x29 };
    if bytes[0] < 7 || bytes[1] != descriptor_type || bytes[2] == 0 {
        return Err(Error::Descriptor);
    }
    if usize::from(bytes[2]) > MAX_HUB_PORTS {
        return Err(Error::Unsupported);
    }
    let multi = descriptor_type == 0x29 && protocol == 2;
    Ok((bytes[2], bytes[5], multi))
}

fn hub_reset_change(hub_speed: u32, changes: u16) -> bool {
    if hub_speed >= 4 {
        changes & (HUB_SS_RESET_CHANGE | HUB_SS_LINK_CHANGE | HUB_SS_CONFIG_CHANGE) != 0
    } else {
        changes & HUB_PORT_RESET != 0
    }
}

fn hub_port_speed(hub_speed: u32, status: u16) -> u32 {
    if hub_speed >= 4 {
        4 + u32::from((status & 0x1c00) >> 10)
    } else if status & HUB_PORT_LOW_SPEED != 0 {
        2
    } else if status & HUB_PORT_HIGH_SPEED != 0 {
        3
    } else {
        1
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum AdapterCommandKind {
    Stop { transfer: TransferHandle },
    Dequeue { transfer: TransferHandle },
    StopEndpoint { device: DeviceHandle, context: u32 },
    DequeueEndpoint { device: DeviceHandle, context: u32, parameter: u64 },
    Disable { device: DeviceHandle },
}

pub(super) struct AdapterEndpoint {
    pub(super) context: u32,
    pub(super) address: u8,
    pub(super) kind: TransferType,
    pub(super) packet: u16,
    pub(super) interval: u8,
    pub(super) ring: Ring,
}

#[derive(Clone, Copy)]
pub(super) struct TeardownEndpoint {
    pub(super) active: bool,
    pub(super) stop_pending: bool,
    pub(super) stop_done: bool,
    pub(super) stop_failed: bool,
    pub(super) dequeue_pending: bool,
    pub(super) dequeue_done: bool,
    pub(super) dequeue_failed: bool,
    pub(super) dequeue_required: bool,
    pub(super) dequeue_parameter: u64,
}

impl Default for TeardownEndpoint {
    fn default() -> Self {
        Self {
            active: false,
            stop_pending: false,
            stop_done: false,
            stop_failed: false,
            dequeue_pending: false,
            dequeue_done: false,
            dequeue_failed: false,
            dequeue_required: true,
            dequeue_parameter: 0,
        }
    }
}

pub(super) struct AdapterDevice {
    pub(super) slot: u32,
    pub(super) port: u32,
    pub(super) speed: u32,
    pub(super) generation: u32,
    pub(super) handle: DeviceHandle,
    pub(super) identity: DeviceDescriptor,
    pub(super) route: HubRoute,
    pub(super) parent: Option<(DeviceHandle, u8)>,
    pub(super) hub_ports: u8,
    pub(super) hub_power: u8,
    pub(super) hub_multi: bool,
    pub(super) hub_children: [Option<DeviceHandle>; MAX_HUB_PORTS],
    pub(super) hub_event_request: u64,
    pub(super) hub_event_pending: bool,
    pub(super) hub_event_context: u32,
    pub(super) hub_changed: u32,
    pub(super) control_active: bool,
    pub(super) status: DeviceStatus,
    pub(super) control: Ring,
    pub(super) memory: SlotMemory,
    pub(super) endpoints: [Option<AdapterEndpoint>; USB_ENDPOINTS],
    pub(super) retiring: bool,
    pub(super) disabled: bool,
    pub(super) teardown: [TeardownEndpoint; 32],
    pub(super) disable_pending: bool,
}

impl AdapterDevice {
    pub(super) fn endpoint(&self, address: u8) -> Option<&AdapterEndpoint> {
        self.endpoints
            .iter()
            .flatten()
            .find(|endpoint| endpoint.address == address)
    }

    pub(super) fn endpoint_mut(&mut self, address: u8) -> Option<&mut AdapterEndpoint> {
        self.endpoints
            .iter_mut()
            .flatten()
            .find(|endpoint| endpoint.address == address)
    }
}

pub(super) struct AdapterTransfer {
    pub(super) handle: TransferHandle,
    pub(super) device: DeviceHandle,
    pub(super) slot: u32,
    pub(super) context: u32,
    pub(super) control: bool,
    pub(super) input: bool,
    pub(super) length: usize,
    pub(super) actual: usize,
    pub(super) buffer: u64,
    /// Data TRB and, for control, the status TRB. A data transfer may have a
    /// second, zero-length TRB to terminate a packet-aligned OUT transfer.
    pub(super) requests: [u64; 2],
    pub(super) request_count: usize,
    pub(super) data_done: bool,
    pub(super) data_short: bool,
    pub(super) status_done: bool,
    pub(super) status_code: u32,
    pub(super) result: Option<TransferResult>,
    pub(super) slot_disabled: bool,
    pub(super) stop_required: bool,
    pub(super) stop_pending: bool,
    pub(super) stop_done: bool,
    pub(super) stop_failed: bool,
    pub(super) dequeue_failed: bool,
    pub(super) dequeue_pending: bool,
    pub(super) dequeue_done: bool,
}

impl AdapterTransfer {
    fn require_quiescence(&mut self) {
        self.stop_required = true;
        if !self.stop_pending && !self.stop_done {
            self.stop_failed = false;
        }
        if self.stop_done && !self.dequeue_pending && !self.dequeue_done {
            self.dequeue_failed = false;
        }
    }

    fn finish(&mut self, status: TransferStatus, _failure: bool) {
        self.result = Some(TransferResult {
            transferred: self.actual,
            status,
        });
        if !matches!(status, TransferStatus::Completed | TransferStatus::Short) {
            self.require_quiescence();
        }
    }

    fn release_ready(&self) -> bool {
        self.slot_disabled
            || !self.stop_required
            || self.stop_done
                && self.dequeue_done
                && !self.stop_failed
                && !self.dequeue_failed
    }
}

pub(super) struct AdapterCommand {
    pub(super) request: u64,
    pub(super) kind: AdapterCommandKind,
    pub(super) device: DeviceHandle,
    pub(super) context: u32,
    pub(super) generation: u32,
}

pub(super) struct Adapter {
    pub(super) devices: [Option<AdapterDevice>; super::MAX_SLOTS],
    pub(super) transfers: [Option<AdapterTransfer>; MAX_ADAPTER_TRANSFERS],
    pub(super) commands: [Option<AdapterCommand>; MAX_ADAPTER_COMMANDS],
    next_generation: u32,
    next_transfer: u32,
}

impl Adapter {
    pub(super) const fn new() -> Self {
        Self {
            devices: [const { None }; super::MAX_SLOTS],
            transfers: [const { None }; MAX_ADAPTER_TRANSFERS],
            commands: [const { None }; MAX_ADAPTER_COMMANDS],
            next_generation: 1,
            next_transfer: 1,
        }
    }

    fn generation(&mut self) -> u32 {
        let value = self.next_generation;
        self.next_generation = self.next_generation.wrapping_add(1).max(1);
        value
    }

    fn transfer_handle(&mut self) -> u32 {
        let value = self.next_transfer;
        self.next_transfer = self.next_transfer.wrapping_add(1).max(1);
        value
    }

    pub(super) fn install_device(
        &mut self,
        mut device: AdapterDevice,
    ) -> Result<DeviceHandle, Error> {
        let index = device.slot.checked_sub(1).map(|slot| slot as usize);
        if index.is_none_or(|index| {
            index >= self.devices.len()
                || self.devices[index].is_some()
                || self.devices.iter().flatten().any(|known| known.slot == device.slot)
        }) {
            device.memory.free();
            return Err(Error::Buffer);
        }
        let index = index.unwrap();
        let generation = self.generation();
        device.generation = generation;
        device.handle = DeviceHandle(generation);
        let handle = device.handle;
        self.devices[index] = Some(device);
        Ok(handle)
    }

    pub(super) fn install_transfer(
        &mut self,
        mut transfer: AdapterTransfer,
    ) -> Result<TransferHandle, Error> {
        let index = self
            .transfers
            .iter()
            .position(Option::is_none)
            .ok_or(Error::Buffer)?;
        let handle = TransferHandle(self.transfer_handle());
        transfer.handle = handle;
        self.transfers[index] = Some(transfer);
        Ok(handle)
    }

    pub(super) fn device(&self, handle: DeviceHandle) -> Option<&AdapterDevice> {
        self.devices
            .iter()
            .flatten()
            .find(|device| device.handle == handle)
    }

    pub(super) fn device_mut(&mut self, handle: DeviceHandle) -> Option<&mut AdapterDevice> {
        self.devices
            .iter_mut()
            .flatten()
            .find(|device| device.handle == handle)
    }

    pub(super) fn transfer(&self, handle: TransferHandle) -> Option<&AdapterTransfer> {
        self.transfers
            .iter()
            .flatten()
            .find(|transfer| transfer.handle == handle)
    }

    pub(super) fn transfer_mut(&mut self, handle: TransferHandle) -> Option<&mut AdapterTransfer> {
        self.transfers
            .iter_mut()
            .flatten()
            .find(|transfer| transfer.handle == handle)
    }

    pub(super) fn connected_device(&self, handle: DeviceHandle) -> Result<&AdapterDevice, Error> {
        let device = self.device(handle).ok_or(Error::Disconnected)?;
        if device.retiring || device.status.state != DeviceState::Connected {
            return Err(Error::Disconnected);
        }
        Ok(device)
    }

    /// Route one transfer event by slot, endpoint context, and TRB address.
    /// Unknown and late events are deliberately ignored.
    pub(super) fn route_transfer(&mut self, event: Trb) -> Option<TransferHandle> {
        if event.control >> 10 & 0x3f != TRB_TRANSFER_EVENT {
            return None;
        }
        let slot = event.control >> 24;
        let context = event.control >> 16 & 0x1f;
        let mut index = None;
        for candidate in 0..self.transfers.len() {
            let matches = self.transfers[candidate].as_ref().is_some_and(|transfer| {
                transfer.result.is_none()
                    && transfer.slot == slot
                    && transfer.context == context
                    && transfer.requests[..transfer.request_count].contains(&event.parameter)
                    && self
                        .device(transfer.device)
                        .is_some_and(|device| device.slot == slot && !device.retiring)
            });
            if matches {
                index = Some(candidate);
                break;
            }
        }
        let index = index?;
        let handle = self.transfers[index].as_ref()?.handle;
        self.record_transfer(index, event);
        Some(handle)
    }

    pub(super) fn route_hub_event(&mut self, event: Trb) -> bool {
        if event.control >> 10 & 0x3f != TRB_TRANSFER_EVENT {
            return false;
        }
        let slot = event.control >> 24;
        let context = event.control >> 16 & 0x1f;
        let Some(device) = self.devices.iter_mut().flatten().find(|device| {
            device.slot == slot
                && !device.retiring
                && device.hub_event_pending
                && device.hub_event_context == context
                && device.hub_event_request == event.parameter
        }) else {
            return false;
        };
        device.hub_event_pending = false;
        device.hub_event_request = 0;
        let code = event.status >> 24;
        if matches!(code, SUCCESS | SHORT_PACKET) {
            device.hub_changed = u32::MAX;
            if (context as usize) < 32 {
                let state = &mut device.teardown[context as usize];
                state.active = false;
                state.stop_done = true;
                state.dequeue_done = true;
                state.dequeue_required = false;
            }
        } else {
            device.status = DeviceStatus::disconnected(DisconnectReason::Fault);
            device.retiring = true;
            if (context as usize) < 32 {
                device.teardown[context as usize].active = true;
            }
        }
        true
    }

    fn record_transfer(&mut self, index: usize, event: Trb) {
        let Some(transfer) = self.transfers[index].as_mut() else {
            return;
        };
        if transfer.result.is_some() {
            return;
        }
        let code = event.status >> 24;
        let left = event.status & 0x00ff_ffff;
        let last = transfer.requests[transfer.request_count - 1];
        let is_status = transfer.control && event.parameter == transfer.requests[1];
        let is_data = !is_status;

        // Only a full, successful non-final OUT TRB is followed by another
        // request. An early short or failed TRB leaves later requests queued,
        // so the endpoint must be stopped before its bounce page is released.
        if !transfer.control && event.parameter != last {
            if code == SUCCESS && left == 0 {
                transfer.actual = transfer.length;
                transfer.data_done = true;
                return;
            }
            transfer.actual = transfer
                .length
                .saturating_sub(left as usize)
                .min(transfer.length);
            transfer.data_done = true;
            transfer.data_short = code == SHORT_PACKET || left != 0;
            let status = if matches!(code, SUCCESS | SHORT_PACKET) {
                TransferStatus::Short
            } else {
                failure_code(code)
            };
            transfer.finish(status, false);
            transfer.require_quiescence();
            return;
        }

        if is_data && code != SUCCESS && code != SHORT_PACKET {
            transfer.actual = transfer
                .length
                .saturating_sub(left as usize)
                .min(transfer.length);
            transfer.finish(failure_code(code), true);
            return;
        }
        if is_status && code != SUCCESS && code != SHORT_PACKET {
            transfer.finish(failure_code(code), true);
            return;
        }

        if is_data {
            transfer.actual = transfer
                .length
                .saturating_sub(left as usize)
                .min(transfer.length);
            transfer.data_done = true;
            transfer.data_short = code == SHORT_PACKET || transfer.actual != transfer.length;
        } else {
            transfer.status_done = true;
            transfer.status_code = code;
        }
        if transfer.control && (!transfer.data_done || !transfer.status_done) {
            return;
        }
        let status = if transfer.data_short
            || transfer.status_code == SHORT_PACKET
            || transfer.actual != transfer.length
        {
            TransferStatus::Short
        } else {
            TransferStatus::Completed
        };
        transfer.finish(status, false);
    }

    pub(super) fn route_command(&mut self, event: Trb) -> Option<(AdapterCommandKind, u32)> {
        if event.control >> 10 & 0x3f != TRB_COMMAND_COMPLETION {
            return None;
        }
        let index = self.commands.iter().position(|entry| {
            entry
                .as_ref()
                .is_some_and(|command| command.request == event.parameter)
        })?;
        let command = self.commands[index].as_ref()?;
        let slot = event.control >> 24;
        let context = event.control >> 16 & 0x1f;
        let device = self.device(command.device);
        let stale = device.is_none_or(|record| {
            record.generation != command.generation || record.disabled
        });
        if stale {
            self.commands[index] = None;
            return None;
        }
        let valid = device.is_some_and(|record| {
            record.slot == slot && (command.context == 0 || command.context == context)
        });
        if !valid {
            return None;
        }
        let command = self.commands[index].take()?;
        Some((command.kind, event.status >> 24))
    }

    /// Start cancellation. The returned device/context identifies the endpoint
    /// which the hardware driver must stop before releasing the bounce page.
    pub(super) fn begin_cancel(
        &mut self,
        handle: TransferHandle,
    ) -> Result<(TransferResult, Option<(u32, u32)>), Error> {
        let transfer = self.transfer_mut(handle).ok_or(Error::Transfer)?;
        if let Some(result) = transfer.result {
            let stop = (transfer.stop_required && !transfer.stop_done && !transfer.stop_pending)
                .then_some((transfer.slot, transfer.context));
            return Ok((result, stop));
        }
        transfer.result = Some(TransferResult {
            transferred: transfer.actual,
            status: TransferStatus::Cancelled,
        });
        transfer.require_quiescence();
        Ok((
            transfer.result.unwrap(),
            Some((transfer.slot, transfer.context)),
        ))
    }

    pub(super) fn stop_completed(&mut self, handle: TransferHandle, code: u32) {
        let (device, context) = if let Some(transfer) = self.transfer_mut(handle) {
            transfer.stop_pending = false;
            if code == SUCCESS {
                transfer.stop_done = true;
                transfer.stop_failed = false;
            } else {
                transfer.stop_done = false;
                transfer.stop_failed = true;
            }
            (transfer.device, transfer.context)
        } else {
            return;
        };
        if context as usize >= 32 {
            return;
        }
        if let Some(record) = self.device_mut(device) {
            let state = &mut record.teardown[context as usize];
            state.stop_pending = false;
            state.stop_done = code == SUCCESS;
            state.stop_failed = code != SUCCESS;
        }
    }

    pub(super) fn dequeue_completed(&mut self, handle: TransferHandle, code: u32) {
        let (device, context) = if let Some(transfer) = self.transfer_mut(handle) {
            transfer.dequeue_pending = false;
            if code == SUCCESS {
                transfer.dequeue_done = true;
                transfer.dequeue_failed = false;
            } else {
                transfer.dequeue_done = false;
                transfer.dequeue_failed = true;
            }
            (transfer.device, transfer.context)
        } else {
            return;
        };
        if context as usize >= 32 {
            return;
        }
        if let Some(record) = self.device_mut(device) {
            let state = &mut record.teardown[context as usize];
            state.dequeue_pending = false;
            state.dequeue_done = code == SUCCESS;
            state.dequeue_failed = code != SUCCESS;
            if code == SUCCESS {
                state.active = false;
            }
        }
    }

    pub(super) fn disable_completed(&mut self, device: DeviceHandle, success: bool) {
        if let Some(record) = self.device_mut(device) {
            record.disable_pending = false;
        }
        if success {
            for transfer in self.transfers.iter_mut().flatten() {
                if transfer.device == device {
                    transfer.slot_disabled = true;
                    transfer.stop_pending = false;
                    transfer.dequeue_pending = false;
                }
            }
        }
    }

    /// Invalidate a device immediately, including all of its outstanding handles.
    pub(super) fn disconnect(&mut self, device: DeviceHandle) -> Result<(), Error> {
        let record = self.device_mut(device).ok_or(Error::Disconnected)?;
        if record.status.state == DeviceState::Connected {
            record.status = DeviceStatus::disconnected(DisconnectReason::Removed);
        }
        record.retiring = true;
        for transfer in self.transfers.iter_mut().flatten() {
            if transfer.device == device && transfer.result.is_none() {
                transfer.result = Some(TransferResult {
                    transferred: transfer.actual,
                    status: TransferStatus::Disconnected,
                });
                transfer.require_quiescence();
            }
        }
        Ok(())
    }

    pub(super) fn has_descendant(&self, device: DeviceHandle) -> bool {
        self.devices.iter().flatten().any(|candidate| {
            if candidate.handle == device {
                return false;
            }
            let mut parent = candidate.parent;
            for _ in 0..super::MAX_SLOTS {
                let Some((handle, _)) = parent else {
                    break;
                };
                if handle == device {
                    return true;
                }
                parent = self.device(handle).and_then(|record| record.parent);
            }
            false
        })
    }

    pub(super) fn disconnect_descendants(&mut self, device: DeviceHandle) -> Result<(), Error> {
        let mut invalidated: [Option<DeviceHandle>; super::MAX_SLOTS] =
            [const { None }; super::MAX_SLOTS];
        invalidated[0] = Some(device);
        loop {
            let candidates: [Option<DeviceHandle>; super::MAX_SLOTS] =
                core::array::from_fn(|index| {
                    self.devices[index].as_ref().map(|record| record.handle)
                });
            let mut changed = false;
            for candidate in candidates.into_iter().flatten() {
                if invalidated.iter().flatten().any(|known| *known == candidate) {
                    continue;
                }
                let parent = self.device(candidate).and_then(|record| record.parent);
                let descendant = parent.is_some_and(|(parent, _)| {
                    invalidated.iter().flatten().any(|known| *known == parent)
                });
                if !descendant {
                    continue;
                }
                self.disconnect(candidate)?;
                let slot = invalidated
                    .iter()
                    .position(Option::is_none)
                    .ok_or(Error::Buffer)?;
                invalidated[slot] = Some(candidate);
                changed = true;
            }
            if !changed {
                return Ok(());
            }
        }
    }

    pub(super) fn device_status(&self, device: DeviceHandle) -> Result<DeviceStatus, Error> {
        Ok(self.device(device).ok_or(Error::Disconnected)?.status)
    }

    pub(super) fn transfers_quiescent(&self, device: DeviceHandle) -> bool {
        self.transfers.iter().flatten().all(|transfer| {
            transfer.device != device || transfer.result.is_some() && transfer.release_ready()
        })
    }

    pub(super) fn dequeue_parameter(&self, handle: TransferHandle) -> Option<u64> {
        let transfer = self.transfer(handle)?;
        let device = self.device(transfer.device)?;
        let ring = if transfer.context == 1 {
            &device.control
        } else {
            &device
                .endpoints
                .iter()
                .flatten()
                .find(|endpoint| endpoint.context == transfer.context)?
                .ring
        };
        Some(ring.page + (ring.next * size_of::<super::Trb>()) as u64 | u64::from(ring.cycle))
    }
}

fn failure_code(code: u32) -> TransferStatus {
    if code == STALLED {
        TransferStatus::Stalled
    } else {
        TransferStatus::Error
    }
}

fn copy_release_data(
    input: bool,
    length: usize,
    actual: usize,
    output: &mut [u8],
    mut read: impl FnMut(usize) -> u8,
) -> Result<(), Error> {
    if length > USB_TRANSFER_BYTES || output.len() != length || actual > length {
        return Err(Error::Transfer);
    }
    if input {
        for index in 0..actual {
            output[index] = read(index);
        }
    }
    Ok(())
}

/// xHCI slot-context route string: four bits per downstream hub port.
pub(super) fn xhci_route(route: HubRoute) -> u32 {
    route
        .ports()
        .iter()
        .enumerate()
        .fold(0u32, |value, (index, port)| {
            value | (u32::from(*port) & 0x0f) << (index * 4)
        })
}

fn endpoint_context(number: u8, direction: EndpointDirection) -> u32 {
    u32::from(context_of(number, direction == EndpointDirection::In))
}

fn endpoint_kind(kind: TransferType, direction: EndpointDirection) -> Result<u32, Error> {
    match (kind, direction) {
        (TransferType::Bulk, EndpointDirection::Out) => Ok(2),
        (TransferType::Bulk, EndpointDirection::In) => Ok(6),
        (TransferType::Interrupt, EndpointDirection::Out) => Ok(3),
        (TransferType::Interrupt, EndpointDirection::In) => Ok(7),
        _ => Err(Error::Unsupported),
    }
}

impl Controller {
    fn adapter_command(
        &mut self,
        parameter: u64,
        control: u32,
        kind: AdapterCommandKind,
    ) -> Result<(), Error> {
        let index = self
            .adapter
            .commands
            .iter()
            .position(Option::is_none)
            .ok_or(Error::Buffer)?;
        let (device, context) = match kind {
            AdapterCommandKind::Stop { transfer }
            | AdapterCommandKind::Dequeue { transfer } => {
                let entry = self.adapter.transfer(transfer).ok_or(Error::Transfer)?;
                (entry.device, entry.context)
            }
            AdapterCommandKind::StopEndpoint { device, context }
            | AdapterCommandKind::DequeueEndpoint { device, context, .. } => (device, context),
            AdapterCommandKind::Disable { device } => (device, 0),
        };
        let generation = self
            .adapter
            .device(device)
            .map(|record| record.generation)
            .unwrap_or(0);
        let request = self.commands.next_request();
        if self.adapter.commands.iter().flatten().any(|command| command.request == request) {
            return Err(Error::Buffer);
        }
        let request = self.commands.push(parameter, 0, control);
        self.adapter.commands[index] = Some(AdapterCommand {
            request,
            kind,
            device,
            context,
            generation,
        });
        compiler_fence(Ordering::SeqCst);
        self.write(self.doorbells, 0);
        Ok(())
    }

    fn adapter_queue_stop(
        &mut self,
        handle: TransferHandle,
        slot: u32,
        context: u32,
    ) -> Result<(), Error> {
        {
            let transfer = self.adapter.transfer_mut(handle).ok_or(Error::Transfer)?;
            if transfer.stop_done || transfer.stop_pending || transfer.dequeue_pending {
                return Ok(());
            }
            transfer.stop_pending = true;
            transfer.stop_failed = false;
        }
        let result = self.adapter_command(
            0,
            super::TRB_STOP_ENDPOINT << 10 | slot << 24 | context << 16,
            AdapterCommandKind::Stop { transfer: handle },
        );
        if result.is_err() {
            if let Some(transfer) = self.adapter.transfer_mut(handle) {
                transfer.stop_pending = false;
            }
        }
        result
    }

    fn adapter_queue_dequeue(&mut self, handle: TransferHandle) -> Result<(), Error> {
        let (parameter, slot, context) = {
            let transfer = self.adapter.transfer(handle).ok_or(Error::Transfer)?;
            if transfer.dequeue_done || transfer.dequeue_pending || !transfer.stop_done {
                return Ok(());
            }
            let parameter = self
                .adapter
                .dequeue_parameter(handle)
                .ok_or(Error::Disconnected)?;
            (parameter, transfer.slot, transfer.context)
        };
        {
            let transfer = self.adapter.transfer_mut(handle).ok_or(Error::Transfer)?;
            transfer.dequeue_pending = true;
            transfer.dequeue_failed = false;
        }
        let result = self.adapter_command(
            parameter,
            super::TRB_SET_DEQUEUE << 10 | slot << 24 | context << 16,
            AdapterCommandKind::Dequeue { transfer: handle },
        );
        if result.is_err() {
            if let Some(transfer) = self.adapter.transfer_mut(handle) {
                transfer.dequeue_pending = false;
            }
        }
        result
    }

    fn adapter_queue_stop_endpoint(
        &mut self,
        device: DeviceHandle,
        context: u32,
    ) -> Result<(), Error> {
        if context as usize >= 32 {
            return Err(Error::Unsupported);
        }
        let slot = {
            let record = self.adapter.device_mut(device).ok_or(Error::Disconnected)?;
            let state = &mut record.teardown[context as usize];
            if !state.active || state.stop_done || state.stop_pending || state.dequeue_pending {
                return Ok(());
            }
            state.stop_pending = true;
            state.stop_failed = false;
            record.slot
        };
        let result = self.adapter_command(
            0,
            super::TRB_STOP_ENDPOINT << 10 | slot << 24 | context << 16,
            AdapterCommandKind::StopEndpoint { device, context },
        );
        if result.is_err() {
            if let Some(record) = self.adapter.device_mut(device) {
                record.teardown[context as usize].stop_pending = false;
            }
        }
        result
    }

    fn adapter_queue_dequeue_endpoint(
        &mut self,
        device: DeviceHandle,
        context: u32,
        parameter: u64,
    ) -> Result<(), Error> {
        if context as usize >= 32 {
            return Err(Error::Unsupported);
        }
        let slot = {
            let record = self.adapter.device_mut(device).ok_or(Error::Disconnected)?;
            let state = &mut record.teardown[context as usize];
            if !state.active
                || !state.stop_done
                || !state.dequeue_required
                || state.dequeue_done
                || state.dequeue_pending
            {
                return Ok(());
            }
            state.dequeue_pending = true;
            state.dequeue_failed = false;
            record.slot
        };
        let result = self.adapter_command(
            parameter,
            super::TRB_SET_DEQUEUE << 10 | slot << 24 | context << 16,
            AdapterCommandKind::DequeueEndpoint { device, context, parameter },
        );
        if result.is_err() {
            if let Some(record) = self.adapter.device_mut(device) {
                record.teardown[context as usize].dequeue_pending = false;
            }
        }
        result
    }

    fn adapter_command_done(&mut self, kind: AdapterCommandKind, code: u32) {
        match kind {
            AdapterCommandKind::Stop { transfer } => {
                self.adapter.stop_completed(transfer, code);
                if code != SUCCESS {
                    return;
                }
                let _ = self.adapter_queue_dequeue(transfer);
            }
            AdapterCommandKind::Dequeue { transfer } => {
                self.adapter.dequeue_completed(transfer, code);
            }
            AdapterCommandKind::StopEndpoint { device, context } => {
                if context as usize >= 32 {
                    return;
                }
                if let Some(record) = self.adapter.device_mut(device) {
                    let state = &mut record.teardown[context as usize];
                    state.stop_pending = false;
                    state.stop_done = code == SUCCESS;
                    state.stop_failed = code != SUCCESS;
                }
                if code == SUCCESS {
                    let parameter = self
                        .adapter
                        .device(device)
                        .map(|record| record.teardown[context as usize].dequeue_parameter)
                        .unwrap_or(0);
                    let _ = self.adapter_queue_dequeue_endpoint(device, context, parameter);
                }
            }
            AdapterCommandKind::DequeueEndpoint { device, context, .. } => {
                if context as usize >= 32 {
                    return;
                }
                if let Some(record) = self.adapter.device_mut(device) {
                    let state = &mut record.teardown[context as usize];
                    state.dequeue_pending = false;
                    state.dequeue_done = code == SUCCESS;
                    state.dequeue_failed = code != SUCCESS;
                    if code == SUCCESS {
                        state.active = false;
                    }
                }
            }
            AdapterCommandKind::Disable { device } => {
                let success = code == SUCCESS;
                self.adapter.disable_completed(device, success);
                if success {
                    if let Some(record) = self.adapter.device_mut(device) {
                        record.disabled = true;
                        record.disable_pending = false;
                    }
                    let slot = self.adapter.device(device).map(|record| record.slot);
                    if let Some(slot) = slot.and_then(|slot| disk_index(slot)) {
                        self.retired_events[slot] = self.event_epoch + RING_ENTRIES as u64;
                    }
                } else if let Some(record) = self.adapter.device_mut(device) {
                    record.disable_pending = false;
                }
            }
        }
    }

    pub(super) fn adapter_event(&mut self, event: Trb) -> bool {
        if let Some((kind, code)) = self.adapter.route_command(event) {
            self.adapter_command_done(kind, code);
            return true;
        }
        if self.adapter.route_hub_event(event) {
            crate::sched::notify(mantos_core::sched::EVENT_OTHER);
            return true;
        }
        let Some(handle) = self.adapter.route_transfer(event) else {
            return false;
        };
        let stop = {
            let transfer = self.adapter.transfer(handle).expect("routed transfer");
            if transfer.stop_required && !transfer.stop_pending && !transfer.stop_done {
                Some((transfer.slot, transfer.context))
            } else {
                None
            }
        };
        if let Some((slot, context)) = stop {
            let _ = self.adapter_queue_stop(handle, slot, context);
        }
        crate::sched::notify(mantos_core::sched::EVENT_OTHER);
        true
    }

    fn free_adapter_device(mut device: AdapterDevice) {
        device.memory.free();
    }

    fn retire_adapter_device(&mut self, handle: DeviceHandle) {
        let Some(index) = self
            .adapter
            .devices
            .iter()
            .position(|entry| entry.as_ref().is_some_and(|device| device.handle == handle))
        else {
            return;
        };
        let slot = self.adapter.devices[index]
            .as_ref()
            .map(|device| device.slot);
        if let Some(device) = self.adapter.devices[index].take() {
            if let Some(slot) = slot {
                store(self.contexts, slot as usize * 8, 0u64);
            }
            Self::free_adapter_device(device);
        }
    }

    fn adapter_config_control(
        &mut self,
        device: &mut AdapterDevice,
        setup: Setup,
        length: usize,
    ) -> Result<usize, Error> {
        let buffer = device.memory.buffer;
        self.adapter_config_control_buffer(device, setup, length, buffer)
    }

    fn adapter_config_control_buffer(
        &mut self,
        device: &mut AdapterDevice,
        setup: Setup,
        length: usize,
        buffer: u64,
    ) -> Result<usize, Error> {
        if length > USB_TRANSFER_BYTES {
            return Err(Error::Buffer);
        }
        let mut ring = core::mem::replace(
            &mut device.control,
            Ring {
                page: 0,
                next: 0,
                cycle: CYCLE,
            },
        );
        device.control_active = true;
        let result =
            self.control_transfer(device.slot, &mut ring, setup.bytes(length as u16), buffer);
        device.control = ring;
        device.control_active = false;
        if result.is_err() {
            device.teardown[1].active = true;
        }
        result
    }

    /// A synchronous control request on an installed device. The device stays
    /// registered so events for its other endpoints continue to be routed.
    fn adapter_control_existing(
        &mut self,
        handle: DeviceHandle,
        buffer: u64,
        setup: Setup,
        length: usize,
    ) -> Result<usize, Error> {
        if length > USB_TRANSFER_BYTES || (length != 0 && buffer == 0) {
            return Err(Error::Buffer);
        }
        {
            self.adapter.connected_device(handle)?;
            if self.adapter_busy(handle, 1) {
                return Err(Error::Transfer);
            }
        }
        let (slot, mut ring) = {
            let device = self.adapter.device_mut(handle).ok_or(Error::Disconnected)?;
            device.control_active = true;
            (
                device.slot,
                core::mem::replace(
                    &mut device.control,
                    Ring {
                        page: 0,
                        next: 0,
                        cycle: CYCLE,
                    },
                ),
            )
        };
        let result = self.control_transfer(slot, &mut ring, setup.bytes(length as u16), buffer);
        let retiring = if let Some(device) = self.adapter.device_mut(handle) {
            device.control = ring;
            device.control_active = false;
            if result.is_err() {
                device.teardown[1].active = true;
            }
            device.retiring
        } else {
            true
        };
        if result.is_err() || retiring {
            let _ = self.disconnect_adapter(handle);
        }
        result
    }

    fn adapter_hub_request(
        &mut self,
        handle: DeviceHandle,
        setup: Setup,
        length: usize,
    ) -> Result<usize, Error> {
        let buffer = self
            .adapter
            .device(handle)
            .map(|device| device.memory.hub_buffer)
            .ok_or(Error::Disconnected)?;
        self.adapter_control_existing(handle, buffer, setup, length)
    }

    fn adapter_hub_status(&mut self, handle: DeviceHandle, port: u8) -> Result<(u16, u16), Error> {
        let actual = self.adapter_hub_request(
            handle,
            Setup {
                request_type: 0xa3,
                request: 0,
                value: 0,
                index: u16::from(port),
            },
            4,
        )?;
        if actual != 4 {
            return Err(Error::Transfer);
        }
        let buffer = self
            .adapter
            .device(handle)
            .map(|device| device.memory.hub_buffer)
            .ok_or(Error::Disconnected)?;
        Ok((
            u16::from_le(load::<u16>(buffer, 0)),
            u16::from_le(load::<u16>(buffer, 2)),
        ))
    }

    fn adapter_hub_feature(
        &mut self,
        handle: DeviceHandle,
        port: u8,
        request: u8,
        feature: u16,
    ) -> Result<(), Error> {
        let actual = self.adapter_hub_request(
            handle,
            Setup {
                request_type: 0x23,
                request,
                value: feature,
                index: u16::from(port),
            },
            0,
        )?;
        (actual == 0).then_some(()).ok_or(Error::Transfer)
    }

    fn adapter_hub_clear_changes(
        &mut self,
        handle: DeviceHandle,
        port: u8,
        changes: u16,
        hub_speed: u32,
    ) -> Result<(), Error> {
        if hub_speed >= 4 {
            for (bit, feature) in [
                (0, 16),
                (1, 17),
                (3, 19),
                (5, HUB_PORT_RESET_CHANGE_FEATURE),
                (6, 25),
                (7, 26),
            ] {
                if changes & (1 << bit) != 0 {
                    self.adapter_hub_feature(handle, port, 1, feature)?;
                }
            }
        } else {
            for bit in 0..=4 {
                if changes & (1 << bit) != 0 {
                    self.adapter_hub_feature(handle, port, 1, 16 + bit)?;
                }
            }
        }
        Ok(())
    }

    pub(super) fn adapter_location_valid(&self, location: AdapterLocation) -> bool {
        let Some((parent, port)) = location.parent else {
            return true;
        };
        let Ok(parent) = self.adapter.connected_device(parent) else {
            return false;
        };
        if parent.hub_ports == 0 || parent.port != location.root_port {
            return false;
        }
        if port == 0 || port > MAX_HUB_PORTS as u8 {
            return false;
        }
        let mut route = parent.route;
        route.push(port).is_ok() && route == location.route
    }

    /// Configure all alternate-zero bulk and interrupt endpoints of a device.
    /// The slot, its input context, and its control ring remain owned by the
    /// adapter record after this function succeeds.
    pub(super) fn adapter_enumerate(
        &mut self,
        location: AdapterLocation,
        slot: u32,
        speed: u32,
        ring: &mut Ring,
        memory: &mut SlotMemory,
        identity: DeviceDescriptor,
        descriptor_length: usize,
    ) -> Result<DeviceHandle, Error> {
        if self.adapter.devices.iter().all(Option::is_some) {
            return Err(Error::Buffer);
        }
        let port = location.root_port;
        let mut device = AdapterDevice {
            slot,
            port,
            speed,
            generation: 0,
            handle: DeviceHandle(0),
            identity,
            route: location.route,
            parent: location.parent,
            hub_ports: 0,
            hub_power: 0,
            hub_multi: false,
            hub_children: [const { None }; MAX_HUB_PORTS],
            hub_event_request: 0,
            hub_event_pending: false,
            hub_event_context: 0,
            hub_changed: 0,
            control_active: false,
            status: DeviceStatus::connected(),
            control: core::mem::replace(
                ring,
                Ring {
                    page: 0,
                    next: 0,
                    cycle: CYCLE,
                },
            ),
            memory: core::mem::take(memory),
            teardown: [TeardownEndpoint::default(); 32],
            endpoints: [const { None }; USB_ENDPOINTS],
            retiring: false,
            disabled: false,
            disable_pending: false,
        };
        let configured = (|| -> Result<(), Error> {
            if !self.adapter_location_valid(location) {
                return Err(Error::Disconnected);
            }
            let configuration = if descriptor_length != 0 {
                let bytes = unsafe {
                    core::slice::from_raw_parts(
                        super::pointer::<u8>(device.memory.buffer, 0),
                        descriptor_length,
                    )
                };
                parse_configuration(bytes)?
            } else {
                let get = |value: u16| Setup {
                    request_type: 0x80,
                    request: 6,
                    value,
                    index: 0,
                };
                if self.adapter_config_control(&mut device, get(0x0200), 9)? != 9 {
                    return Err(Error::Descriptor);
                }
                let total = usize::from(u16::from_le(load::<u16>(device.memory.buffer, 2)));
                if !(9..=USB_TRANSFER_BYTES).contains(&total) {
                    return Err(Error::Descriptor);
                }
                if self.adapter_config_control(&mut device, get(0x0200), total)? != total {
                    return Err(Error::Descriptor);
                }
                let bytes = unsafe {
                    core::slice::from_raw_parts(
                        super::pointer::<u8>(device.memory.buffer, 0),
                        total,
                    )
                };
                parse_configuration(bytes)?
            };
            let hub_protocol = configuration
                .settings()
                .find(|setting| setting.id.alternate == 0 && setting.class == super::HUB_CLASS)
                .map_or(identity.protocol, |setting| setting.protocol);
            let is_hub = identity.class == super::HUB_CLASS
                || configuration
                    .settings()
                    .any(|setting| setting.id.alternate == 0 && setting.class == super::HUB_CLASS);
            if is_hub {
                if device.memory.hub_buffer != 0 {
                    return Err(Error::Buffer);
                }
                device.memory.hub_buffer = page().ok_or(Error::Buffer)?;
                device.memory.hub_event_buffer = page().ok_or(Error::Buffer)?;
                let buffer = device.memory.hub_buffer;
                let descriptor_type: u8 = if speed >= 4 { 0x2a } else { 0x29 };
                let actual = self.adapter_config_control_buffer(
                    &mut device,
                    Setup {
                        request_type: 0xa0,
                        request: 6,
                        value: u16::from(descriptor_type) << 8,
                        index: 0,
                    },
                    9,
                    buffer,
                )?;
                let bytes =
                    unsafe { core::slice::from_raw_parts(super::pointer::<u8>(buffer, 0), actual) };
                let (ports, power, multi) = parse_hub_descriptor(bytes, speed, hub_protocol)?;
                device.hub_ports = ports;
                device.hub_power = power;
                device.hub_multi = multi;
            }
            let select_multi = device.hub_multi;
            let alternate = u8::from(select_multi);
            let mut selected = false;
            let mut selected_interface = 0;
            let mut add = 1u32;
            let mut last = 1u32;
            let mut count = 0usize;
            for setting in configuration
                .settings()
                .filter(|setting| setting.id.alternate == alternate)
            {
                if select_multi {
                    if selected {
                        return Err(Error::Unsupported);
                    }
                    selected = true;
                    selected_interface = setting.id.number;
                }
                for endpoint in setting.endpoints() {
                    if endpoint.transfer_type == TransferType::Isochronous {
                        return Err(Error::Unsupported);
                    }
                    if count == USB_ENDPOINTS {
                        return Err(Error::Buffer);
                    }
                    if endpoint.transfer_type == TransferType::Bulk
                        && !super::valid_packet(endpoint.max_packet_size, speed)
                    {
                        return Err(Error::Unsupported);
                    }
                    let context = endpoint_context(endpoint.number, endpoint.direction);
                    if device
                        .endpoints
                        .iter()
                        .flatten()
                        .any(|known| known.context == context)
                    {
                        return Err(Error::Descriptor);
                    }
                    let kind = endpoint_kind(endpoint.transfer_type, endpoint.direction)?;
                    let (max_burst, max_esit) = if speed >= 4 {
                        match (endpoint.max_burst, endpoint.max_esit_payload) {
                            (Some(burst), Some(esit)) if burst <= 15 => (burst, esit),
                            _ => return Err(Error::Unsupported),
                        }
                    } else {
                        match (endpoint.max_burst, endpoint.max_esit_payload) {
                            (None, None) => (0, endpoint.max_packet_size),
                            _ => return Err(Error::Unsupported),
                        }
                    };
                    let endpoint_ring = Ring::new().ok_or(Error::Buffer)?;
                    if device.memory.endpoint_ring_count == USB_ENDPOINTS {
                        physical::zero_page(endpoint_ring.page);
                        physical::free_page(endpoint_ring.page);
                        return Err(Error::Buffer);
                    }
                    device.memory.endpoint_rings[device.memory.endpoint_ring_count] =
                        endpoint_ring.page;
                    device.memory.endpoint_ring_count += 1;
                    let packet = u32::from(endpoint.max_packet_size);
                    let at = (context as usize + 1) * self.context_size;
                    let endpoint_interval = if endpoint.transfer_type == TransferType::Interrupt {
                        interval(speed, endpoint.interval) << 16
                    } else {
                        0
                    };
                    store(device.memory.input, at, endpoint_interval);
                    store(
                        device.memory.input,
                        at + 4,
                        3u32 << 1
                            | kind << 3
                            | u32::from(max_burst) << 8
                            | packet << 16,
                    );
                    store(
                        device.memory.input,
                        at + 8,
                        endpoint_ring.page | u64::from(CYCLE),
                    );
                    store(
                        device.memory.input,
                        at + 16,
                        u32::from(max_esit) << 16 | packet,
                    );
                    device.endpoints[count] = Some(AdapterEndpoint {
                        context,
                        address: endpoint.address(),
                        kind: endpoint.transfer_type,
                        packet: endpoint.max_packet_size,
                        interval: endpoint.interval,
                        ring: endpoint_ring,
                    });
                    count += 1;
                    add |= 1 << context;
                    last = last.max(context);
                }
            }
            if select_multi && !selected {
                return Err(Error::Unsupported);
            }
            let multi_add = add;
            let multi_last = last;
            if select_multi {
                add = 1;
                last = 1;
            }
            store(device.memory.input, 4, add);
            let slot_context = self.context_size;
            let old = load::<u32>(device.memory.input, slot_context);
            let route = xhci_route(device.route);
            let hub = u32::from(device.hub_ports != 0) << 26;
            store(
                device.memory.input,
                slot_context,
                (old & !(0x000f_ffff | 1 << 26 | 0x1f << 27)) | route | hub | last << 27,
            );
            let old_info2 = load::<u32>(device.memory.input, slot_context + 4);
            store(
                device.memory.input,
                slot_context + 4,
                (old_info2 & 0x00ff_ffff) | u32::from(device.hub_ports) << 24,
            );
            if device.hub_ports != 0 {
                self.command(
                    device.memory.input,
                    super::TRB_EVALUATE_CONTEXT << 10 | slot << 24,
                )
                .ok_or(Error::Transfer)?;
            }
            self.command(
                device.memory.input,
                super::TRB_CONFIGURE_ENDPOINT << 10 | slot << 24,
            )
            .ok_or(Error::Transfer)?;
            self.adapter_config_control(
                &mut device,
                Setup {
                    request_type: 0,
                    request: 9,
                    value: u16::from(configuration.configuration),
                    index: 0,
                },
                0,
            )?;
            if select_multi {
                self.adapter_config_control(
                    &mut device,
                    Setup {
                        request_type: 0x01,
                        request: 11,
                        value: u16::from(alternate),
                        index: u16::from(selected_interface),
                    },
                    0,
                )?;
                store(device.memory.input, 4, multi_add);
                let current = load::<u32>(device.memory.input, slot_context);
                store(
                    device.memory.input,
                    slot_context,
                    (current & !(0x1f << 27)) | multi_last << 27,
                );
                self.command(
                    device.memory.input,
                    super::TRB_CONFIGURE_ENDPOINT << 10 | slot << 24,
                )
                .ok_or(Error::Transfer)?;
            }

            if is_hub && speed >= 4 && !device.route.ports().is_empty() {
                let depth = (device.route.ports().len() - 1) as u16;
                self.adapter_config_control(
                    &mut device,
                    Setup {
                        request_type: 0x20,
                        request: 12,
                        value: depth,
                        index: 0,
                    },
                    0,
                )?;
            }
            if !self.adapter_location_valid(location) {
                return Err(Error::Disconnected);
            }
            Ok(())
        })();
        if let Err(error) = configured {
            device.retiring = true;
            device.status = DeviceStatus::disconnected(DisconnectReason::Fault);
            self.adapter.install_device(device)?;
            return Err(error);
        }
        let handle = self.adapter.install_device(device)?;
        self.scan_adapter_hub(handle, true);
        Ok(handle)
    }

    fn adapter_hub_info(&self, handle: DeviceHandle) -> Option<AdapterHubInfo> {
        let device = self.adapter.device(handle)?;
        (device.hub_ports != 0 && !device.retiring).then_some(AdapterHubInfo {
            handle,
            root_port: device.port,
            route: device.route,
            speed: device.speed,
            ports: device.hub_ports,
            power: device.hub_power,
            multi: device.hub_multi,
        })
    }

    fn adapter_wait_hub_port(
        &mut self,
        hub: AdapterHubInfo,
        port: u8,
        resetting: bool,
    ) -> Result<u32, Error> {
        let mut stable = 0;
        for _ in 0..100 {
            let (status, changes) = self.adapter_hub_status(hub.handle, port)?;
            if status & HUB_PORT_OVER_CURRENT != 0 {
                return Err(Error::Transfer);
            }
            self.adapter_hub_clear_changes(hub.handle, port, changes, hub.speed)?;
            let connected = hub_connected(hub.speed, status);
            if !connected {
                if resetting {
                    return Err(Error::Disconnected);
                }
                if !hub_power_present(hub.speed, status) {
                    self.adapter_hub_feature(hub.handle, port, 3, 8)?;
                    let milliseconds = (u32::from(hub.power) * 2).max(100);
                    pause(u64::from((milliseconds + 9) / 10));
                } else {
                    pause(1);
                }
                stable = 0;
                continue;
            }
            if resetting {
                if hub.speed >= 4 && status & HUB_PORT_ENABLE != 0 && status & 0x01e0 == 0 {
                    return Ok(hub_port_speed(hub.speed, status));
                }
                if hub_reset_change(hub.speed, changes) {
                    let ready = if hub.speed >= 4 {
                        status & (HUB_PORT_ENABLE | HUB_PORT_RESET) == HUB_PORT_ENABLE
                            && status & 0x01e0 == 0
                    } else {
                        status & (HUB_PORT_ENABLE | HUB_PORT_RESET | HUB_PORT_SUSPEND)
                            == HUB_PORT_ENABLE
                    };
                    if !ready {
                        return Err(Error::Transfer);
                    }
                    let speed = hub_port_speed(hub.speed, status);
                    pause(1);
                    return Ok(speed);
                }
            } else if changes & HUB_PORT_CONNECTION == 0 {
                stable += 1;
                if stable >= 2 {
                    return Ok(0);
                }
            } else {
                stable = 0;
            }
            pause(1);
        }
        Err(Error::Timeout)
    }

    fn adapter_enumerate_hub_child(
        &mut self,
        hub: AdapterHubInfo,
        port: u8,
        speed: u32,
    ) -> Result<DeviceHandle, Error> {
        let mut route = hub.route;
        route.push(port).map_err(|_| Error::Unsupported)?;
        let location = AdapterLocation {
            root_port: hub.root_port,
            route,
            parent: Some((hub.handle, port)),
            parent_speed: hub.speed,
            parent_multi: hub.multi,
        };
        self.describe_location(location, speed, 1, false, true)
            .map_err(|_| Error::Transfer)?;
        self.adapter
            .devices
            .iter()
            .flatten()
            .find(|device| {
                device.parent == Some((hub.handle, port))
                    && device.route == route
                    && !device.retiring
            })
            .map(|device| device.handle)
            .ok_or(Error::Transfer)
    }

    fn scan_adapter_hub_port(
        &mut self,
        hub: AdapterHubInfo,
        port: u8,
        initial: bool,
    ) -> Result<(), Error> {
        let index = usize::from(port - 1);
        let (mut status, mut changes) = self.adapter_hub_status(hub.handle, port)?;
        let old = self
            .adapter
            .device(hub.handle)
            .and_then(|device| device.hub_children[index]);
        let mut retired = false;
        if let Some(child) = old {
            match self.adapter.device(child) {
                None => {
                    retired = true;
                    if let Some(device) = self.adapter.device_mut(hub.handle) {
                        device.hub_children[index] = None;
                    }
                }
                Some(record) if record.retiring => return Ok(()),
                Some(_) if status & HUB_PORT_CONNECTION == 0 => {
                    self.disconnect_adapter(child)?;
                    return Ok(());
                }
                Some(_) if initial || changes & HUB_PORT_CONNECTION == 0 => {
                    self.adapter_hub_clear_changes(hub.handle, port, changes, hub.speed)?;
                    return Ok(());
                }
                Some(_) => {
                    self.disconnect_adapter(child)?;
                    return Ok(());
                }
            }
        }
        if !initial && !retired && changes == 0 && status & HUB_PORT_CONNECTION != 0 {
            return Ok(());
        }
        if status & HUB_PORT_OVER_CURRENT != 0 {
            return Err(Error::Transfer);
        }
        if !hub_power_present(hub.speed, status) {
            self.adapter_hub_feature(hub.handle, port, 3, 8)?;
            let milliseconds = (u32::from(hub.power) * 2).max(100);
            pause(u64::from((milliseconds + 9) / 10));
            (status, changes) = self.adapter_hub_status(hub.handle, port)?;
        }
        self.adapter_hub_clear_changes(hub.handle, port, changes, hub.speed)?;
        if status & HUB_PORT_CONNECTION == 0 {
            return Ok(());
        }
        if hub.speed < 4 {
            self.adapter_hub_feature(hub.handle, port, 3, 4)?;
        }
        let speed = self.adapter_wait_hub_port(hub, port, true)?;
        let child = self.adapter_enumerate_hub_child(hub, port, speed)?;
        let device = self
            .adapter
            .device_mut(hub.handle)
            .ok_or(Error::Disconnected)?;
        if device.hub_children[index].is_some() {
            return Err(Error::Transfer);
        }
        device.hub_children[index] = Some(child);
        Ok(())
    }

    fn arm_adapter_hub_event(&mut self, handle: DeviceHandle) -> Result<(), Error> {
        self.adapter.connected_device(handle)?;
        let buffer = self
            .adapter
            .device(handle)
            .map(|device| device.memory.hub_event_buffer)
            .ok_or(Error::Disconnected)?;
        if buffer == 0 {
            return Err(Error::Unsupported);
        }
        let (slot, context, packet, mut ring) = {
            let device = self.adapter.device_mut(handle).ok_or(Error::Disconnected)?;
            if device.hub_event_pending {
                return Ok(());
            }
            let Some(endpoint) = device.endpoints.iter_mut().flatten().find(|endpoint| {
                endpoint.kind == TransferType::Interrupt && endpoint.address & 0x80 != 0
            }) else {
                return Err(Error::Unsupported);
            };
            (
                device.slot,
                endpoint.context,
                endpoint.packet,
                core::mem::replace(
                    &mut endpoint.ring,
                    Ring {
                        page: 0,
                        next: 0,
                        cycle: CYCLE,
                    },
                ),
            )
        };
        let request = ring.push(
            buffer,
            u32::from(packet),
            super::TRB_NORMAL << 10 | INTERRUPT_ON_COMPLETION | INTERRUPT_ON_SHORT,
        );
        {
            let device = self.adapter.device_mut(handle).ok_or(Error::Disconnected)?;
            let endpoint = device
                .endpoints
                .iter_mut()
                .flatten()
                .find(|endpoint| endpoint.context == context)
                .ok_or(Error::Unsupported)?;
            endpoint.ring = ring;
            device.hub_event_request = request;
            device.hub_event_context = context;
            device.hub_event_pending = true;
        }
        compiler_fence(Ordering::SeqCst);
        self.write(self.doorbells + u64::from(slot) * 4, context);
        Ok(())
    }

    fn scan_adapter_hub(&mut self, handle: DeviceHandle, initial: bool) {
        let Some(hub) = self.adapter_hub_info(handle) else {
            return;
        };
        if let Some(device) = self.adapter.device_mut(handle) {
            device.hub_changed = 0;
        }
        for port in 1..=hub.ports {
            let _ = self.scan_adapter_hub_port(hub, port, initial);
        }
        let _ = self.arm_adapter_hub_event(handle);
    }

    fn scan_adapter_hubs(&mut self) {
        let handles: [Option<DeviceHandle>; super::MAX_SLOTS] = core::array::from_fn(|index| {
            self.adapter.devices[index]
                .as_ref()
                .map(|device| device.handle)
        });
        for handle in handles.into_iter().flatten() {
            if self.adapter_hub_info(handle).is_some() {
                self.scan_adapter_hub(handle, false);
            }
        }
    }

    fn adapter_busy(&self, device: DeviceHandle, context: u32) -> bool {
        if self.adapter.device(device).is_some_and(|record| {
            (context == 1 && record.control_active)
                || (record.hub_ports != 0 && record.hub_event_context == context)
        }) {
            return true;
        }
        self.adapter
            .transfers
            .iter()
            .flatten()
            .any(|transfer| transfer.device == device && transfer.context == context)
    }

    fn adapter_control(
        &mut self,
        device: DeviceHandle,
        setup: SetupPacket,
        data: &mut [u8],
    ) -> Result<TransferHandle, Error> {
        if usize::from(setup.length) != data.len() || data.len() > USB_TRANSFER_BYTES {
            return Err(Error::Buffer);
        }
        self.adapter.connected_device(device)?;
        if self.adapter_busy(device, 1) {
            return Err(Error::Transfer);
        }
        let slot = self.adapter.device(device).ok_or(Error::Disconnected)?.slot;
        let input = setup.setup.request_type & 0x80 != 0;
        let buffer = page().ok_or(Error::Buffer)?;
        if !input {
            for (index, byte) in data.iter().enumerate() {
                store(buffer, index, *byte);
            }
        }
        let record = AdapterTransfer {
            handle: TransferHandle(0),
            device,
            slot,
            context: 1,
            control: true,
            input,
            length: data.len(),
            actual: 0,
            buffer,
            requests: [0, 0],
            request_count: 2,
            data_done: data.is_empty(),
            dequeue_failed: false,
            slot_disabled: false,
            data_short: false,
            status_done: false,
            status_code: 0,
            result: None,
            stop_required: false,
            stop_pending: false,
            stop_done: false,
            stop_failed: false,
            dequeue_pending: false,
            dequeue_done: false,
        };
        let handle = match self.adapter.install_transfer(record) {
            Ok(handle) => handle,
            Err(error) => {
                physical::zero_page(buffer);
                physical::free_page(buffer);
                return Err(error);
            }
        };
        let mut ring = {
            let device = self.adapter.device_mut(device).ok_or(Error::Disconnected)?;
            core::mem::replace(
                &mut device.control,
                Ring {
                    page: 0,
                    next: 0,
                    cycle: CYCLE,
                },
            )
        };
        let requests = super::queue_control(&mut ring, setup.to_bytes(), buffer);
        if let Some(device) = self.adapter.device_mut(device) {
            device.control = ring;
        }
        if let Some(transfer) = self.adapter.transfer_mut(handle) {
            transfer.requests = requests;
        }
        compiler_fence(Ordering::SeqCst);
        self.write(self.doorbells + u64::from(slot) * 4, 1);
        Ok(handle)
    }

    fn adapter_data(
        &mut self,
        device: DeviceHandle,
        address: u8,
        data: &mut [u8],
    ) -> Result<TransferHandle, Error> {
        if data.len() > USB_TRANSFER_BYTES {
            return Err(Error::Buffer);
        }
        self.adapter.connected_device(device)?;
        let (slot, context, packet) = {
            let device = self.adapter.device(device).ok_or(Error::Disconnected)?;
            let endpoint = device.endpoint(address).ok_or(Error::Unsupported)?;
            if !matches!(endpoint.kind, TransferType::Bulk | TransferType::Interrupt)
                || endpoint.packet == 0
            {
                return Err(Error::Unsupported);
            }
            (device.slot, endpoint.context, endpoint.packet)
        };
        if self.adapter_busy(device, context) {
            return Err(Error::Transfer);
        }
        let input = address & 0x80 != 0;
        let buffer = page().ok_or(Error::Buffer)?;
        if !input {
            for (index, byte) in data.iter().enumerate() {
                store(buffer, index, *byte);
            }
        }
        let zero_length = !input && !data.is_empty() && data.len() % usize::from(packet) == 0;
        let record = AdapterTransfer {
            handle: TransferHandle(0),
            device,
            slot,
            context,
            control: false,
            input,
            length: data.len(),
            actual: 0,
            buffer,
            requests: [0, 0],
            request_count: if zero_length { 2 } else { 1 },
            data_done: false,
            dequeue_failed: false,
            slot_disabled: false,
            data_short: false,
            status_done: false,
            status_code: 0,
            result: None,
            stop_required: false,
            stop_pending: false,
            stop_done: false,
            stop_failed: false,
            dequeue_pending: false,
            dequeue_done: false,
        };
        let handle = match self.adapter.install_transfer(record) {
            Ok(handle) => handle,
            Err(error) => {
                physical::zero_page(buffer);
                physical::free_page(buffer);
                return Err(error);
            }
        };
        let mut ring = {
            let device = self.adapter.device_mut(device).ok_or(Error::Disconnected)?;
            let endpoint = device.endpoint_mut(address).ok_or(Error::Unsupported)?;
            core::mem::replace(
                &mut endpoint.ring,
                Ring {
                    page: 0,
                    next: 0,
                    cycle: CYCLE,
                },
            )
        };
        let first_flags = super::TRB_NORMAL << 10
            | INTERRUPT_ON_SHORT
            | if zero_length {
                0
            } else {
                INTERRUPT_ON_COMPLETION
            };
        let first = ring.push(buffer, data.len() as u32, first_flags);
        let second = if zero_length {
            ring.push(buffer, 0, super::TRB_NORMAL << 10 | INTERRUPT_ON_COMPLETION)
        } else {
            0
        };
        if let Some(device) = self.adapter.device_mut(device) {
            if let Some(endpoint) = device.endpoint_mut(address) {
                endpoint.ring = ring;
            }
        }
        if let Some(transfer) = self.adapter.transfer_mut(handle) {
            transfer.requests = [first, second];
        }
        compiler_fence(Ordering::SeqCst);
        self.write(self.doorbells + u64::from(slot) * 4, context);
        Ok(handle)
    }

    fn adapter_progress(&mut self, handle: TransferHandle) {
        if self.adapter.transfer(handle).is_some_and(|transfer| transfer.slot_disabled) {
            return;
        }
        let Some(_device) = self
            .adapter
            .transfer(handle)
            .and_then(|transfer| self.adapter.device(transfer.device))
        else {
            return;
        };
        let stop = self.adapter.transfer(handle).and_then(|transfer| {
            (transfer.stop_required && !transfer.stop_pending && !transfer.stop_done)
                .then_some((transfer.slot, transfer.context))
        });
        if let Some((slot, context)) = stop {
            let _ = self.adapter_queue_stop(handle, slot, context);
        }
        let dequeue = self.adapter.transfer(handle).is_some_and(|transfer| {
            transfer.stop_done && !transfer.dequeue_pending && !transfer.dequeue_done
        });
        if dequeue {
            let _ = self.adapter_queue_dequeue(handle);
        }
    }

    fn adapter_poll(&mut self, handle: TransferHandle) -> Result<Option<TransferResult>, Error> {
        self.poll_inner();
        self.adapter_progress(handle);
        let transfer = self.adapter.transfer(handle).ok_or(Error::Transfer)?;
        Ok(transfer.result)
    }

    fn adapter_cancel(&mut self, handle: TransferHandle) -> Result<TransferResult, Error> {
        self.poll_inner();
        let (result, stop) = self.adapter.begin_cancel(handle)?;
        if let Some((slot, context)) = stop {
            let _ = self.adapter_queue_stop(handle, slot, context);
        }
        Ok(result)
    }

    fn adapter_release_inner(
        &mut self,
        handle: TransferHandle,
        output: &mut [u8],
    ) -> Result<(), Error> {
        self.poll_inner();
        self.adapter_progress(handle);
        let index = self
            .adapter
            .transfers
            .iter()
            .position(|entry| {
                entry
                    .as_ref()
                    .is_some_and(|transfer| transfer.handle == handle)
            })
            .ok_or(Error::Transfer)?;
        let (input, buffer, length, actual, ready) = {
            let transfer = self.adapter.transfers[index]
                .as_ref()
                .ok_or(Error::Transfer)?;
            transfer.result.ok_or(Error::Transfer)?;
            (
                transfer.input,
                transfer.buffer,
                transfer.length,
                transfer.actual,
                transfer.release_ready(),
            )
        };
        if !ready || physical::kernel_pointer(buffer).is_none() {
            return Err(Error::Transfer);
        }
        copy_release_data(input, length, actual, output, |index| load(buffer, index))?;
        if !physical::zero_page(buffer) {
            return Err(Error::Transfer);
        }
        physical::free_page(buffer);
        self.adapter.transfers[index] = None;
        Ok(())
    }

    fn adapter_release(&mut self, handle: TransferHandle, output: &mut [u8]) -> Result<(), Error> {
        self.adapter_release_inner(handle, output)
    }

    fn adapter_clear_halt(&mut self, device: DeviceHandle, address: u8) -> Result<(), Error> {
        self.adapter.connected_device(device)?;
        let (slot, context) = {
            let device = self.adapter.device(device).ok_or(Error::Disconnected)?;
            let context = if address & 0x0f == 0 {
                1
            } else {
                device.endpoint(address).ok_or(Error::Unsupported)?.context
            };
            if self.adapter_busy(device.handle, context) || self.adapter_busy(device.handle, 1) {
                return Err(Error::Transfer);
            }
            (device.slot, context)
        };
        let setup = Setup {
            request_type: 0x02,
            request: 1,
            value: 0,
            index: u16::from(address),
        };
        self.adapter_control_existing(device, 0, setup, 0)?;
        let reset = self.command(
            0,
            super::TRB_RESET_ENDPOINT << 10 | slot << 24 | context << 16,
        );
        reset.ok_or(Error::Transfer)?;
        let next = {
            let device = self.adapter.device(device).ok_or(Error::Disconnected)?;
            let ring = if context == 1 {
                &device.control
            } else {
                &device.endpoint(address).ok_or(Error::Unsupported)?.ring
            };
            ring.page + (ring.next * size_of::<Trb>()) as u64 | u64::from(ring.cycle)
        };
        self.command(
            next,
            super::TRB_SET_DEQUEUE << 10 | slot << 24 | context << 16,
        )
        .ok_or(Error::Transfer)?;
        Ok(())
    }

    fn adapter_progress_device(&mut self, handle: DeviceHandle) {
        let transfers: [Option<TransferHandle>; MAX_ADAPTER_TRANSFERS] =
            core::array::from_fn(|index| {
                self.adapter.transfers[index].as_ref().map(|transfer| transfer.handle)
            });
        for transfer in transfers.into_iter().flatten() {
            if self.adapter.transfer(transfer).is_some_and(|entry| entry.device == handle) {
                self.adapter_progress(transfer);
            }
        }
        let (contexts, transfer_contexts, descendants) = {
            let Some(device) = self.adapter.device(handle) else {
                return;
            };
            let mut contexts = [false; 32];
            let mut transfer_contexts = [false; 32];
            contexts[1] = device.control_active;
            if device.hub_event_pending && (device.hub_event_context as usize) < 32 {
                contexts[device.hub_event_context as usize] = true;
            }
            for endpoint in device.endpoints.iter().flatten() {
                if (endpoint.context as usize) < 32
                    && self.adapter.transfers.iter().flatten().any(|transfer| {
                        transfer.device == handle
                            && transfer.context == endpoint.context
                            && (transfer.result.is_none() || !transfer.release_ready())
                    })
                {
                    transfer_contexts[endpoint.context as usize] = true;
                }
            }
            for (context, state) in device.teardown.iter().enumerate() {
                if state.active || state.stop_pending || state.dequeue_pending {
                    contexts[context] = true;
                }
            }
            (contexts, transfer_contexts, self.adapter.has_descendant(handle))
        };
        for context in 1..32 {
            if !contexts[context] || transfer_contexts[context] {
                continue;
            }
            let state = {
                let Some(device) = self.adapter.device_mut(handle) else {
                    return;
                };
                let state = &mut device.teardown[context];
                state.active = true;
                if state.stop_done && state.dequeue_required && !state.dequeue_done {
                    let ring = if context == 1 {
                        Some(device.control)
                    } else {
                        device
                            .endpoints
                            .iter()
                            .flatten()
                            .find(|endpoint| endpoint.context == context as u32)
                            .map(|endpoint| endpoint.ring)
                    };
                    if let Some(ring) = ring {
                        state.dequeue_parameter = ring.page
                            + (ring.next * size_of::<Trb>()) as u64
                            | u64::from(ring.cycle);
                    }
                }
                *state
            };
            if state.stop_pending || state.dequeue_pending {
                continue;
            }
            if !state.stop_done {
                let _ = self.adapter_queue_stop_endpoint(handle, context as u32);
            } else if state.dequeue_required && !state.dequeue_done {
                let _ = self.adapter_queue_dequeue_endpoint(
                    handle,
                    context as u32,
                    state.dequeue_parameter,
                );
            }
        }
        let ready = {
            let Some(device) = self.adapter.device(handle) else {
                return;
            };
            !device.control_active
                && !device.hub_event_pending
                && !descendants
                && self.adapter.transfers_quiescent(handle)
                && device.teardown.iter().all(|state| {
                    !state.active
                        || state.stop_done && state.dequeue_done && !state.stop_failed && !state.dequeue_failed
                })
        };
        if !ready || self.adapter.device(handle).is_none_or(|device| device.disable_pending) {
            return;
        }
        let slot = self.adapter.device(handle).map(|device| device.slot);
        if let Some(slot) = slot {
            if let Some(device) = self.adapter.device_mut(handle) {
                device.disable_pending = true;
            }
            let result = self.adapter_command(
                0,
                super::TRB_DISABLE_SLOT << 10 | slot << 24,
                AdapterCommandKind::Disable { device: handle },
            );
            if result.is_err() {
                if let Some(device) = self.adapter.device_mut(handle) {
                    device.disable_pending = false;
                }
            }
        }
    }

    fn disconnect_adapter(&mut self, handle: DeviceHandle) -> Result<(), Error> {
        self.adapter.disconnect(handle)?;
        // A hub removal invalidates the whole downstream generation. Descendants
        // are marked now; their own stop/disable commands are retried by the
        // regular invalidation pass when their control rings are quiescent.
        self.adapter.disconnect_descendants(handle)?;
        if self.enumeration_depth == 0 {
            self.adapter_progress_device(handle);
        }
        Ok(())
    }

    /// Invalidate removed devices and retry any unfinished teardown. This does
    /// not enumerate a replacement and is safe from the timer poll path.
    pub(super) fn invalidate_adapter(&mut self) {
        let handles: [Option<DeviceHandle>; super::MAX_SLOTS] = core::array::from_fn(|index| {
            self.adapter.devices[index]
                .as_ref()
                .map(|device| device.handle)
        });
        for handle in handles.into_iter().flatten() {
            let Some(device) = self.adapter.device(handle) else {
                continue;
            };
            if device.disabled {
                let drained = disk_index(device.slot).is_some_and(|index| {
                    self.event_epoch >= self.retired_events[index]
                });
                if drained {
                    self.retire_adapter_device(handle);
                }
                continue;
            }
            if device.retiring && device.disable_pending {
                continue;
            }
            if device.retiring {
                let _ = self.disconnect_adapter(handle);
                continue;
            }
            let port = device.port;
            if self.port(port) & super::CONNECTED == 0 {
                self.seen &= !super::port_bit(port);
                let _ = self.disconnect_adapter(handle);
            }
        }
    }

    fn legacy_port(&self, port: u32) -> bool {
        let bit = super::port_bit(port);
        self.dirty & bit != 0
            || self
                .device
                .as_ref()
                .is_some_and(|device| device.port == port)
            || self.disks.iter().flatten().any(|disk| disk.port == port)
            || self.inputs.iter().flatten().any(|input| input.port == port)
            || self.avm.as_ref().is_some_and(|device| device.port == port)
    }

    fn adapter_port_handles(&self, port: u32) -> [Option<DeviceHandle>; super::MAX_SLOTS] {
        core::array::from_fn(|index| {
            self.adapter.devices[index]
                .as_ref()
                .and_then(|device| (device.port == port).then_some(device.handle))
        })
    }

    fn enumerate_adapter_retry(&mut self, port: u32) {
        let bit = super::port_bit(port);
        if self.adapter_retry & bit == 0
            || self.legacy_port(port)
            || self.port(port) & super::CONNECTED == 0
            || self
                .adapter_port_handles(port)
                .iter()
                .flatten()
                .next()
                .is_some()
        {
            return;
        }
        self.adapter_retry &= !bit;
        if self.port_power {
            self.power_cycle(port);
        } else {
            self.reset_port(port);
        }
        self.enumerate_port(port, false);
    }

    /// Poll root-port changes in the shell/service context. A replacement is
    /// enumerated only after the old slot has been disabled; the retry bit
    /// preserves the change while asynchronous teardown is in progress.
    pub(super) fn hotplug(&mut self) {
        self.invalidate_adapter();
        for port in 1..=self.ports.min(63) {
            if self.legacy_port(port) {
                continue;
            }
            let bit = super::port_bit(port);
            let status = self.port(port);
            let old = self.adapter_port_handles(port);
            if status & super::PORT_CONNECT_CHANGE != 0 {
                self.set_port(port, super::PORT_CHANGES);
                if status & super::CONNECTED == 0 {
                    self.seen &= !bit;
                    self.adapter_retry &= !bit;
                    for handle in old.into_iter().flatten() {
                        let _ = self.disconnect_adapter(handle);
                    }
                    continue;
                }
                self.seen &= !bit;
                if old.iter().flatten().next().is_some() {
                    self.adapter_retry |= bit;
                    for handle in old.into_iter().flatten() {
                        if !self
                            .adapter
                            .device(handle)
                            .is_some_and(|device| device.retiring)
                        {
                            let _ = self.disconnect_adapter(handle);
                        }
                    }
                    continue;
                }
                self.adapter_retry |= bit;
            }
            self.enumerate_adapter_retry(port);
        }
        // Teardown may have completed since the first pass.
        for port in 1..=self.ports.min(63) {
            self.enumerate_adapter_retry(port);
        }
        self.scan_adapter_hubs();
    }
}

/// A copied description which does not borrow the controller.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct AdapterEndpointInfo {
    pub address: u8,
    pub kind: TransferType,
    pub packet_size: u16,
    pub interval: u8,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct AdapterDeviceInfo {
    pub handle: DeviceHandle,
    pub identity: DeviceDescriptor,
    pub speed: u32,
    pub route: HubRoute,
    pub status: DeviceStatus,
    pub endpoints: [Option<AdapterEndpointInfo>; USB_ENDPOINTS],
    pub endpoint_count: usize,
}

pub struct AdapterHost<'a>(pub(super) &'a mut Controller);

impl AdapterHost<'_> {
    /// Return all adapter generations, including disconnected records which are
    /// waiting for the controller to release their slot.
    pub fn devices(&self) -> [Option<DeviceHandle>; super::MAX_SLOTS] {
        core::array::from_fn(|index| {
            self.0.adapter.devices[index]
                .as_ref()
                .map(|device| device.handle)
        })
    }

    pub fn device_info(&self, handle: DeviceHandle) -> Result<AdapterDeviceInfo, Error> {
        let device = self.0.adapter.device(handle).ok_or(Error::Disconnected)?;
        let mut info = AdapterDeviceInfo {
            handle: device.handle,
            identity: device.identity,
            speed: device.speed,
            route: device.route,
            status: device.status,
            endpoints: [const { None }; USB_ENDPOINTS],
            endpoint_count: 0,
        };
        for endpoint in device.endpoints.iter().flatten() {
            info.endpoints[info.endpoint_count] = Some(AdapterEndpointInfo {
                address: endpoint.address,
                kind: endpoint.kind,
                packet_size: endpoint.packet,
                interval: endpoint.interval,
            });
            info.endpoint_count += 1;
        }
        Ok(info)
    }
}

impl UsbHost for AdapterHost<'_> {
    fn submit_control(
        &mut self,
        device: DeviceHandle,
        setup: SetupPacket,
        data: &mut [u8],
        _timeout_ms: u64,
    ) -> Result<TransferHandle, Error> {
        self.0.adapter_control(device, setup, data)
    }

    fn submit_data(
        &mut self,
        device: DeviceHandle,
        endpoint: u8,
        data: &mut [u8],
        _timeout_ms: u64,
    ) -> Result<TransferHandle, Error> {
        self.0.adapter_data(device, endpoint, data)
    }

    fn poll(&mut self, handle: TransferHandle) -> Result<Option<TransferResult>, Error> {
        self.0.adapter_poll(handle)
    }

    fn cancel(&mut self, handle: TransferHandle) -> Result<TransferResult, Error> {
        self.0.adapter_cancel(handle)
    }

    fn release(&mut self, handle: TransferHandle, buffer: &mut [u8]) -> Result<(), Error> {
        self.0.adapter_release(handle, buffer)
    }

    fn clear_halt(&mut self, device: DeviceHandle, endpoint: u8) -> Result<(), Error> {
        self.0.adapter_clear_halt(device, endpoint)
    }

    fn device_status(&mut self, device: DeviceHandle) -> Result<DeviceStatus, Error> {
        self.0.poll_inner();
        self.0.adapter.device_status(device)
    }

    fn now_ms(&mut self) -> u64 {
        timer::ticks().wrapping_mul(10)
    }

    fn pause(&mut self) {
        pause(1);
    }
}

#[cfg(test)]
mod tests {
    extern crate std;

    use super::*;

    fn event(parameter: u64, slot: u32, context: u32, code: u32, left: u32) -> Trb {
        Trb {
            parameter,
            status: code << 24 | left,
            control: super::super::TRB_TRANSFER_EVENT << 10 | slot << 24 | context << 16,
        }
    }

    fn command_event(parameter: u64, slot: u32, context: u32, code: u32) -> Trb {
        Trb {
            parameter,
            status: code << 24,
            control: super::super::TRB_COMMAND_COMPLETION << 10 | slot << 24 | context << 16,
        }
    }

    fn device(slot: u32) -> AdapterDevice {
        AdapterDevice {
            slot,
            port: slot,
            speed: 3,
            generation: 0,
            handle: DeviceHandle(0),
            identity: DeviceDescriptor {
                usb: 0x200,
                class: 0xff,
                subclass: 0,
                protocol: 0,
                ep0_max_packet: 64,
                vendor: 0x1234,
                product: slot as u16,
                configurations: 1,
            },
            route: HubRoute::new(),
            parent: None,
            hub_ports: 0,
            hub_power: 0,
            hub_multi: false,
            hub_children: [const { None }; MAX_HUB_PORTS],
            hub_event_request: 0,
            hub_event_pending: false,
            hub_event_context: 0,
            hub_changed: 0,
            control_active: false,
            status: DeviceStatus::connected(),
            control: Ring {
                page: 0,
                next: 0,
                cycle: CYCLE,
            },
            memory: SlotMemory::default(),
            teardown: [TeardownEndpoint::default(); 32],
            endpoints: [const { None }; USB_ENDPOINTS],
            retiring: false,
            disabled: false,
            disable_pending: false,
        }
    }

    #[test]
    fn release_copies_all_input_without_truncating_or_writing_on_error() {
        let source = [1, 2, 3, 4];
        let mut output = [0; 4];
        copy_release_data(true, 4, 3, &mut output, |index| source[index]).unwrap();
        assert_eq!(output, [1, 2, 3, 0]);

        let mut output = [9; 3];
        assert_eq!(
            copy_release_data(true, 4, 3, &mut output, |index| source[index]),
            Err(Error::Transfer)
        );
        assert_eq!(output, [9; 3]);
        let mut output = [9; 4];
        assert_eq!(
            copy_release_data(true, 4, 5, &mut output, |index| source[index]),
            Err(Error::Transfer)
        );
        assert_eq!(output, [9; 4]);
        assert_eq!(
            copy_release_data(true, USB_TRANSFER_BYTES + 1, 0, &mut output, |_| 0,),
            Err(Error::Transfer)
        );
        assert_eq!(output, [9; 4]);

        let mut output = [9; 4];
        copy_release_data(false, 4, 4, &mut output, |_| panic!("OUT data was read")).unwrap();
        assert_eq!(output, [9; 4]);
    }

    #[test]
    fn release_waits_for_stop_and_dequeue_when_required() {
        let mut record = transfer(DeviceHandle(1), 1, 3);
        assert!(record.release_ready());
        record.stop_required = true;
        assert!(!record.release_ready());
        record.stop_done = true;
        assert!(!record.release_ready());
        record.dequeue_done = true;
        assert!(record.release_ready());
        record.stop_failed = true;
        assert!(!record.release_ready());
    }

    fn transfer(device: DeviceHandle, slot: u32, context: u32) -> AdapterTransfer {
        AdapterTransfer {
            handle: TransferHandle(0),
            device,
            slot,
            context,
            control: false,
            input: true,
            length: 8,
            actual: 0,
            buffer: 0x1000,
            requests: [0x2000, 0],
            request_count: 1,
            data_done: false,
            dequeue_failed: false,
            slot_disabled: false,
            data_short: false,
            status_done: false,
            status_code: 0,
            result: None,
            stop_required: false,
            stop_pending: false,
            stop_done: false,
            stop_failed: false,
            dequeue_pending: false,
            dequeue_done: false,
        }
    }

    #[test]
    fn events_are_routed_to_the_matching_device_and_request() {
        let mut adapter = Adapter::new();
        let first = adapter.install_device(device(1)).unwrap();
        let second = adapter.install_device(device(2)).unwrap();
        let a = adapter.install_transfer(transfer(first, 1, 3)).unwrap();
        let b = adapter.install_transfer(transfer(second, 2, 3)).unwrap();
        adapter
            .transfers
            .iter_mut()
            .flatten()
            .nth(1)
            .unwrap()
            .requests[0] = 0x3000;
        adapter.route_transfer(event(0x3000, 2, 3, SUCCESS, 2));
        assert_eq!(adapter.transfer(a).unwrap().result, None);
        assert_eq!(
            adapter.transfer(b).unwrap().result,
            Some(TransferResult::short(6))
        );
        adapter.route_transfer(event(0x2000, 1, 3, STALLED, 0));
        assert_eq!(
            adapter.transfer(a).unwrap().result.unwrap().status,
            TransferStatus::Stalled
        );
    }

    #[test]
    fn control_waits_for_data_and_status_and_preserves_short_count() {
        let mut adapter = Adapter::new();
        let device = adapter.install_device(device(1)).unwrap();
        let mut record = transfer(device, 1, 1);
        record.control = true;
        record.length = 18;
        record.requests = [0x2000, 0x2010];
        record.request_count = 2;
        let handle = adapter.install_transfer(record).unwrap();
        adapter.route_transfer(event(0x2000, 1, 1, SHORT_PACKET, 10));
        assert_eq!(adapter.transfer(handle).unwrap().result, None);
        adapter.route_transfer(event(0x2010, 1, 1, SUCCESS, 0));
        assert_eq!(
            adapter.transfer(handle).unwrap().result,
            Some(TransferResult::short(8))
        );
    }

    #[test]
    fn early_out_completion_requires_quiescing() {
        let mut adapter = Adapter::new();
        let device = adapter.install_device(device(1)).unwrap();
        let mut record = transfer(device, 1, 3);
        record.input = false;
        record.length = 8;
        record.requests = [0x2000, 0x2010];
        record.request_count = 2;
        let handle = adapter.install_transfer(record).unwrap();
        adapter.route_transfer(event(0x2000, 1, 3, SUCCESS, 2));
        let record = adapter.transfer(handle).unwrap();
        assert_eq!(record.result, Some(TransferResult::short(6)));
        assert!(record.stop_required);
        assert!(!record.stop_done);

        let mut record = transfer(device, 1, 3);
        record.input = false;
        record.length = 8;
        record.requests = [0x3000, 0x3010];
        record.request_count = 2;
        let handle = adapter.install_transfer(record).unwrap();
        adapter.route_transfer(event(0x3000, 1, 3, SUCCESS, 0));
        let record = adapter.transfer(handle).unwrap();
        assert_eq!(record.actual, 8);
        assert!(record.data_done);
        assert_eq!(record.result, None);
        adapter.route_transfer(event(0x3010, 1, 3, SUCCESS, 0));
        assert_eq!(
            adapter.transfer(handle).unwrap().result,
            Some(TransferResult::completed(8))
        );
    }

    #[test]
    fn control_status_may_arrive_before_its_data_event() {
        let mut adapter = Adapter::new();
        let device = adapter.install_device(device(1)).unwrap();
        let mut record = transfer(device, 1, 1);
        record.control = true;
        record.length = 8;
        record.requests = [0x2000, 0x2010];
        record.request_count = 2;
        let handle = adapter.install_transfer(record).unwrap();
        adapter.route_transfer(event(0x2010, 1, 1, SUCCESS, 0));
        assert_eq!(adapter.transfer(handle).unwrap().result, None);
        adapter.route_transfer(event(0x2000, 1, 1, SUCCESS, 2));
        assert_eq!(
            adapter.transfer(handle).unwrap().result,
            Some(TransferResult::short(6))
        );
    }

    #[test]
    fn cancellation_is_terminal_but_release_waits_for_quiescing() {
        let mut adapter = Adapter::new();
        let device = adapter.install_device(device(1)).unwrap();
        let handle = adapter.install_transfer(transfer(device, 1, 3)).unwrap();
        let (result, stop) = adapter.begin_cancel(handle).unwrap();
        assert_eq!(result.status, TransferStatus::Cancelled);
        assert_eq!(stop, Some((1, 3)));
        assert!(!adapter.transfer(handle).unwrap().stop_done);
        adapter.stop_completed(handle, STALLED);
        assert!(adapter.transfer(handle).unwrap().stop_failed);
        assert!(!adapter.transfer(handle).unwrap().release_ready());
        adapter.stop_completed(handle, SUCCESS);
        assert!(!adapter.transfer(handle).unwrap().stop_failed);
        assert!(adapter.transfer(handle).unwrap().stop_done);
        assert!(!adapter.transfer(handle).unwrap().dequeue_done);
        adapter.dequeue_completed(handle, SUCCESS);
        assert!(adapter.transfer(handle).unwrap().dequeue_done);
    }

    #[test]
    fn hotplug_invalidates_old_transfers_and_generations() {
        let mut adapter = Adapter::new();
        let old = adapter.install_device(device(1)).unwrap();
        let handle = adapter.install_transfer(transfer(old, 1, 3)).unwrap();
        adapter.disconnect(old).unwrap();
        assert_eq!(
            adapter.transfer(handle).unwrap().result.unwrap().status,
            TransferStatus::Disconnected
        );
        assert_eq!(
            adapter.device_status(old).unwrap().state,
            DeviceState::Disconnected
        );
        assert!(adapter.install_device(device(1)).is_err());
        adapter.devices[0] = None;
        let new = adapter.install_device(device(1)).unwrap();
        assert_ne!(old, new);
        assert!(adapter.connected_device(old).is_err());
        assert!(adapter.connected_device(new).is_ok());
    }

    #[test]
    fn endpoint_lookup_uses_the_full_address() {
        let mut adapter = Adapter::new();
        let handle = adapter.install_device(device(1)).unwrap();
        let endpoint = AdapterEndpoint {
            context: 3,
            address: 0x81,
            kind: TransferType::Interrupt,
            packet: 8,
            interval: 10,
            ring: Ring {
                page: 0,
                next: 0,
                cycle: CYCLE,
            },
        };
        adapter.device_mut(handle).unwrap().endpoints[0] = Some(endpoint);
        assert_eq!(
            adapter
                .device(handle)
                .unwrap()
                .endpoint(0x81)
                .unwrap()
                .context,
            3
        );
        assert!(adapter.device(handle).unwrap().endpoint(0x01).is_none());
    }

    #[test]
    fn endpoint_setup_uses_direction_and_transfer_type() {
        assert_eq!(endpoint_context(1, EndpointDirection::In), 3);
        assert_eq!(endpoint_context(2, EndpointDirection::Out), 4);
        assert_eq!(
            endpoint_kind(TransferType::Bulk, EndpointDirection::In),
            Ok(6)
        );
        assert_eq!(
            endpoint_kind(TransferType::Interrupt, EndpointDirection::Out),
            Ok(3)
        );
        assert_eq!(
            endpoint_kind(TransferType::Isochronous, EndpointDirection::In),
            Err(Error::Unsupported)
        );
    }

    #[test]
    fn xhci_route_string_uses_bounded_downstream_ports() {
        let route = HubRoute::from_ports(&[1, 2, 3]).unwrap();
        assert_eq!(xhci_route(route), 0x0000_0321);
        assert_eq!(xhci_route(HubRoute::new()), 0);
    }

    #[test]
    fn hub_descriptors_and_downstream_speeds_are_bounded() {
        let descriptor = [9, 0x29, 4, 0x20, 0, 50, 0, 0, 0];
        assert_eq!(parse_hub_descriptor(&descriptor, 3, 2), Ok((4, 50, true)));
        assert_eq!(parse_hub_descriptor(&descriptor, 3, 1), Ok((4, 50, false)));
        assert_eq!(
            parse_hub_descriptor(&descriptor[..6], 3, 2),
            Err(Error::Descriptor)
        );
        let mut too_many = descriptor;
        too_many[2] = 16;
        assert_eq!(
            parse_hub_descriptor(&too_many, 3, 2),
            Err(Error::Unsupported)
        );
        assert_eq!(hub_port_speed(3, HUB_PORT_LOW_SPEED), 2);
        assert_eq!(hub_port_speed(3, HUB_PORT_HIGH_SPEED), 3);
        assert_eq!(hub_port_speed(3, 0), 1);
        assert_eq!(hub_port_speed(4, 0), 4);
        assert_eq!(hub_port_speed(4, 0x0400), 5);
        assert!(hub_connected(4, HUB_PORT_CONNECTION | HUB_SS_PORT_POWER));
        assert!(!hub_connected(4, HUB_PORT_CONNECTION | HUB_PORT_POWER));
        assert!(hub_reset_change(4, HUB_SS_RESET_CHANGE));
        assert!(hub_reset_change(4, HUB_SS_LINK_CHANGE));
        assert!(!hub_reset_change(3, HUB_SS_LINK_CHANGE));
        assert_eq!(HUB_PORT_RESET_CHANGE_FEATURE, 29);
    }

    #[test]
    fn hub_removal_invalidates_only_its_descendants() {
        let mut adapter = Adapter::new();
        let hub = adapter.install_device(device(1)).unwrap();
        let mut child_record = device(2);
        child_record.parent = Some((hub, 1));
        let child = adapter.install_device(child_record).unwrap();
        let mut grandchild_record = device(3);
        grandchild_record.parent = Some((child, 2));
        let grandchild = adapter.install_device(grandchild_record).unwrap();
        let sibling = adapter.install_device(device(4)).unwrap();
        adapter.disconnect(hub).unwrap();
        adapter.disconnect(child).unwrap();
        adapter.disconnect_descendants(hub).unwrap();
        assert_eq!(
            adapter.device_status(child).unwrap().state,
            DeviceState::Disconnected
        );
        assert_eq!(
            adapter.device_status(grandchild).unwrap().state,
            DeviceState::Disconnected
        );
        assert_eq!(
            adapter.device_status(sibling).unwrap().state,
            DeviceState::Connected
        );
    }

    #[test]
    fn hub_notification_is_matched_and_cannot_overwrite_retirement() {
        let mut adapter = Adapter::new();
        let handle = adapter.install_device(device(1)).unwrap();
        {
            let record = adapter.device_mut(handle).unwrap();
            record.hub_ports = 1;
            record.hub_event_pending = true;
            record.hub_event_context = 3;
            record.hub_event_request = 0x2000;
        }
        assert!(adapter.route_hub_event(event(0x2000, 1, 3, SUCCESS, 0)));
        assert!(!adapter.device(handle).unwrap().hub_event_pending);
        assert_eq!(adapter.device(handle).unwrap().hub_changed, u32::MAX);
        adapter.disconnect(handle).unwrap();
        adapter.device_mut(handle).unwrap().hub_event_pending = true;
        adapter.device_mut(handle).unwrap().hub_event_request = 0x3000;
        assert!(!adapter.route_hub_event(event(0x3000, 1, 3, SUCCESS, 0)));
        assert_eq!(
            adapter.device_status(handle).unwrap().disconnect_reason,
            Some(DisconnectReason::Removed)
        );
    }

    #[test]
    fn command_events_require_the_current_slot_and_generation() {
        let mut adapter = Adapter::new();
        let old = adapter.install_device(device(1)).unwrap();
        let generation = adapter.device(old).unwrap().generation;
        let command = || AdapterCommand {
            request: 0x4000,
            kind: AdapterCommandKind::Disable { device: old },
            device: old,
            context: 0,
            generation,
        };
        adapter.commands[0] = Some(command());
        assert!(adapter.route_command(command_event(0x4000, 1, 0, SUCCESS)).is_some());
        adapter.commands[0] = Some(command());
        assert!(adapter.route_command(command_event(0x4000, 2, 0, SUCCESS)).is_none());
        assert!(adapter.commands[0].is_some());
        adapter.device_mut(old).unwrap().disabled = true;
        assert!(adapter.route_command(command_event(0x4000, 1, 0, SUCCESS)).is_none());
        assert!(adapter.commands[0].is_none());
    }

    #[test]
    fn disconnect_does_not_complete_another_devices_transfer() {
        let mut adapter = Adapter::new();
        let first = adapter.install_device(device(1)).unwrap();
        let second = adapter.install_device(device(2)).unwrap();
        let first_transfer = adapter.install_transfer(transfer(first, 1, 3)).unwrap();
        let second_transfer = adapter.install_transfer(transfer(second, 2, 3)).unwrap();
        adapter.disconnect(first).unwrap();
        assert_eq!(
            adapter
                .transfer(first_transfer)
                .unwrap()
                .result
                .unwrap()
                .status,
            TransferStatus::Disconnected
        );
        assert_eq!(adapter.transfer(second_transfer).unwrap().result, None);
        assert!(adapter.connected_device(second).is_ok());
    }
}
