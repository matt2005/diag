// SPDX-License-Identifier: GPL-3.0-only
//! Loads a J2534-1 05.00 library and calls it through [`Api`].
//!
//! This is the only module that calls into a driver. All of the `unsafe` code
//! lives here (AD-2). The structs are `repr(C, packed)` because SAE J2534-1
//! requires vendor DLLs to use 1-byte packing, and the OpenDIAG driver does too.
//!
//! The functions use `extern "system"`, which is `__stdcall` on 32-bit Windows,
//! as the J2534 ABI requires. Other platforms use the C convention.

use std::ffi::{CString, c_char, c_void};
use std::path::Path;

use libloading::Library as Dll;

use super::api::{Api, ConnectRequest, Iso15765Descriptor, RawMessage, Version};
use super::constants::{
    CONNECTOR_J1962, DATA_MAX, DESCRIPTION_MAX, ERR_BUFFER_EMPTY, ERR_BUFFER_OVERFLOW, ERR_FAILED,
    ERR_NOT_SUPPORTED, ERR_OPEN_FAILED, ERR_TIMEOUT, IOCTL_FAST_INIT, IOCTL_FIVE_BAUD_INIT,
    IOCTL_READ_PIN_VOLTAGE, IOCTL_SET_CONFIG, STATUS_NOERROR, Status,
};

/// The PASSTHRU_MSG layout (§7.2.1). `data_buffer` is application-owned.
#[repr(C, packed)]
#[derive(Clone, Copy)]
struct MsgRaw {
    protocol_id: u32,
    msg_handle: u32,
    rx_status: u32,
    tx_flags: u32,
    timestamp: u32,
    data_length: u32,
    extra_data_index: u32,
    data_buffer: *mut u8,
    data_buffer_size: u32,
}

/// RESOURCE_STRUCT (§9.18). Passed by value.
#[repr(C, packed)]
#[derive(Clone, Copy)]
struct ResourceStruct {
    connector: u32,
    num_of_resources: u32,
    resource_list: *mut u32,
}

/// ISO15765_CHANNEL_DESCRIPTOR (§9.19).
#[repr(C, packed)]
#[derive(Clone, Copy)]
struct DescriptorRaw {
    local_tx_flags: u32,
    remote_tx_flags: u32,
    local_address: [u8; 5],
    remote_address: [u8; 5],
}

/// SBYTE_ARRAY (§9.23).
#[repr(C, packed)]
#[derive(Clone, Copy)]
struct ByteArray {
    num_of_bytes: u32,
    byte_ptr: *mut u8,
}

/// SCONFIG (§9.22): one parameter and its value.
#[repr(C, packed)]
#[derive(Clone, Copy)]
struct ConfigRaw {
    parameter: u32,
    value: u32,
}

/// SCONFIG_LIST (§9.21).
#[repr(C, packed)]
#[derive(Clone, Copy)]
struct ConfigList {
    num_of_params: u32,
    config_ptr: *mut ConfigRaw,
}

type OpenFn = unsafe extern "system" fn(*const c_char, *mut u32) -> i32;
type CloseFn = unsafe extern "system" fn(u32) -> i32;
type ReadVersionFn = unsafe extern "system" fn(u32, *mut c_char, *mut c_char, *mut c_char) -> i32;
type ConnectFn = unsafe extern "system" fn(u32, u32, u32, u32, ResourceStruct, *mut u32) -> i32;
type ChannelFn = unsafe extern "system" fn(u32) -> i32;
type LogicalConnectFn = unsafe extern "system" fn(u32, u32, u32, *mut c_void, *mut u32) -> i32;
type ReadMsgsFn = unsafe extern "system" fn(u32, *mut MsgRaw, *mut u32, u32) -> i32;
type QueueMsgsFn = unsafe extern "system" fn(u32, *mut MsgRaw, *mut u32) -> i32;
type WriteMsgsFn = unsafe extern "system" fn(u32, *mut MsgRaw, *mut u32, u32) -> i32;

/// How a message is queued: `PassThruQueueMsgs` (05.00), or `PassThruWriteMsgs` (04.04),
/// which a 04.04 library exports instead. Called with a timeout of 0 it queues and
/// returns at once, which is what `queue_msgs` means.
#[derive(Clone, Copy)]
enum Queue {
    Queue(QueueMsgsFn),
    Write(WriteMsgsFn),
}
type StartFilterFn = unsafe extern "system" fn(u32, u32, *mut MsgRaw, *mut MsgRaw, *mut u32) -> i32;
type StopFilterFn = unsafe extern "system" fn(u32, u32) -> i32;
type IoctlFn = unsafe extern "system" fn(u32, u32, *mut c_void, *mut c_void) -> i32;
type GetLastErrorFn = unsafe extern "system" fn(*mut c_char) -> i32;

/// A loaded J2534 library. Dropping it unloads the DLL.
pub struct Library {
    // Keeps the library mapped while the copied function pointers are in use.
    _dll: Dll,
    open: OpenFn,
    close: CloseFn,
    read_version: ReadVersionFn,
    connect: ConnectFn,
    disconnect: ChannelFn,
    // Absent from a 04.04 library (logical channels are 05.00 only): the call then answers
    // ERR_NOT_SUPPORTED instead of the whole library failing to load.
    logical_connect: Option<LogicalConnectFn>,
    logical_disconnect: Option<ChannelFn>,
    read_msgs: ReadMsgsFn,
    queue_msgs: Queue,
    start_filter: StartFilterFn,
    stop_filter: StopFilterFn,
    ioctl: IoctlFn,
    get_last_error: GetLastErrorFn,
}

/// Copies one function pointer out of the library. The pointer stays valid
/// while the library is loaded, and `Library` keeps it loaded.
fn symbol<T: Copy>(dll: &Dll, name: &[u8]) -> Result<T, libloading::Error> {
    // SAFETY: `T` is always one of the function types above, which match the
    // J2534-1 05.00 prototypes. A wrong library would fail here or at call time.
    unsafe { Ok(*dll.get::<T>(name)?) }
}

fn check(status: i32) -> Result<(), Status> {
    match status as u32 {
        STATUS_NOERROR => Ok(()),
        other => Err(other),
    }
}

/// Reads from the message buffers. Timeouts and empty waits are not errors, and
/// they can still return messages read before the wait ended (Table 38).
fn check_read(status: i32) -> Result<(), Status> {
    match status as u32 {
        STATUS_NOERROR | ERR_TIMEOUT | ERR_BUFFER_EMPTY | ERR_BUFFER_OVERFLOW => Ok(()),
        other => Err(other),
    }
}

fn text(buffer: &[u8]) -> String {
    let end = buffer.iter().position(|&b| b == 0).unwrap_or(buffer.len());
    String::from_utf8_lossy(&buffer[..end]).into_owned()
}

/// Builds one PASSTHRU_MSG over `buffer`. The buffer must outlive the call.
fn msg_over(message: &RawMessage, buffer: &mut [u8]) -> MsgRaw {
    MsgRaw {
        protocol_id: message.protocol_id,
        msg_handle: 0,
        rx_status: message.rx_status,
        tx_flags: message.tx_flags,
        timestamp: message.timestamp_us,
        data_length: buffer.len() as u32,
        extra_data_index: buffer.len() as u32,
        data_buffer: buffer.as_mut_ptr(),
        data_buffer_size: buffer.len() as u32,
    }
}

/// Copies the messages the driver filled in. `count` comes from the driver, so
/// it is clamped to the number of slots we passed in before anything is
/// allocated.
fn messages_from(raw: &[MsgRaw], buffers: &[Vec<u8>], count: u32) -> Vec<RawMessage> {
    let received = (count as usize).min(raw.len());
    let mut out = Vec::with_capacity(received);
    for (slot, buffer) in raw.iter().zip(buffers).take(received) {
        // Copy the packed fields out by value (§7.2.1).
        let raw = *slot;
        let length = (raw.data_length as usize).min(DATA_MAX);
        out.push(RawMessage {
            protocol_id: raw.protocol_id,
            rx_status: raw.rx_status,
            tx_flags: raw.tx_flags,
            timestamp_us: raw.timestamp,
            data: buffer[..length].to_vec(),
        });
    }
    out
}

impl Library {
    /// Loads the library at `path`. The name is the file to load, not a J2534 device name.
    pub fn load(path: impl AsRef<Path>) -> Result<Self, libloading::Error> {
        let dll = {
            // SAFETY: loading a library runs its initialisers. The caller chooses
            // a J2534 library; a bad library is a configuration error.
            unsafe { Dll::new(path.as_ref())? }
        };
        Ok(Self {
            open: symbol(&dll, b"PassThruOpen\0")?,
            close: symbol(&dll, b"PassThruClose\0")?,
            read_version: symbol(&dll, b"PassThruReadVersion\0")?,
            connect: symbol(&dll, b"PassThruConnect\0")?,
            disconnect: symbol(&dll, b"PassThruDisconnect\0")?,
            logical_connect: symbol(&dll, b"PassThruLogicalConnect\0").ok(),
            logical_disconnect: symbol(&dll, b"PassThruLogicalDisconnect\0").ok(),
            read_msgs: symbol(&dll, b"PassThruReadMsgs\0")?,
            queue_msgs: match symbol(&dll, b"PassThruQueueMsgs\0") {
                Ok(queue) => Queue::Queue(queue),
                Err(_) => Queue::Write(symbol(&dll, b"PassThruWriteMsgs\0")?),
            },
            start_filter: symbol(&dll, b"PassThruStartMsgFilter\0")?,
            stop_filter: symbol(&dll, b"PassThruStopMsgFilter\0")?,
            ioctl: symbol(&dll, b"PassThruIoctl\0")?,
            get_last_error: symbol(&dll, b"PassThruGetLastError\0")?,
            _dll: dll,
        })
    }
}

impl Api for Library {
    fn open(&mut self, name: &str) -> Result<u32, Status> {
        let name = CString::new(name).map_err(|_| ERR_OPEN_FAILED)?;
        let mut device = 0u32;
        // SAFETY: `name` is NUL-terminated and lives across the call. `device`
        // is a valid out-pointer.
        let status = unsafe { (self.open)(name.as_ptr(), &mut device) };
        check(status)?;
        Ok(device)
    }

    fn close(&mut self, device: u32) -> Result<(), Status> {
        // SAFETY: the device handle comes from `open`. No pointers are passed.
        check(unsafe { (self.close)(device) })
    }

    fn read_version(&mut self, device: u32) -> Result<Version, Status> {
        let mut firmware = [0u8; DESCRIPTION_MAX];
        let mut dll = [0u8; DESCRIPTION_MAX];
        let mut api = [0u8; DESCRIPTION_MAX];
        // SAFETY: each buffer is 80 bytes, the size the API requires (§7.3.17).
        let status = unsafe {
            (self.read_version)(
                device,
                firmware.as_mut_ptr().cast(),
                dll.as_mut_ptr().cast(),
                api.as_mut_ptr().cast(),
            )
        };
        check(status)?;
        Ok(Version {
            firmware: text(&firmware),
            dll: text(&dll),
            api: text(&api),
        })
    }

    fn connect(&mut self, device: u32, request: &ConnectRequest) -> Result<u32, Status> {
        let mut pins = request.pins.clone();
        let resources = ResourceStruct {
            connector: request.connector,
            num_of_resources: pins.len() as u32,
            resource_list: pins.as_mut_ptr(),
        };
        let mut channel = 0u32;
        // SAFETY: `pins` outlives the call. `channel` is a valid out-pointer.
        let status = unsafe {
            (self.connect)(
                device,
                request.protocol_id,
                request.flags,
                request.baud_rate,
                resources,
                &mut channel,
            )
        };
        check(status)?;
        Ok(channel)
    }

    fn disconnect(&mut self, channel: u32) -> Result<(), Status> {
        // SAFETY: the channel handle comes from `connect`. No pointers are passed.
        check(unsafe { (self.disconnect)(channel) })
    }

    fn logical_connect(
        &mut self,
        physical: u32,
        protocol_id: u32,
        flags: u32,
        descriptor: &Iso15765Descriptor,
    ) -> Result<u32, Status> {
        let logical_connect = self.logical_connect.ok_or(ERR_NOT_SUPPORTED)?;
        let mut raw = DescriptorRaw {
            local_tx_flags: descriptor.local_tx_flags,
            remote_tx_flags: descriptor.remote_tx_flags,
            local_address: descriptor.local_address,
            remote_address: descriptor.remote_address,
        };
        let mut channel = 0u32;
        // SAFETY: `raw` is a valid descriptor for the call's duration. The API
        // reads it and does not keep the pointer.
        let status = unsafe {
            logical_connect(
                physical,
                protocol_id,
                flags,
                (&mut raw as *mut DescriptorRaw).cast(),
                &mut channel,
            )
        };
        check(status)?;
        Ok(channel)
    }

    fn logical_disconnect(&mut self, channel: u32) -> Result<(), Status> {
        let logical_disconnect = self.logical_disconnect.ok_or(ERR_NOT_SUPPORTED)?;
        // SAFETY: the channel handle comes from `logical_connect`.
        check(unsafe { logical_disconnect(channel) })
    }

    fn read_msgs(
        &mut self,
        channel: u32,
        max: usize,
        timeout_ms: u32,
    ) -> Result<Vec<RawMessage>, Status> {
        let mut buffers = vec![vec![0u8; DATA_MAX]; max];
        let mut messages: Vec<MsgRaw> = buffers
            .iter_mut()
            .map(|buffer| MsgRaw {
                protocol_id: 0,
                msg_handle: 0,
                rx_status: 0,
                tx_flags: 0,
                timestamp: 0,
                data_length: 0,
                extra_data_index: 0,
                data_buffer: buffer.as_mut_ptr(),
                data_buffer_size: DATA_MAX as u32,
            })
            .collect();
        let mut count = max as u32;
        // SAFETY: `messages` holds `max` entries, and each points into a buffer
        // in `buffers`. Both outlive the call.
        let status =
            unsafe { (self.read_msgs)(channel, messages.as_mut_ptr(), &mut count, timeout_ms) };
        check_read(status)?;
        Ok(messages_from(&messages, &buffers, count))
    }

    fn queue_msgs(&mut self, channel: u32, messages: &[RawMessage]) -> Result<usize, Status> {
        let mut buffers: Vec<Vec<u8>> = messages.iter().map(|m| m.data.clone()).collect();
        let mut raw: Vec<MsgRaw> = messages
            .iter()
            .zip(buffers.iter_mut())
            .map(|(message, buffer)| msg_over(message, buffer))
            .collect();
        let mut count = messages.len() as u32;
        // SAFETY: `raw` entries point into `buffers`, which outlive the call.
        let status = unsafe {
            match self.queue_msgs {
                Queue::Queue(queue) => queue(channel, raw.as_mut_ptr(), &mut count),
                Queue::Write(write) => write(channel, raw.as_mut_ptr(), &mut count, 0),
            }
        };
        check(status)?;
        Ok(count as usize)
    }

    fn start_msg_filter(
        &mut self,
        channel: u32,
        filter_type: u32,
        mask: &RawMessage,
        pattern: &RawMessage,
    ) -> Result<u32, Status> {
        let mut mask_data = mask.data.clone();
        let mut pattern_data = pattern.data.clone();
        let mut mask_raw = msg_over(mask, &mut mask_data);
        let mut pattern_raw = msg_over(pattern, &mut pattern_data);
        let mut filter_id = 0u32;
        // SAFETY: both messages and their buffers outlive the call. `filter_id`
        // is a valid out-pointer.
        let status = unsafe {
            (self.start_filter)(
                channel,
                filter_type,
                &mut mask_raw,
                &mut pattern_raw,
                &mut filter_id,
            )
        };
        check(status)?;
        Ok(filter_id)
    }

    fn stop_msg_filter(&mut self, channel: u32, filter_id: u32) -> Result<(), Status> {
        // SAFETY: the IDs come from `start_msg_filter` on this channel.
        check(unsafe { (self.stop_filter)(channel, filter_id) })
    }

    fn five_baud_init(&mut self, channel: u32, address: u8) -> Result<[u8; 2], Status> {
        let mut address = address;
        let mut input = ByteArray {
            num_of_bytes: 1,
            byte_ptr: &mut address,
        };
        let mut key = [0u8; 8];
        let mut output = ByteArray {
            num_of_bytes: key.len() as u32,
            byte_ptr: key.as_mut_ptr(),
        };
        // SAFETY: `input` and `output` describe buffers that live across the
        // call. The output capacity is 8 bytes, and the API needs at least 2.
        let status = unsafe {
            (self.ioctl)(
                channel,
                IOCTL_FIVE_BAUD_INIT,
                (&mut input as *mut ByteArray).cast(),
                (&mut output as *mut ByteArray).cast(),
            )
        };
        check(status)?;
        let filled = output.num_of_bytes as usize;
        if filled < 2 {
            return Err(ERR_FAILED);
        }
        Ok([key[0], key[1]])
    }

    fn fast_init(&mut self, channel: u32, request: &RawMessage) -> Result<Vec<u8>, Status> {
        let mut request_data = request.data.clone();
        let mut input = msg_over(request, &mut request_data);
        let mut reply = vec![0u8; DATA_MAX];
        let mut output = MsgRaw {
            protocol_id: request.protocol_id,
            msg_handle: 0,
            rx_status: 0,
            tx_flags: 0,
            timestamp: 0,
            data_length: 0,
            extra_data_index: 0,
            data_buffer: reply.as_mut_ptr(),
            data_buffer_size: DATA_MAX as u32,
        };
        // SAFETY: `input` and `output` point at buffers that live across the call.
        let status = unsafe {
            (self.ioctl)(
                channel,
                IOCTL_FAST_INIT,
                (&mut input as *mut MsgRaw).cast(),
                (&mut output as *mut MsgRaw).cast(),
            )
        };
        check(status)?;
        let length = (output.data_length as usize).min(DATA_MAX);
        reply.truncate(length);
        Ok(reply)
    }

    fn set_config(&mut self, channel: u32, parameter: u32, value: u32) -> Result<(), Status> {
        let mut config = ConfigRaw { parameter, value };
        let mut list = ConfigList {
            num_of_params: 1,
            config_ptr: &mut config,
        };
        // SAFETY: `list` points at `config`, and both live across the call. SET_CONFIG
        // takes no output structure, so the output pointer is null (§7.4.2).
        let status = unsafe {
            (self.ioctl)(
                channel,
                IOCTL_SET_CONFIG,
                (&mut list as *mut ConfigList).cast(),
                std::ptr::null_mut(),
            )
        };
        check(status)
    }

    fn read_pin_voltage_mv(&mut self, device: u32, pin: u32) -> Result<u32, Status> {
        let mut pin = pin;
        let mut resources = ResourceStruct {
            connector: CONNECTOR_J1962,
            num_of_resources: 1,
            resource_list: &mut pin,
        };
        let mut millivolts = 0u32;
        // SAFETY: `resources` and `millivolts` are valid for the call.
        let status = unsafe {
            (self.ioctl)(
                device,
                IOCTL_READ_PIN_VOLTAGE,
                (&mut resources as *mut ResourceStruct).cast(),
                (&mut millivolts as *mut u32).cast(),
            )
        };
        check(status)?;
        Ok(millivolts)
    }

    fn last_error(&mut self) -> String {
        let mut buffer = [0u8; DESCRIPTION_MAX];
        // SAFETY: the buffer is 80 bytes, the size the API requires (§7.3.18).
        unsafe { (self.get_last_error)(buffer.as_mut_ptr().cast()) };
        text(&buffer)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A slot the driver would fill with `data_length` bytes. The copy-out never
    /// reads `data_buffer`, so it is left null.
    fn slot(data_length: u32) -> MsgRaw {
        MsgRaw {
            protocol_id: 6,
            msg_handle: 0,
            rx_status: 0,
            tx_flags: 0,
            timestamp: 0,
            data_length,
            extra_data_index: 0,
            data_buffer: std::ptr::null_mut(),
            data_buffer_size: DATA_MAX as u32,
        }
    }

    /// A DATA_MAX buffer whose first bytes are `payload`.
    fn buffer(payload: &[u8]) -> Vec<u8> {
        let mut buffer = vec![0u8; DATA_MAX];
        buffer[..payload.len()].copy_from_slice(payload);
        buffer
    }

    #[test]
    fn messages_from_clamps_huge_driver_count_to_slots() {
        let raw = [slot(3)];
        let buffers = [buffer(&[1, 2, 3])];

        let out = messages_from(&raw, &buffers, u32::MAX);

        assert_eq!(out.len(), 1);
        assert_eq!(out[0].data, vec![1, 2, 3]);
    }

    #[test]
    fn messages_from_zero_count_is_empty() {
        let raw = [slot(3)];
        let buffers = [buffer(&[1, 2, 3])];

        assert!(messages_from(&raw, &buffers, 0).is_empty());
    }

    #[test]
    fn messages_from_copies_only_counted_messages() {
        let raw = [slot(3), slot(2)];
        let buffers = [buffer(&[1, 2, 3]), buffer(&[9, 8])];

        let out = messages_from(&raw, &buffers, 1);

        assert_eq!(out.len(), 1);
        assert_eq!(out[0].data, buffers[0][..3].to_vec());
    }
}
