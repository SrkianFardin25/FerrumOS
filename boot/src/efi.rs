//! The slice of the UEFI interfaces this loader uses, defined here from the published
//! UEFI 2.10 specification: the system table, its text-output protocol, and the
//! status codes. Only the leading fields of each structure are declared, in the order
//! the specification fixes them, because that is what makes the offsets correct.

#![allow(non_snake_case, dead_code)]

use core::ffi::c_void;

pub type EfiHandle = *mut c_void;
pub type EfiStatus = usize;

pub const EFI_SUCCESS: EfiStatus = 0;

/// EFI_TABLE_HEADER, UEFI 2.10 §4.2.
#[repr(C)]
pub struct TableHeader {
    pub signature: u64,
    pub revision: u32,
    pub header_size: u32,
    pub crc32: u32,
    pub reserved: u32,
}

/// EFI_SIMPLE_TEXT_OUTPUT_PROTOCOL, UEFI 2.10 §12.4. The function pointers are in the
/// specification's order; the ones this loader never calls are declared as plain words
/// so that `output_string` lands at the right offset.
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

impl SimpleTextOutput {
    /// Print an ASCII string. UEFI takes UTF-16; the loader only prints ASCII, so the
    /// conversion is a widening of each byte.
    pub fn print(&mut self, text: &str) {
        let mut buf = [0u16; 256];
        let mut i = 0;
        for b in text.bytes() {
            if i + 1 == buf.len() {
                break;
            }
            if b == b'\n' {
                buf[i] = b'\r' as u16;
                i += 1;
            }
            buf[i] = b as u16;
            i += 1;
        }
        buf[i] = 0;
        (self.output_string)(self, buf.as_ptr());
    }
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
    pub boot_services: *mut c_void,
}
