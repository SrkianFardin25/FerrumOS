//! The slice of the UEFI interfaces the loader uses, written from the published UEFI 2.10
//! specification.
//!
//! Only the leading fields of each structure are declared, in the order the specification
//! fixes them, because that order is what makes the offsets right. Function pointers this
//! loader never calls are declared as plain words so that the ones after them still land
//! where the firmware expects. Where a structure is used, its full field list is written
//! out; where it is not, it is not here at all.

#![allow(non_snake_case, dead_code)]

use core::ffi::c_void;

pub type EfiHandle = *mut c_void;
pub type EfiStatus = usize;

pub const EFI_SUCCESS: EfiStatus = 0;
pub const EFI_BUFFER_TOO_SMALL: EfiStatus = 0x8000_0000_0000_0005;
pub const EFI_ERROR_MASK: EfiStatus = 0x8000_0000_0000_0000;

pub fn is_error(status: EfiStatus) -> bool {
    status & EFI_ERROR_MASK != 0
}

/// EFI_GUID, UEFI 2.10 §4.4: three little-endian fields then eight raw bytes.
#[repr(C)]
pub struct Guid {
    pub data1: u32,
    pub data2: u16,
    pub data3: u16,
    pub data4: [u8; 8],
}

/// EFI_LOADED_IMAGE_PROTOCOL.
pub const LOADED_IMAGE_GUID: Guid = Guid {
    data1: 0x5b1b31a1,
    data2: 0x9562,
    data3: 0x11d2,
    data4: [0x8e, 0x3f, 0x00, 0xa0, 0xc9, 0x69, 0x72, 0x3b],
};

/// EFI_SIMPLE_FILE_SYSTEM_PROTOCOL.
pub const SIMPLE_FILE_SYSTEM_GUID: Guid = Guid {
    data1: 0x964e5b22,
    data2: 0x6459,
    data3: 0x11d2,
    data4: [0x8e, 0x39, 0x00, 0xa0, 0xc9, 0x69, 0x72, 0x3b],
};

/// EFI_FILE_INFO.
pub const FILE_INFO_GUID: Guid = Guid {
    data1: 0x09576e92,
    data2: 0x6d3f,
    data3: 0x11d2,
    data4: [0x8e, 0x39, 0x00, 0xa0, 0xc9, 0x69, 0x72, 0x3b],
};

/// EFI_TABLE_HEADER, UEFI 2.10 §4.2.
#[repr(C)]
pub struct TableHeader {
    pub signature: u64,
    pub revision: u32,
    pub header_size: u32,
    pub crc32: u32,
    pub reserved: u32,
}

/// EFI_SIMPLE_TEXT_OUTPUT_PROTOCOL, UEFI 2.10 §12.4.
#[repr(C)]
pub struct SimpleTextOutput {
    pub reset: usize,
    pub output_string: extern "efiapi" fn(*mut SimpleTextOutput, *const u16) -> EfiStatus,
    pub test_string: usize,
    pub query_mode: usize,
    pub set_mode: usize,
    pub set_attribute: usize,
    pub clear_screen: usize,
    pub set_cursor_position: usize,
    pub enable_cursor: usize,
    pub mode: *mut c_void,
}

/// EFI_SYSTEM_TABLE, UEFI 2.10 §4.3.
#[repr(C)]
pub struct SystemTable {
    pub hdr: TableHeader,
    pub firmware_vendor: *const u16,
    pub firmware_revision: u32,
    pub console_in_handle: EfiHandle,
    pub con_in: *mut c_void,
    pub console_out_handle: EfiHandle,
    pub con_out: *mut SimpleTextOutput,
    pub standard_error_handle: EfiHandle,
    pub std_err: *mut SimpleTextOutput,
    pub runtime_services: *mut c_void,
    pub boot_services: *mut BootServices,
}

/// EFI_MEMORY_DESCRIPTOR, UEFI 2.10 §7.2. The firmware may pad entries, so the stride is
/// always taken from `descriptor_size` rather than from `size_of` this struct.
#[repr(C)]
pub struct MemoryDescriptor {
    pub kind: u32,
    pub physical_start: u64,
    pub virtual_start: u64,
    pub number_of_pages: u64,
    pub attribute: u64,
}

pub const EFI_LOADER_CODE: u32 = 1;
pub const EFI_LOADER_DATA: u32 = 2;
pub const ALLOCATE_ANY_PAGES: u32 = 0;
pub const ALLOCATE_ADDRESS: u32 = 2;

/// EFI_BOOT_SERVICES, UEFI 2.10 §4.4 (table 4.5). The functions are in specification
/// order; the ones this loader calls are typed, the rest are placeholders.
#[repr(C)]
pub struct BootServices {
    pub hdr: TableHeader,
    pub raise_tpl: usize,
    pub restore_tpl: usize,
    pub allocate_pages: extern "efiapi" fn(u32, u32, usize, *mut u64) -> EfiStatus,
    pub free_pages: extern "efiapi" fn(u64, usize) -> EfiStatus,
    pub get_memory_map: extern "efiapi" fn(
        *mut usize,
        *mut MemoryDescriptor,
        *mut usize,
        *mut usize,
        *mut u32,
    ) -> EfiStatus,
    pub allocate_pool: extern "efiapi" fn(u32, usize, *mut *mut c_void) -> EfiStatus,
    pub free_pool: extern "efiapi" fn(*mut c_void) -> EfiStatus,
    pub create_event: usize,
    pub set_timer: usize,
    pub wait_for_event: usize,
    pub signal_event: usize,
    pub close_event: usize,
    pub check_event: usize,
    pub install_protocol_interface: usize,
    pub reinstall_protocol_interface: usize,
    pub uninstall_protocol_interface: usize,
    pub handle_protocol:
        extern "efiapi" fn(EfiHandle, *const Guid, *mut *mut c_void) -> EfiStatus,
    pub reserved: usize,
    pub register_protocol_notify: usize,
    pub locate_handle: usize,
    pub locate_device_path: usize,
    pub install_configuration_table: usize,
    pub load_image: usize,
    pub start_image: usize,
    pub exit: usize,
    pub unload_image: usize,
    pub exit_boot_services: extern "efiapi" fn(EfiHandle, usize) -> EfiStatus,
    pub get_next_monotonic_count: usize,
    pub stall: extern "efiapi" fn(usize) -> EfiStatus,
    pub set_watchdog_timer: extern "efiapi" fn(usize, u64, usize, *const u16) -> EfiStatus,
}

/// EFI_LOADED_IMAGE_PROTOCOL, UEFI 2.10 §9.2.
#[repr(C)]
pub struct LoadedImage {
    pub revision: u32,
    pub parent_handle: EfiHandle,
    pub system_table: *mut SystemTable,
    pub device_handle: EfiHandle,
    pub file_path: *mut c_void,
    pub reserved: *mut c_void,
    pub load_options_size: u32,
    pub load_options: *mut c_void,
    pub image_base: *mut c_void,
    pub image_size: u64,
    pub image_code_type: u32,
    pub image_data_type: u32,
    pub unload: usize,
}

/// EFI_SIMPLE_FILE_SYSTEM_PROTOCOL, UEFI 2.10 §13.4.
#[repr(C)]
pub struct SimpleFileSystem {
    pub revision: u64,
    pub open_volume: extern "efiapi" fn(*mut SimpleFileSystem, *mut *mut File) -> EfiStatus,
}

pub const EFI_FILE_MODE_READ: u64 = 0x0000_0000_0000_0001;

/// EFI_FILE_PROTOCOL, UEFI 2.10 §13.5.
#[repr(C)]
pub struct File {
    pub revision: u64,
    pub open: extern "efiapi" fn(*mut File, *mut *mut File, *const u16, u64, u64) -> EfiStatus,
    pub close: extern "efiapi" fn(*mut File) -> EfiStatus,
    pub delete: usize,
    pub read: extern "efiapi" fn(*mut File, *mut usize, *mut u8) -> EfiStatus,
    pub write: usize,
    pub get_position: usize,
    pub set_position: usize,
    pub get_info:
        extern "efiapi" fn(*mut File, *const Guid, *mut usize, *mut u8) -> EfiStatus,
}

/// EFI_TIME, UEFI 2.10 §8.3.
#[repr(C)]
pub struct EfiTime {
    pub year: u16,
    pub month: u8,
    pub day: u8,
    pub hour: u8,
    pub minute: u8,
    pub second: u8,
    pub pad1: u8,
    pub nanosecond: u32,
    pub timezone: i16,
    pub daylight: u8,
    pub pad2: u8,
}

/// EFI_FILE_INFO, UEFI 2.10 §13.5.5, without the variable-length name.
#[repr(C)]
pub struct FileInfo {
    pub size: u64,
    pub file_size: u64,
    pub physical_size: u64,
    pub create_time: EfiTime,
    pub last_access_time: EfiTime,
    pub modification_time: EfiTime,
    pub attribute: u64,
}
