//! Named services and shared pages. Requests belong to a service queue and a
//! caller; handles belong to one process. No cross-address-space copies are used.

use crate::blocks::order_for;
use crate::message_abi::{
    Call, Error, MessageInfo, Receive, Reply, Share, SharedInfo, MAX_NAME, MAX_PAYLOAD,
    MAX_PENDING, MAX_SHARED,
};
use crate::pages::PAGE_SIZE;
use crate::process::Process;
use crate::runtime::{self, Target};
use crate::sched::EVENT_MESSAGE;

const MAX_ASYNC_PENDING: usize = 256;

#[cfg(test)]
extern crate std;

#[cfg(test)]
std::thread_local! {
    static TEST_WAIT_HOOK: std::cell::Cell<Option<fn(u64)>> =
        const { std::cell::Cell::new(None) };
}

#[cfg(test)]
pub(crate) fn set_test_wait_hook(hook: Option<fn(u64)>) {
    TEST_WAIT_HOOK.with(|slot| slot.set(hook));
}

#[cfg(test)]
fn run_test_wait_hook(number: u64) {
    if let Some(hook) = TEST_WAIT_HOOK.with(|slot| slot.get()) {
        hook(number);
    }
}

#[cfg(test)]
pub(crate) fn answer_request_for_test<T: Target>(number: u64, answer: &[u8]) {
    locked::<T, _>(|messages| {
        let mut service = messages.services;
        let mut found: *mut Request = core::ptr::null_mut();
        while !service.is_null() && found.is_null() {
            found = messages.request(service, number).unwrap_or(core::ptr::null_mut());
            service = unsafe { (*service).next };
        }
        assert!(!found.is_null());
        let payload = Messages::payload::<T>(answer.len()).unwrap();
        let old_payload = unsafe { (*found).payload };
        let old_length = unsafe { (*found).length };
        messages.unlink_service(found);
        Messages::free_payload::<T>(old_payload, old_length);
        if !answer.is_empty() {
            unsafe {
                core::ptr::copy_nonoverlapping(answer.as_ptr(), payload, answer.len());
            }
        }
        unsafe {
            (*found).payload = payload;
            (*found).length = answer.len();
            (*found).state = ANSWERED;
            (*found).service = core::ptr::null_mut();
        }
    });
}

#[cfg(test)]
pub(crate) fn request_snapshot_for_test<T: Target>(number: u64) -> (u32, std::vec::Vec<u8>) {
    locked::<T, _>(|messages| {
        let mut service = messages.services;
        let mut found: *mut Request = core::ptr::null_mut();
        while !service.is_null() && found.is_null() {
            found = messages.request(service, number).unwrap_or(core::ptr::null_mut());
            service = unsafe { (*service).next };
        }
        assert!(!found.is_null());
        let length = unsafe { (*found).length };
        let payload = if length == 0 {
            &[]
        } else {
            unsafe { core::slice::from_raw_parts((*found).payload, length) }
        };
        (
            unsafe { (*found).caller },
            std::vec::Vec::from(payload),
        )
    })
}

const QUEUED: u8 = 0;
const RECEIVED: u8 = 1;
const ANSWERED: u8 = 2;
const FAILED: u8 = 3;
const CREATING: u8 = 4;
const UNMAPPED: u8 = 5;
const MAPPING: u8 = 6;
const MAPPED: u8 = 7;
const UNMAPPING: u8 = 8;
const MAP_FAILED: u8 = 9;

type Result<T> = core::result::Result<T, Error>;

const LIST_CAP: usize = (PAGE_SIZE as usize - 16) / 8;

fn metadata<T: Target>() -> Option<*mut u8> {
    let page = T::allocate_page()? as *mut u8;
    if !T::zero_page(page as u64) {
        T::free_page(page as u64);
        return None;
    }
    Some(page)
}

fn metadata_read<T: Target>(page: *mut u8, word: usize) -> u64 {
    let Some(pointer) = T::page_pointer(page as u64) else { return 0 };
    unsafe { *((pointer as *const u64).add(word)) }
}

fn metadata_write<T: Target>(page: *mut u8, word: usize, value: u64) {
    if let Some(pointer) = T::page_pointer(page as u64) {
        unsafe { *((pointer as *mut u64).add(word)) = value };
    }
}

fn page_address<T: Target>(shared: *mut Shared, mut index: usize) -> u64 {
    let mut page = unsafe { (*shared).first };
    while index >= LIST_CAP {
        page = metadata_read::<T>(page, 0) as *mut u8;
        index -= LIST_CAP;
    }
    metadata_read::<T>(page, index + 2)
}

fn append_page<T: Target>(shared: *mut Shared, data: u64) -> bool {
    let mut last = unsafe { (*shared).last };
    loop {
        let count = metadata_read::<T>(last, 1) as usize;
        if count < LIST_CAP {
            metadata_write::<T>(last, count + 2, data);
            metadata_write::<T>(last, 1, (count + 1) as u64);
            unsafe { (*shared).allocated += 1 };
            return true;
        }
        let Some(next) = metadata::<T>() else {
            return false;
        };
        metadata_write::<T>(last, 0, next as u64);
        unsafe { (*shared).last = next };
        last = next;
    }
}

fn remove_page<T: Target>(shared: *mut Shared) {
    let last = unsafe { (*shared).last };
    let count = metadata_read::<T>(last, 1) as usize;
    assert!(count != 0);
    metadata_write::<T>(last, count + 1, 0);
    metadata_write::<T>(last, 1, (count - 1) as u64);
    unsafe { (*shared).allocated -= 1 };
    if count == 1 && last != unsafe { (*shared).first } {
        let mut previous = unsafe { (*shared).first };
        while metadata_read::<T>(previous, 0) as *mut u8 != last {
            previous = metadata_read::<T>(previous, 0) as *mut u8;
        }
        metadata_write::<T>(previous, 0, 0);
        unsafe { (*shared).last = previous };
        T::free_page(last as u64);
    }
}

struct Service {
    next: *mut Service,
    owned_next: *mut Service,
    name: [u8; 32],
    len: usize,
    owner: u32,
    active: bool,
    first: *mut Request,
    last: *mut Request,
}

struct KernelBuffers<'a> {
    input: &'a [u8],
    output_capacity: usize,
}

struct Request {
    next: *mut Request,
    caller_next: *mut Request,
    service: *mut Service,
    caller: u32,
    number: u64,
    state: u8,
    length: usize,
    payload: *mut u8,
    answer_capacity: usize,
    answer_address: u64,
    info_address: u64,
    deadline: u64,
    share: *mut Handle,
    error: Error,
    kernel: bool,
    kernel_async: bool,
}

struct Shared {
    creator: u32,
    pages: usize,
    allocated: usize,
    first: *mut u8,
    last: *mut u8,
    references: usize,
    charged: bool,
}

struct Handle {
    next: *mut Handle,
    discard_next: *mut Handle,
    owner: u32,
    number: u64,
    shared: *mut Shared,
    address: u64,
    writable: bool,
    state: u8,
    step: usize,
    /// Rollback is needed after a failed create or map.
    failed: bool,
    /// Cleanup was requested by Drop or failed creation.
    discarding: bool,
}

pub struct Messages {
    services: *mut Service,
    next_request: u64,
    next_handle: u64,
    discards: *mut Handle,
}

fn process<T: Target, R>(id: u32, operation: impl FnOnce(&mut Process) -> R) -> Option<R> {
    runtime::locked::<T, _>(|table| {
        table
            .find(id)
            .map(|index| operation(unsafe { &mut *table.record(index) }))
    })
}

fn charge<T: Target>(id: u32, delta: i64) {
    process::<T, _>(id, |p| {
        p.shared_pages = if delta < 0 {
            p.shared_pages.saturating_sub(delta.unsigned_abs())
        } else {
            p.shared_pages.saturating_add(delta as u64)
        };
    });
}

fn reserve_range<T: Target>(owner: u32, address: u64, pages: usize) {
    if let Some(end) = address.checked_add((pages as u64).saturating_mul(PAGE_SIZE as u64)) {
        process::<T, _>(owner, |p| p.extra_next = end);
    }
}

fn release_range<T: Target>(owner: u32, address: u64) {
    process::<T, _>(owner, |p| {
        if p.extra_next > address {
            p.extra_next = address;
        }
    });
}

fn find<T>(
    mut place: *mut T,
    next: impl Fn(*mut T) -> *mut T,
    predicate: impl Fn(*mut T) -> bool,
) -> Option<*mut T> {
    while !place.is_null() {
        if predicate(place) {
            return Some(place);
        }
        place = next(place);
    }
    None
}

fn unlink<T>(
    head: *mut *mut T,
    target: *mut T,
    next: impl Fn(*mut T) -> *mut T,
    set_next: impl Fn(*mut T, *mut T),
) -> Option<*mut T> {
    let mut previous = core::ptr::null_mut();
    let mut place = unsafe { *head };
    while !place.is_null() && place != target {
        previous = place;
        place = next(place);
    }
    if place.is_null() {
        return None;
    }
    if previous.is_null() {
        unsafe { *head = next(target) };
    } else {
        set_next(previous, next(target));
    }
    set_next(target, core::ptr::null_mut());
    Some(previous)
}

impl Messages {
    pub const fn new() -> Self {
        Self {
            services: core::ptr::null_mut(),
            next_request: 0,
            next_handle: 0,
            discards: core::ptr::null_mut(),
        }
    }

    fn allocate<T: Target, V>(value: V) -> Option<*mut V> {
        let memory = T::allocate_block(order_for(size_of::<V>()))?.cast::<V>();
        unsafe {
            memory.write_bytes(0, 1);
            memory.write(value)
        };
        Some(memory)
    }

    fn free<T: Target, V>(pointer: *mut V) {
        T::free_block(pointer.cast(), order_for(size_of::<V>()));
    }

    fn payload<T: Target>(length: usize) -> Option<*mut u8> {
        if length == 0 {
            return Some(core::ptr::null_mut());
        }
        let memory = T::allocate_block(order_for(length))?;
        unsafe { memory.write_bytes(0, length) };
        Some(memory)
    }

    fn free_payload<T: Target>(pointer: *mut u8, length: usize) {
        if !pointer.is_null() {
            T::free_block(pointer, order_for(length));
        }
    }

    fn name(bytes: &[u8; 32]) -> Result<&[u8]> {
        let len = bytes.iter().position(|b| *b == 0).unwrap_or(32);
        if len == 0
            || len > MAX_NAME
            || !bytes[..len]
                .iter()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'-')
            || bytes[len..].iter().any(|b| *b != 0)
        {
            return Err(Error::InvalidArgument);
        }
        Ok(&bytes[..len])
    }

    fn number(&mut self, handle: bool) -> Option<u64> {
        let next = if handle {
            &mut self.next_handle
        } else {
            &mut self.next_request
        };
        *next = next.checked_add(1)?;
        (*next != 0).then_some(*next)
    }

    fn service_any(&self, name: &[u8], owner: Option<u32>) -> Option<*mut Service> {
        find(
            self.services,
            |place| unsafe { (*place).next },
            |place| {
                let service = unsafe { &*place };
                service.len == name.len()
                    && service.name[..name.len()] == *name
                    && owner.is_none_or(|owner| service.owner == owner)
            },
        )
    }

    fn module_conflict(&self, name: &[u8], owner: u32, previous: u32) -> bool {
        let mut place = self.services;
        while !place.is_null() {
            let service = unsafe { &*place };
            if service.active
                && service.owner != owner
                && service.owner != previous
                && service.len == name.len()
                && service.name[..name.len()] == *name
            {
                return true;
            }
            place = service.next;
        }
        false
    }

    fn service(&self, name: &[u8], owner: Option<u32>) -> Option<*mut Service> {
        find(
            self.services,
            |place| unsafe { (*place).next },
            |place| {
                let service = unsafe { &*place };
                service.len == name.len()
                    && service.name[..name.len()] == *name
                    && owner.is_none_or(|owner| service.owner == owner)
                    && (owner.is_some() || service.active)
            },
        )
    }

    fn request(&self, service: *mut Service, number: u64) -> Option<*mut Request> {
        find(
            unsafe { (*service).first },
            |place| unsafe { (*place).next },
            |place| unsafe { (*place).number == number },
        )
    }

    fn caller_request<T: Target>(&self, caller: u32, number: u64) -> Option<*mut Request> {
        let mut found = None;
        process::<T, _>(caller, |p| {
            let mut request = p.message_requests as *mut Request;
            while !request.is_null() {
                if unsafe { (*request).number == number } {
                    found = Some(request);
                    break;
                }
                request = unsafe { (*request).caller_next };
            }
        });
        found
    }

    fn handle<T: Target>(&self, owner: u32, number: u64) -> Option<*mut Handle> {
        let mut found = None;
        process::<T, _>(owner, |p| {
            found = find(
                p.message_handles as *mut Handle,
                |place| unsafe { (*place).next },
                |place| unsafe { (*place).number == number },
            );
        });
        found
    }

    fn unlink_service(&mut self, request: *mut Request) {
        let service = unsafe { (*request).service };
        if service.is_null() {
            return;
        }
        let previous = unsafe {
            unlink(
                &mut (*service).first,
                request,
                |p| (*p).next,
                |p, next| {
                    (*p).next = next;
                },
            )
        };
        if unsafe { (*service).last } == request {
            unsafe { (*service).last = previous.unwrap_or(core::ptr::null_mut()) };
        }
    }

    fn unlink_caller<T: Target>(&mut self, request: *mut Request) {
        let caller = unsafe { (*request).caller };
        process::<T, _>(caller, |p| {
            let head = (&mut p.message_requests as *mut usize).cast();
            unlink(
                head,
                request,
                |p| unsafe { (*p).caller_next },
                |p, next| unsafe { (*p).caller_next = next },
            );
        });
    }

    fn link_handle<T: Target>(handle: *mut Handle) {
        let owner = unsafe { (*handle).owner };
        process::<T, _>(owner, |p| unsafe {
            (*handle).next = p.message_handles as *mut Handle;
            p.message_handles = handle as usize;
        });
    }

    fn link_discard(&mut self, handle: *mut Handle) {
        if unsafe { (*handle).discarding } {
            return;
        }
        unsafe {
            (*handle).discarding = true;
            (*handle).discard_next = self.discards;
        }
        self.discards = handle;
    }

    fn unlink_discard(&mut self, handle: *mut Handle) {
        if !unsafe { (*handle).discarding } {
            return;
        }
        unlink(
            &mut self.discards,
            handle,
            |place| unsafe { (*place).discard_next },
            |previous, next| unsafe { (*previous).discard_next = next },
        );
        unsafe {
            (*handle).discarding = false;
            (*handle).discard_next = core::ptr::null_mut();
        }
    }

    /// Selects one handle and moves it behind the others for round-robin retries.
    fn rotate_discard(&mut self) -> Option<(u32, u64)> {
        let handle = self.discards;
        if handle.is_null() {
            return None;
        }
        let next = unsafe { (*handle).discard_next };
        let selected = unsafe { ((*handle).owner, (*handle).number) };
        if next.is_null() {
            return Some(selected);
        }
        self.discards = next;
        unsafe { (*handle).discard_next = core::ptr::null_mut() };
        let mut tail = self.discards;
        while !unsafe { (*tail).discard_next }.is_null() {
            tail = unsafe { (*tail).discard_next };
        }
        unsafe { (*tail).discard_next = handle };
        Some(selected)
    }

    fn unlink_handle<T: Target>(handle: *mut Handle) {
        let owner = unsafe { (*handle).owner };
        process::<T, _>(owner, |p| {
            let head = (&mut p.message_handles as *mut usize).cast();
            unlink(
                head,
                handle,
                |p| unsafe { (*p).next },
                |p, next| unsafe { (*p).next = next },
            );
        });
    }

    fn drop_shared<T: Target>(&mut self, shared: *mut Shared) {
        for index in 0..unsafe { (*shared).allocated } {
            T::free_page(page_address::<T>(shared, index));
        }
        let mut page = unsafe { (*shared).first };
        while !page.is_null() {
            let next = metadata_read::<T>(page, 0) as *mut u8;
            T::free_page(page as u64);
            page = next;
        }
        let (creator, pages, charged) =
            unsafe { ((*shared).creator, (*shared).pages, (*shared).charged) };
        Self::free::<T, Shared>(shared);
        if charged {
            charge::<T>(creator, -(pages as i64));
        }
    }

    fn drop_handle<T: Target>(&mut self, handle: *mut Handle) {
        if handle.is_null() {
            return;
        }
        self.unlink_discard(handle);
        Self::unlink_handle::<T>(handle);
        let shared = unsafe { (*handle).shared };
        unsafe { (*shared).references -= 1 };
        Self::free::<T, Handle>(handle);
        if unsafe { (*shared).references } == 0 {
            self.drop_shared::<T>(shared);
        }
    }

    fn remove_request<T: Target>(&mut self, request: *mut Request) {
        self.unlink_service(request);
        self.unlink_caller::<T>(request);
        let share = unsafe { (*request).share };
        self.drop_handle::<T>(share);
        let (payload, length) = unsafe { ((*request).payload, (*request).length) };
        Self::free_payload::<T>(payload, length);
        Self::free::<T, Request>(request);
    }

    fn abandon<T: Target>(&mut self, request: *mut Request, error: Error) {
        if unsafe { (*request).service.is_null() || (*request).state != RECEIVED } {
            self.remove_request::<T>(request);
        } else {
            self.unlink_caller::<T>(request);
            unsafe {
                (*request).state = FAILED;
                (*request).error = error;
            }
        }
    }

    fn retire_service<T: Target>(&mut self, service: *mut Service) {
        let mut place = self.services;
        let mut previous = core::ptr::null_mut();
        while !place.is_null() && place != service {
            previous = place;
            place = unsafe { (*place).next };
        }
        if place.is_null() {
            return;
        }
        if previous.is_null() {
            self.services = unsafe { (*service).next };
        } else {
            unsafe { (*previous).next = (*service).next };
        }
        let owner = unsafe { (*service).owner };
        process::<T, _>(owner, |p| {
            let mut place = p.message_services as *mut Service;
            let mut previous = core::ptr::null_mut();
            while !place.is_null() && place != service {
                previous = place;
                place = unsafe { (*place).owned_next };
            }
            if place.is_null() {
                return;
            }
            if previous.is_null() {
                p.message_services = unsafe { (*service).owned_next } as usize;
            } else {
                unsafe { (*previous).owned_next = (*service).owned_next };
            }
        });
        while !unsafe { (*service).first }.is_null() {
            let request = unsafe { (*service).first };
            self.unlink_service(request);
            unsafe { (*request).service = core::ptr::null_mut() };
            if unsafe { (*request).kernel_async } {
                self.remove_request::<T>(request);
                continue;
            }
            if unsafe { (*request).state } == FAILED {
                self.remove_request::<T>(request);
            } else {
                let share = unsafe { (*request).share };
                self.drop_handle::<T>(share);
                unsafe {
                    (*request).share = core::ptr::null_mut();
                    (*request).state = FAILED;
                    (*request).error = Error::Ended;
                }
            }
        }
        if crate::audio_broker::is_audio_service(unsafe { &(*service).name }) {
            crate::audio::invalidate_service_streams::<T>();
        }
        Self::free::<T, Service>(service);
    }

    fn pass_share<T: Target>(
        &mut self,
        source: u32,
        number: u64,
        destination: u32,
        writable: bool,
    ) -> Result<*mut Handle> {
        if number == 0 {
            return Ok(core::ptr::null_mut());
        }
        let source = self
            .handle::<T>(source, number)
            .ok_or(Error::InvalidHandle)?;
        if matches!(unsafe { (*source).state }, CREATING | MAP_FAILED) {
            return Err(Error::Busy);
        }
        if writable && !unsafe { (*source).writable } {
            return Err(Error::InvalidHandle);
        }
        let number = self.number(true).ok_or(Error::NoMemory)?;
        let handle = Self::allocate::<T, Handle>(Handle {
            next: core::ptr::null_mut(),
            discard_next: core::ptr::null_mut(),
            owner: destination,
            number,
            shared: unsafe { (*source).shared },
            address: 0,
            writable,
            state: UNMAPPED,
            step: 0,
            failed: false,
            discarding: false,
        })
        .ok_or(Error::NoMemory)?;
        unsafe { (*(*source).shared).references += 1 };
        Ok(handle)
    }

    fn info(request: *mut Request, answer: bool) -> MessageInfo {
        let request = unsafe { &*request };
        let share = request.share;
        let (handle, writable, length) = if share.is_null() {
            (0, 0, 0)
        } else {
            unsafe {
                (
                    (*share).number,
                    (*share).writable as u64,
                    (*(*share).shared).pages as u64 * PAGE_SIZE,
                )
            }
        };
        MessageInfo {
            number: request.number,
            length: request.length as u64,
            caller: if answer { u64::from(request.caller) } else { 0 },
            share: handle,
            share_write: writable,
            shared_length: length,
        }
    }

    fn write_info<T: Target>(address: u64, info: &MessageInfo) -> Result<()> {
        if address == 0 {
            return Ok(());
        }
        let bytes = unsafe {
            core::slice::from_raw_parts(
                (info as *const MessageInfo).cast::<u8>(),
                size_of::<MessageInfo>(),
            )
        };
        if T::copy_to_user(address, bytes) {
            Ok(())
        } else {
            Err(Error::InvalidArgument)
        }
    }

    fn pending<T: Target>(&self, caller: u32, service: *mut Service) -> usize {
        let mut count = 0;
        process::<T, _>(caller, |p| {
            let mut request = p.message_requests as *mut Request;
            while !request.is_null() {
                if unsafe { (*request).service == service } {
                    count += 1;
                }
                request = unsafe { (*request).caller_next };
            }
        });
        count
    }

    fn enqueue<T: Target>(
        &mut self,
        call: &Call,
        owner: u32,
        service: *mut Service,
    ) -> Result<u64> {
        self.enqueue_inner::<T>(call, owner, service, None)
    }

    fn enqueue_kernel<T: Target>(
        &mut self,
        name: [u8; 32],
        owner: u32,
        service: *mut Service,
        buffers: KernelBuffers<'_>,
        timeout: u64,
    ) -> Result<u64> {
        let call = Call {
            name,
            input: 0,
            output: 0,
            capacity: buffers.output_capacity as u64,
            length: buffers.input.len() as u64,
            timeout,
            info: 0,
            share: 0,
            share_write: 0,
        };
        self.enqueue_inner::<T>(&call, owner, service, Some(buffers))
    }

    fn enqueue_inner<T: Target>(
        &mut self,
        call: &Call,
        owner: u32,
        service: *mut Service,
        buffers: Option<KernelBuffers<'_>>,
    ) -> Result<u64> {
        if self.pending::<T>(owner, service) >= MAX_PENDING {
            return Err(Error::Busy);
        }
        let length = usize::try_from(call.length).map_err(|_| Error::InvalidArgument)?;
        let capacity = usize::try_from(call.capacity).map_err(|_| Error::InvalidArgument)?;
        if length > MAX_PAYLOAD || capacity > MAX_PAYLOAD {
            return Err(Error::InvalidArgument);
        }
        let share = self.pass_share::<T>(
            owner,
            call.share,
            unsafe { (*service).owner },
            call.share_write != 0,
        )?;
        let number = match self.number(false) {
            Some(number) => number,
            None => {
                self.drop_handle::<T>(share);
                return Err(Error::NoMemory);
            }
        };
        let request = match Self::allocate::<T, Request>(Request {
            next: core::ptr::null_mut(),
            caller_next: core::ptr::null_mut(),
            service: core::ptr::null_mut(),
            caller: owner,
            number,
            state: QUEUED,
            length: 0,
            payload: core::ptr::null_mut(),
            answer_capacity: capacity,
            answer_address: call.output,
            info_address: call.info,
            deadline: if call.timeout == u64::MAX {
                u64::MAX
            } else {
                T::now().saturating_add(call.timeout)
            },
            share,
            error: Error::InvalidArgument,
            kernel: buffers.is_some(),
            kernel_async: false,
        }) {
            Some(request) => request,
            None => {
                self.drop_handle::<T>(share);
                return Err(Error::NoMemory);
            }
        };
        let payload = match Self::payload::<T>(length) {
            Some(payload) => payload,
            None => {
                self.remove_request::<T>(request);
                return Err(Error::NoMemory);
            }
        };
        unsafe {
            (*request).payload = payload;
            (*request).length = length;
        }
        if let Some(buffers) = buffers {
            if buffers.input.len() != length {
                self.remove_request::<T>(request);
                return Err(Error::InvalidArgument);
            }
            if length != 0 {
                unsafe {
                    core::ptr::copy_nonoverlapping(buffers.input.as_ptr(), payload, length);
                }
            }
        } else if length != 0
            && !T::copy_from_user(call.input, unsafe {
                core::slice::from_raw_parts_mut(payload, length)
            })
        {
            self.remove_request::<T>(request);
            return Err(Error::InvalidArgument);
        }
        process::<T, _>(owner, |p| unsafe {
            (*request).caller_next = p.message_requests as *mut Request;
            p.message_requests = request as usize;
        });
        unsafe {
            (*request).service = service;
            if (*service).last.is_null() {
                (*service).first = request;
            } else {
                (*(*service).last).next = request;
            }
            (*service).last = request;
        }
        Ok(number)
    }

    fn async_pending(&self, service: *mut Service) -> usize {
        let mut count = 0;
        let mut request = unsafe { (*service).first };
        while !request.is_null() {
            if unsafe { (*request).kernel_async } {
                count += 1;
            }
            request = unsafe { (*request).next };
        }
        count
    }

    /// Enqueues a kernel-owned request without linking it to the caller's
    /// process. The service replies once and the kernel then frees it.
    fn enqueue_async<T: Target>(
        &mut self,
        caller: u32,
        service: *mut Service,
        input: &[u8],
    ) -> Result<()> {
        if caller == 0 || input.len() > MAX_PAYLOAD {
            return Err(Error::InvalidArgument);
        }
        if self.async_pending(service) >= MAX_ASYNC_PENDING {
            return Err(Error::Busy);
        }
        let number = self.number(false).ok_or(Error::NoMemory)?;
        let request = Self::allocate::<T, Request>(Request {
            next: core::ptr::null_mut(),
            caller_next: core::ptr::null_mut(),
            service: core::ptr::null_mut(),
            caller,
            number,
            state: QUEUED,
            length: 0,
            payload: core::ptr::null_mut(),
            answer_capacity: 0,
            answer_address: 0,
            info_address: 0,
            deadline: u64::MAX,
            share: core::ptr::null_mut(),
            error: Error::InvalidArgument,
            kernel: true,
            kernel_async: true,
        })
        .ok_or(Error::NoMemory)?;
        let payload = match Self::payload::<T>(input.len()) {
            Some(payload) => payload,
            None => {
                self.remove_request::<T>(request);
                return Err(Error::NoMemory);
            }
        };
        if !input.is_empty() {
            unsafe {
                core::ptr::copy_nonoverlapping(input.as_ptr(), payload, input.len());
            }
        }
        unsafe {
            (*request).payload = payload;
            (*request).length = input.len();
            (*request).service = service;
            if (*service).last.is_null() {
                (*service).first = request;
            } else {
                (*(*service).last).next = request;
            }
            (*service).last = request;
        }
        Ok(())
    }

    fn collect<T: Target>(&mut self, request: *mut Request) -> Result<i64> {
        let state = unsafe { (*request).state };
        if state == FAILED {
            let error = unsafe { (*request).error };
            self.remove_request::<T>(request);
            return Err(error);
        }
        if state != ANSWERED {
            return Err(Error::Timeout);
        }
        let length = unsafe { (*request).length };
        let capacity = unsafe { (*request).answer_capacity };
        let info = Self::info(request, true);
        if length > capacity {
            let written = Self::write_info::<T>(unsafe { (*request).info_address }, &info);
            if written.is_ok() {
                let share = unsafe { (*request).share };
                if !share.is_null() {
                    Self::link_handle::<T>(share);
                    unsafe { (*request).share = core::ptr::null_mut() };
                }
            }
            self.remove_request::<T>(request);
            written?;
            return Err(Error::TooLong);
        }
        let info_written = Self::write_info::<T>(unsafe { (*request).info_address }, &info);
        let copied = if unsafe { (*request).kernel } {
            false
        } else if info_written.is_err() {
            false
        } else {
            length == 0
                || T::copy_to_user(unsafe { (*request).answer_address }, unsafe {
                    core::slice::from_raw_parts((*request).payload, length)
                })
        };
        if info_written.is_err() || !copied {
            self.remove_request::<T>(request);
            return Err(Error::InvalidArgument);
        }
        let share = unsafe { (*request).share };
        if !share.is_null() {
            Self::link_handle::<T>(share);
            unsafe { (*request).share = core::ptr::null_mut() };
        }
        self.remove_request::<T>(request);
        Ok(length as i64)
    }

    fn collect_kernel<T: Target>(
        &mut self,
        request: *mut Request,
        output: &mut [u8],
    ) -> Result<i64> {
        if !unsafe { (*request).kernel } {
            self.remove_request::<T>(request);
            return Err(Error::InvalidArgument);
        }
        let state = unsafe { (*request).state };
        if state == FAILED {
            let error = unsafe { (*request).error };
            self.remove_request::<T>(request);
            return Err(error);
        }
        if state != ANSWERED {
            return Err(Error::Timeout);
        }
        let length = unsafe { (*request).length };
        if length > output.len() {
            self.remove_request::<T>(request);
            return Err(Error::TooLong);
        }
        if length != 0 {
            unsafe {
                core::ptr::copy_nonoverlapping((*request).payload, output.as_mut_ptr(), length);
            }
        }
        let share = unsafe { (*request).share };
        if !share.is_null() {
            Self::link_handle::<T>(share);
            unsafe { (*request).share = core::ptr::null_mut() };
        }
        self.remove_request::<T>(request);
        Ok(length as i64)
    }

    fn release_process<T: Target>(&mut self, id: u32) {
        let services = process::<T, _>(id, |p| {
            core::mem::take(&mut p.message_services) as *mut Service
        })
        .unwrap_or(core::ptr::null_mut());
        let mut service = services;
        while !service.is_null() {
            let next = unsafe { (*service).owned_next };
            self.retire_service::<T>(service);
            service = next;
        }
        let requests = process::<T, _>(id, |p| {
            core::mem::take(&mut p.message_requests) as *mut Request
        })
        .unwrap_or(core::ptr::null_mut());
        let mut request = requests;
        while !request.is_null() {
            let next = unsafe { (*request).caller_next };
            unsafe { (*request).caller_next = core::ptr::null_mut() };
            if unsafe { (*request).service.is_null() || (*request).state != RECEIVED } {
                self.remove_request::<T>(request);
            } else {
                unsafe {
                    (*request).state = FAILED;
                    (*request).error = Error::Ended;
                }
            }
            request = next;
        }
        let handles = process::<T, _>(id, |p| {
            core::mem::take(&mut p.message_handles) as *mut Handle
        })
        .unwrap_or(core::ptr::null_mut());
        let mut handle = handles;
        while !handle.is_null() {
            let next = unsafe { (*handle).next };
            unsafe { (*handle).next = core::ptr::null_mut() };
            let shared = unsafe { (*handle).shared };
            if unsafe { (*shared).creator == id && (*shared).charged } {
                charge::<T>(id, -(unsafe { (*shared).pages } as i64));
                unsafe { (*shared).charged = false };
            }
            self.drop_handle::<T>(handle);
            handle = next;
        }
    }

    fn create_pages<T: Target>(owner: u32, number: u64) -> Result<()> {
        let mut failed = false;
        loop {
            let done = locked::<T, _>(|messages| {
                let handle = messages
                    .handle::<T>(owner, number)
                    .ok_or(Error::InvalidHandle)?;
                let shared = unsafe { (*handle).shared };
                failed = unsafe { (*handle).failed };
                if failed {
                    if rollback_page::<T>(handle)? {
                        release_range::<T>(owner, unsafe { (*handle).address });
                        messages.drop_handle::<T>(handle);
                        return Ok(true);
                    }
                    return Ok(false);
                }
                let index = unsafe { (*shared).allocated };
                let page = match T::allocate_page() {
                    Some(page) => page,
                    None => {
                        failed = true;
                        unsafe { (*handle).failed = true };
                        return Ok(false);
                    }
                };
                if !T::zero_page(page) {
                    T::free_page(page);
                    failed = true;
                    unsafe { (*handle).failed = true };
                    return Ok(false);
                }
                let address = unsafe { (*handle).address } + index as u64 * PAGE_SIZE;
                if !append_page::<T>(shared, page) {
                    T::free_page(page);
                    failed = true;
                    unsafe { (*handle).failed = true };
                    return Ok(false);
                }
                if !T::map_shared_page(unsafe { (*handle).owner }, address, page as *mut u8, true) {
                    remove_page::<T>(shared);
                    T::free_page(page);
                    failed = true;
                    unsafe { (*handle).failed = true };
                    return Ok(false);
                }
                unsafe {
                    (*handle).step = (*shared).allocated;
                    if (*handle).step == (*shared).pages {
                        (*handle).state = MAPPED;
                        charge::<T>(owner, (*shared).pages as i64);
                        (*shared).charged = true;
                        return Ok(true);
                    }
                }
                Ok(false)
            })?;
            if done {
                return if failed { Err(Error::NoMemory) } else { Ok(()) };
            }
            T::pause();
        }
    }

    fn map_pages<T: Target>(owner: u32, number: u64) -> Result<u64> {
        let mut failed = false;
        loop {
            let result = locked::<T, _>(|messages| {
                let handle = messages
                    .handle::<T>(owner, number)
                    .ok_or(Error::InvalidHandle)?;
                let shared = unsafe { (*handle).shared };
                if failed {
                    if unsafe { (*handle).step } != 0 {
                        let address = unsafe { (*handle).address }
                            + (unsafe { (*handle).step } - 1) as u64 * PAGE_SIZE;
                        match unmap_shared::<T>(unsafe { (*handle).owner }, address) {
                            Ok(()) => unsafe { (*handle).step -= 1 },
                            Err(Error::Busy) => return Err(Error::Busy),
                            Err(error) => return Err(error),
                        }
                        return Ok(None);
                    }
                    let address = unsafe { (*handle).address };
                    release_range::<T>(owner, address);
                    unsafe {
                        (*handle).state = UNMAPPED;
                        (*handle).step = 0;
                        (*handle).failed = false;
                    }
                    return Ok(Some(Err(Error::NoMemory)));
                }
                match unsafe { (*handle).state } {
                    UNMAPPED => {
                        let address = T::shared_range(owner, unsafe { (*shared).pages })
                            .ok_or(Error::NoMemory)?;
                        unsafe {
                            (*handle).address = address;
                            (*handle).state = MAPPING;
                            (*handle).step = 0;
                        }
                        reserve_range::<T>(owner, address, unsafe { (*shared).pages });
                        Ok(None)
                    }
                    MAPPING => {
                        let step = unsafe { (*handle).step };
                        if step == unsafe { (*shared).pages } {
                            unsafe { (*handle).state = MAPPED };
                            return Ok(Some(Ok(unsafe { (*handle).address })));
                        }
                        let address = unsafe { (*handle).address } + step as u64 * PAGE_SIZE;
                        if !T::map_shared_page(
                            owner,
                            address,
                            page_address::<T>(shared, step) as *mut u8,
                            unsafe { (*handle).writable },
                        ) {
                            unsafe {
                                (*handle).state = MAP_FAILED;
                                (*handle).failed = true;
                            }
                            failed = true;
                            return Ok(None);
                        }
                        unsafe { (*handle).step += 1 };
                        if unsafe { (*handle).step } == unsafe { (*shared).pages } {
                            unsafe { (*handle).state = MAPPED };
                            Ok(Some(Ok(unsafe { (*handle).address })))
                        } else {
                            Ok(None)
                        }
                    }
                    MAP_FAILED => Err(Error::Busy),
                    _ => Err(Error::InvalidHandle),
                }
            })?;
            if let Some(result) = result {
                return result;
            }
            T::pause();
        }
    }

    fn unmap_pages<T: Target>(owner: u32, number: u64, deferred: bool) -> Result<()> {
        loop {
            let done = locked::<T, _>(|messages| {
                let handle = messages
                    .handle::<T>(owner, number)
                    .ok_or(Error::InvalidHandle)?;
                if deferred && !unsafe { (*handle).discarding } {
                    return Err(Error::InvalidHandle);
                }
                let shared = unsafe { (*handle).shared };
                if unsafe { (*handle).failed } {
                    if rollback_page::<T>(handle)? {
                        release_range::<T>(owner, unsafe { (*handle).address });
                        messages.drop_handle::<T>(handle);
                        return Ok(true);
                    }
                    return Ok(false);
                }
                match unsafe { (*handle).state } {
                    UNMAPPED => {
                        messages.drop_handle::<T>(handle);
                        return Ok(true);
                    }
                    MAPPED => unsafe {
                        (*handle).state = UNMAPPING;
                        (*handle).step = 0;
                    },
                    UNMAPPING => {}
                    _ => return Err(Error::InvalidHandle),
                }
                if unsafe { (*handle).step } == unsafe { (*shared).pages } {
                    release_range::<T>(owner, unsafe { (*handle).address });
                    messages.drop_handle::<T>(handle);
                    return Ok(true);
                }
                let address =
                    unsafe { (*handle).address } + unsafe { (*handle).step } as u64 * PAGE_SIZE;
                match unmap_shared::<T>(owner, address) {
                    Ok(()) => unsafe { (*handle).step += 1 },
                    Err(error) => return Err(error),
                }
                Ok(false)
            })?;
            if done {
                return Ok(());
            }
            T::pause();
        }
    }
}

fn unmap_shared<T: Target>(owner: u32, address: u64) -> Result<()> {
    if runtime::user_range_busy::<T>(owner, address, PAGE_SIZE as u64) {
        return Err(Error::Busy);
    }
    if T::unmap_shared_page(owner, address) {
        Ok(())
    } else {
        Err(Error::InvalidHandle)
    }
}

/// Removes the last mapped page of a failed create or map. `Ok(true)` means
/// that no mapped pages remain and the handle can be dropped.
fn rollback_page<T: Target>(handle: *mut Handle) -> Result<bool> {
    if unsafe { (*handle).step } == 0 {
        return Ok(true);
    }
    let address = unsafe { (*handle).address }
        + (unsafe { (*handle).step } - 1) as u64 * PAGE_SIZE;
    unmap_shared::<T>(unsafe { (*handle).owner }, address)?;
    unsafe { (*handle).step -= 1 };
    Ok(false)
}

pub(crate) fn shared_range_busy<T: Target>(
    program: &Process,
    address: u64,
    length: usize,
) -> bool {
    let Some(end) = address.checked_add(length as u64) else { return true };
    let mut handle = program.message_handles as *mut Handle;
    while !handle.is_null() {
        let current = unsafe { &*handle };
        if matches!(
            current.state,
            CREATING | MAPPING | MAP_FAILED | UNMAPPING
        ) {
            let start = current.address;
            let Some(shared_end) = start.checked_add(
                (unsafe { (*current.shared).pages } as u64).saturating_mul(PAGE_SIZE as u64),
            ) else {
                return true;
            };
            if start < end && address < shared_end {
                return true;
            }
        }
        handle = current.next;
    }
    false
}

fn locked<T: Target, R>(operation: impl FnOnce(&mut Messages) -> R) -> R {
    let saved = T::interrupt_save();
    let result = operation(unsafe { &mut *T::messages() });
    T::interrupt_restore(saved);
    result
}

fn answer<T>(result: Result<T>, convert: impl FnOnce(T) -> i64) -> i64 {
    match result {
        Ok(value) => convert(value),
        Err(error) => error as i64,
    }
}

fn wait<T: Target>(timeout: u64, mut step: impl FnMut() -> Option<Result<i64>>) -> i64 {
    let deadline = if timeout == u64::MAX {
        u64::MAX
    } else {
        T::now().saturating_add(timeout)
    };
    let mut event = false;
    let result = loop {
        if let Some(result) = step() {
            break result;
        }
        if timeout != u64::MAX && T::now() >= deadline {
            break Err(Error::Timeout);
        }
        let remaining = if timeout == u64::MAX {
            u32::MAX
        } else {
            deadline.saturating_sub(T::now()).min(u32::MAX as u64) as u32
        };
        if remaining == 0 {
            break Err(Error::Timeout);
        }
        event |= T::wait_event_kind(remaining, EVENT_MESSAGE);
    };
    if event {
        T::return_event(EVENT_MESSAGE);
    }
    answer(result, |value| value)
}

fn copy<T: Target, V>(address: u64, value: &mut V) -> Result<()> {
    if T::copy_from_user(address, unsafe {
        core::slice::from_raw_parts_mut((value as *mut V).cast::<u8>(), size_of::<V>())
    }) {
        Ok(())
    } else {
        Err(Error::InvalidArgument)
    }
}

fn user_name<T: Target>(address: u64) -> Result<[u8; 32]> {
    let mut name = [0; 32];
    if !T::copy_from_user(address, &mut name) || Messages::name(&name).is_err() {
        return Err(Error::InvalidArgument);
    }
    Ok(name)
}

pub fn register<T: Target>(address: u64) -> i64 {
    let name = match user_name::<T>(address) {
        Ok(name) => name,
        Err(error) => return error as i64,
    };
    if crate::audio_broker::is_audio_service(&name) {
        return Error::InvalidArgument as i64;
    }
    let owner = T::current_id();
    let result = locked::<T, _>(|messages| {
        if crate::modules::configured(&name)
            || messages.service_any(&Messages::name(&name)?, None).is_some()
        {
            return Err(Error::NameTaken);
        }
        let mut bytes = [0; 32];
        let len = Messages::name(&name)?.len();
        bytes[..len].copy_from_slice(&name[..len]);
        let service = Messages::allocate::<T, Service>(Service {
            next: messages.services,
            owned_next: core::ptr::null_mut(),
            name: bytes,
            len,
            owner,
            active: true,
            first: core::ptr::null_mut(),
            last: core::ptr::null_mut(),
        })
        .ok_or(Error::NoMemory)?;
        messages.services = service;
        process::<T, _>(owner, |p| unsafe {
            (*service).owned_next = p.message_services as *mut Service;
            p.message_services = service as usize;
        });
        Ok(())
    });
    T::notify(EVENT_MESSAGE);
    answer(result, |_| 0)
}

/// Registers one hidden module service.
pub fn module_register_name<T: Target>(name: [u8; 32], previous: u32) -> i64 {
    let owner = T::current_id();
    let result = locked::<T, _>(|messages| {
        let old = messages.service_any(&Messages::name(&name)?, None);
        if old.is_some_and(|service| {
            let service = unsafe { &*service };
            !service.active || service.owner != previous
        }) {
            return Err(Error::NameTaken);
        }
        let service = Messages::allocate::<T, Service>(Service {
            next: messages.services,
            owned_next: core::ptr::null_mut(),
            name,
            len: Messages::name(&name)?.len(),
            owner,
            active: false,
            first: core::ptr::null_mut(),
            last: core::ptr::null_mut(),
        }).ok_or(Error::NoMemory)?;
        messages.services = service;
        process::<T, _>(owner, |p| {
            unsafe { (*service).owned_next = p.message_services as *mut Service };
            p.message_services = service as usize;
        });
        Ok(())
    });
    T::notify(EVENT_MESSAGE);
    answer(result, |_| 0)
}

/// Makes a hidden registration visible and ends the previous owner's service.
pub fn module_ready<T: Target>(name: [u8; 32], owner: u32, previous: u32) -> i64 {
    let result = locked::<T, _>(|messages| {
        let service = messages.service_any(&Messages::name(&name)?, Some(owner))
            .ok_or(Error::NoService)?;
        let old = if previous != 0 {
            messages.service_any(&Messages::name(&name)?, Some(previous))
        } else {
            None
        };
        if old.is_some_and(|old| unsafe { (*old).owner } != previous)
            || messages.module_conflict(&Messages::name(&name)?, owner, previous)
        {
            return Err(Error::Busy);
        }
        unsafe { (*service).active = true };
        if let Some(old) = old {
            messages.retire_service::<T>(old);
        }
        Ok(())
    });
    T::notify(EVENT_MESSAGE);
    answer(result, |_| 0)
}

pub fn unregister<T: Target>(address: u64) -> i64 {
    let name = match user_name::<T>(address) {
        Ok(name) => name,
        Err(error) => return error as i64,
    };
    let owner = T::current_id();
    let result =
        locked::<T, _>(
            |messages| match messages.service(&Messages::name(&name)?, Some(owner)) {
                Some(service) => {
                    messages.retire_service::<T>(service);
                    Ok(())
                }
                None => Err(Error::NoService),
            },
        );
    T::notify(EVENT_MESSAGE);
    answer(result, |_| 0)
}

pub fn call_service<T: Target>(address: u64) -> i64 {
    let mut call = Call::default();
    if copy::<T, _>(address, &mut call).is_err() || Messages::name(&call.name).is_err() {
        return Error::InvalidArgument as i64;
    }
    if crate::audio_broker::is_audio_service(&call.name) {
        return Error::InvalidArgument as i64;
    }
    let owner = T::current_id();
    let number = locked::<T, _>(|messages| {
        let service = messages
            .service(&Messages::name(&call.name)?, None)
            .ok_or(Error::NoService)?;
        messages.enqueue::<T>(&call, owner, service)
    });
    let number = match number {
        Ok(number) => number,
        Err(error) => return error as i64,
    };
    T::notify(EVENT_MESSAGE);
    wait::<T>(call.timeout, || {
        locked::<T, _>(|messages| {
            let request = match messages.caller_request::<T>(owner, number) {
                Some(request) => request,
                None => return Some(Err(Error::Ended)),
            };
            let state = unsafe { (*request).state };
            if state == ANSWERED || state == FAILED {
                return Some(messages.collect::<T>(request));
            }
            if call.timeout != u64::MAX && T::now() >= unsafe { (*request).deadline } {
                messages.abandon::<T>(request, Error::Timeout);
                return Some(Err(Error::Timeout));
            }
            None
        })
    })
}

/// Calls a named service with kernel buffers. The caller PID is taken from the
/// current process, never from the message bytes. The wait never holds the
/// message lock.
pub fn call_kernel<T: Target>(
    name: &str,
    input: &[u8],
    output: &mut [u8],
    timeout: u64,
) -> Result<usize> {
    let name = kernel_service_name(name)?;
    if input.len() > MAX_PAYLOAD
        || output.len() > MAX_PAYLOAD
        || timeout == u64::MAX
        || T::current_process().is_none()
        || T::current_id() == 0
    {
        return Err(Error::InvalidArgument);
    }
    let owner = T::current_id();
    let call = Call {
        name,
        ..Call::default()
    };
    let number = locked::<T, _>(|messages| {
        let service = messages
            .service(&Messages::name(&call.name)?, None)
            .ok_or(Error::NoService)?;
        messages.enqueue_kernel::<T>(
            call.name,
            owner,
            service,
            KernelBuffers {
                input,
                output_capacity: output.len(),
            },
            timeout,
        )
    });
    let number = match number {
        Ok(number) => number,
        Err(error) => return Err(error),
    };
    T::notify(EVENT_MESSAGE);
    #[cfg(test)]
    run_test_wait_hook(number);
    let result = wait::<T>(timeout, || {
        locked::<T, _>(|messages| {
            let request = match messages.caller_request::<T>(owner, number) {
                Some(request) => request,
                None => return Some(Err(Error::Ended)),
            };
            let state = unsafe { (*request).state };
            if state == ANSWERED || state == FAILED {
                return Some(messages.collect_kernel::<T>(request, output));
            }
            if T::now() >= unsafe { (*request).deadline } {
                messages.abandon::<T>(request, Error::Timeout);
                return Some(Err(Error::Timeout));
            }
            None
        })
    });
    crate::message_abi::result(result).map(|length| length as usize)
}

/// Returns the owner of an active named service.
pub fn service_owner<T: Target>(text: &str) -> Option<u32> {
    let name = kernel_service_name(text).ok()?;
    let name = Messages::name(&name).ok()?;
    locked::<T, _>(|messages| {
        messages
            .service(name, None)
            .map(|service| unsafe { (*service).owner })
    })
}

/// Whether an active named service can receive kernel-originated calls.
pub fn service_available<T: Target>(text: &str) -> bool {
    let Ok(name) = kernel_service_name(text) else {
        return false;
    };
    locked::<T, _>(|messages| {
        messages
            .service(&Messages::name(&name).unwrap(), None)
            .is_some()
    })
}

fn kernel_service_name(text: &str) -> Result<[u8; 32]> {
    let bytes = text.as_bytes();
    if bytes.is_empty() || bytes.len() > MAX_NAME {
        return Err(Error::InvalidArgument);
    }
    let mut name = [0; 32];
    name[..bytes.len()].copy_from_slice(bytes);
    Messages::name(&name)?;
    Ok(name)
}

/// Queues a kernel-originated request without waiting for its reply.
pub fn enqueue_async<T: Target>(text: &str, caller: u32, input: &[u8]) -> Result<()> {
    let name = kernel_service_name(text)?;
    if caller == 0 || input.len() > MAX_PAYLOAD {
        return Err(Error::InvalidArgument);
    }
    let result = locked::<T, _>(|messages| {
        let service = messages
            .service(&Messages::name(&name)?, None)
            .ok_or(Error::NoService)?;
        messages.enqueue_async::<T>(caller, service, input)
    });
    if result.is_ok() {
        T::notify(EVENT_MESSAGE);
    }
    result
}

pub fn receive_service<T: Target>(address: u64) -> i64 {
    let mut call = Receive::default();
    if copy::<T, _>(address, &mut call).is_err()
        || call.capacity > MAX_PAYLOAD as u64
        || Messages::name(&call.name).is_err()
    {
        return Error::InvalidArgument as i64;
    }
    let owner = T::current_id();
    let name = Messages::name(&call.name).unwrap();
    let mut existed = false;
    let result = wait::<T>(call.timeout, || {
        locked::<T, _>(|messages| {
            let service = match messages.service(name, Some(owner)) {
                Some(service) => service,
                None => {
                    return Some(Err(if existed {
                        Error::Ended
                    } else {
                        Error::NoService
                    }))
                }
            };
            existed = true;
            let mut request = unsafe { (*service).first };
            while !request.is_null() && unsafe { (*request).state } != QUEUED {
                request = unsafe { (*request).next };
            }
            if request.is_null() {
                return None;
            }
            let length = unsafe { (*request).length };
            let mut info = Messages::info(request, false);
            info.caller = u64::from(unsafe { (*request).caller });
            if Messages::write_info::<T>(call.info, &info).is_err() {
                return Some(Err(Error::InvalidArgument));
            }
            if length > call.capacity as usize {
                return Some(Err(Error::TooLong));
            }
            if length != 0
                && !T::copy_to_user(call.output, unsafe {
                    core::slice::from_raw_parts((*request).payload, length)
                })
            {
                return Some(Err(Error::InvalidArgument));
            }
            let share = unsafe { (*request).share };
            if !share.is_null() {
                Messages::link_handle::<T>(share);
                unsafe { (*request).share = core::ptr::null_mut() };
            }
            Messages::free_payload::<T>(unsafe { (*request).payload }, length);
            unsafe {
                (*request).payload = core::ptr::null_mut();
                (*request).length = 0;
                (*request).state = RECEIVED;
            }
            Some(Ok(unsafe { (*request).number } as i64))
        })
    });
    T::notify(EVENT_MESSAGE);
    result
}

pub fn reply_service<T: Target>(address: u64) -> i64 {
    let mut call = Reply::default();
    if copy::<T, _>(address, &mut call).is_err()
        || call.length > MAX_PAYLOAD as u64
        || Messages::name(&call.name).is_err()
    {
        return Error::InvalidArgument as i64;
    }
    let owner = T::current_id();
    let result = locked::<T, _>(|messages| -> Result<()> {
        let service = messages
            .service(&Messages::name(&call.name)?, None)
            .ok_or(Error::NoService)?;
        if unsafe { (*service).owner } != owner {
            return Err(Error::NoService);
        }
        let request = messages
            .request(service, call.request)
            .ok_or(Error::InvalidArgument)?;
        if unsafe { (*request).state } == FAILED {
            let error = unsafe { (*request).error };
            messages.remove_request::<T>(request);
            return Err(error);
        }
        if unsafe { (*request).state } != RECEIVED {
            return Err(Error::InvalidArgument);
        }
        if T::now() >= unsafe { (*request).deadline } {
            if unsafe { (*request).kernel_async } {
                messages.remove_request::<T>(request);
            } else {
                messages.unlink_service(request);
                unsafe {
                    (*request).service = core::ptr::null_mut();
                    (*request).state = FAILED;
                    (*request).error = Error::Timeout;
                }
            }
            return Err(Error::Timeout);
        }
        if unsafe { (*request).kernel_async } {
            messages.remove_request::<T>(request);
            return Ok(());
        }
        let length = call.length as usize;
        if length > unsafe { (*request).answer_capacity } {
            messages.unlink_service(request);
            unsafe {
                (*request).payload = core::ptr::null_mut();
                (*request).length = length;
                (*request).state = ANSWERED;
                (*request).service = core::ptr::null_mut();
            }
            return Ok(());
        }
        let answer = Messages::payload::<T>(length).ok_or(Error::NoMemory)?;
        if length != 0
            && !T::copy_from_user(call.input, unsafe {
                core::slice::from_raw_parts_mut(answer, length)
            })
        {
            Messages::free_payload::<T>(answer, length);
            return Err(Error::InvalidArgument);
        }
        let share = match messages.pass_share::<T>(
            owner,
            call.share,
            unsafe { (*request).caller },
            call.share_write != 0,
        ) {
            Ok(share) => share,
            Err(error) => {
                Messages::free_payload::<T>(answer, length);
                return Err(error);
            }
        };
        messages.unlink_service(request);
        unsafe {
            (*request).payload = answer;
            (*request).length = length;
            (*request).share = share;
            (*request).state = ANSWERED;
            (*request).service = core::ptr::null_mut();
        }
        Ok(())
    });
    T::notify(EVENT_MESSAGE);
    answer(result, |_| 0)
}

pub fn release_process<T: Target>(id: u32) {
    let saved = T::interrupt_save();
    unsafe { &mut *T::messages() }.release_process::<T>(id);
    T::notify(EVENT_MESSAGE);
    T::interrupt_restore(saved);
}

pub fn share_create<T: Target>(length: u64, output: u64) -> i64 {
    let owner = T::current_id();
    if !T::writable(output, size_of::<SharedInfo>()) {
        return Error::InvalidArgument as i64;
    }
    if length == 0 || length > MAX_SHARED {
        return Error::InvalidArgument as i64;
    }
    let result = locked::<T, _>(|messages| -> Result<u64> {
        let pages = (length as usize).div_ceil(PAGE_SIZE as usize);
        let first = metadata::<T>().ok_or(Error::NoMemory)?;
        let shared = match Messages::allocate::<T, Shared>(Shared {
            creator: owner,
            pages,
            allocated: 0,
            first,
            last: first,
            references: 0,
            charged: false,
        }) {
            Some(shared) => shared,
            None => {
                T::free_page(first as u64);
                return Err(Error::NoMemory);
            }
        };
        let address = match T::shared_range(owner, pages) {
            Some(address) => address,
            None => {
                messages.drop_shared::<T>(shared);
                return Err(Error::NoMemory);
            }
        };
        let number = match messages.number(true) {
            Some(number) => number,
            None => {
                messages.drop_shared::<T>(shared);
                return Err(Error::NoMemory);
            }
        };
        let handle = match Messages::allocate::<T, Handle>(Handle {
            next: core::ptr::null_mut(),
            discard_next: core::ptr::null_mut(),
            owner,
            number,
            shared,
            address,
            writable: true,
            state: CREATING,
            step: 0,
            failed: false,
            discarding: false,
        }) {
            Some(handle) => handle,
            None => {
                messages.drop_shared::<T>(shared);
                return Err(Error::NoMemory);
            }
        };
        unsafe { (*shared).references = 1 };
        Messages::link_handle::<T>(handle);
        let info = SharedInfo {
            handle: number,
            address,
            length,
        };
        if !T::copy_to_user(output, unsafe {
            core::slice::from_raw_parts(
                (&info as *const SharedInfo).cast::<u8>(),
                size_of::<SharedInfo>(),
            )
        }) {
            messages.drop_handle::<T>(handle);
            return Err(Error::InvalidArgument);
        }
        reserve_range::<T>(owner, address, pages);
        Ok(number)
    });
    let result = match result {
        Ok(number) => Messages::create_pages::<T>(owner, number),
        Err(error) => Err(error),
    };
    T::notify(EVENT_MESSAGE);
    answer(result, |_| 0)
}

fn share_handle<T: Target>(address: u64) -> Result<u64> {
    let mut share = Share::default();
    copy::<T, _>(address, &mut share)?;
    Ok(share.handle)
}

pub fn share_map_call<T: Target>(address: u64) -> i64 {
    match share_handle::<T>(address) {
        Ok(handle) => share_map::<T>(handle),
        Err(error) => error as i64,
    }
}

pub fn share_map<T: Target>(handle: u64) -> i64 {
    let result = Messages::map_pages::<T>(T::current_id(), handle);
    T::notify(EVENT_MESSAGE);
    answer(result, |address| address as i64)
}

pub fn share_unmap_call<T: Target>(address: u64) -> i64 {
    match share_handle::<T>(address) {
        Ok(handle) => share_unmap::<T>(handle),
        Err(error) => error as i64,
    }
}

pub fn share_unmap<T: Target>(handle: u64) -> i64 {
    let owner = T::current_id();
    locked::<T, _>(|messages| {
        if let Some(handle) = messages.handle::<T>(owner, handle) {
            messages.unlink_discard(handle);
        }
    });
    let result = Messages::unmap_pages::<T>(owner, handle, false);
    T::notify(EVENT_MESSAGE);
    answer(result, |_| 0)
}

pub fn share_discard_call<T: Target>(address: u64) -> i64 {
    match share_handle::<T>(address) {
        Ok(handle) => share_discard::<T>(handle),
        Err(error) => error as i64,
    }
}

/// Starts cleanup without waiting for a thread that may hold a user buffer.
/// A busy handle stays on the deferred list for a later syscall boundary.
pub fn share_discard<T: Target>(handle: u64) -> i64 {
    let owner = T::current_id();
    let result = locked::<T, _>(|messages| -> Result<()> {
        let handle = messages
            .handle::<T>(owner, handle)
            .ok_or(Error::InvalidHandle)?;
        messages.link_discard(handle);
        Ok(())
    });
    if let Err(error) = result {
        return error as i64;
    }
    let result = Messages::unmap_pages::<T>(owner, handle, true);
    T::notify(EVENT_MESSAGE);
    answer(result, |_| 0)
}

/// Makes one bounded, round-robin attempt at a deferred handle.
pub fn retry_discards<T: Target>() {
    let next = locked::<T, _>(|messages| messages.rotate_discard());
    if let Some((owner, number)) = next {
        let _ = Messages::unmap_pages::<T>(owner, number, true);
        T::notify(EVENT_MESSAGE);
    }
}

#[path = "messages_tests.rs"]
mod tests;
