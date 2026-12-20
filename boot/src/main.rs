//! FerrumOS UEFI loader.
//!
//! The firmware starts this program as `\EFI\BOOT\BOOTX64.EFI` from the boot disk. Its job
//! is to turn a firmware-owned machine into one the kernel can own:
//!
//! 1. find the kernel image on the same disk it was loaded from,
//! 2. read it into memory and place its segments where the linker said they go,
//! 3. take the firmware's memory map and describe it in our own terms,
//! 4. leave boot services, after which nothing of the firmware will run again,
//! 5. jump to the kernel with a pointer to the handoff structure.
//!
//! Everything after step 4 is ours: the kernel gets the CPU in long mode with the
//! firmware's page tables still in place, and replaces them itself.

#![no_std]
#![no_main]

mod efi;

use core::ffi::c_void;
use core::ptr;
use ferrumos_common::boot_info::{
    kind_from_efi, BootInfo, MemoryRegion, BOOT_INFO_MAGIC, BOOT_INFO_VERSION,
};
use ferrumos_common::elf::Elf64;
use ferrumos_common::{print, println, serial};

use efi::{
    is_error, EfiHandle, EfiStatus, File, FileInfo, LoadedImage, MemoryDescriptor,
    SimpleFileSystem, SystemTable, ALLOCATE_ADDRESS, EFI_BUFFER_TOO_SMALL, EFI_FILE_MODE_READ,
    EFI_LOADER_DATA, EFI_SUCCESS, FILE_INFO_GUID, LOADED_IMAGE_GUID, SIMPLE_FILE_SYSTEM_GUID,
};

/// Where the kernel image sits on the boot disk.
const KERNEL_PATH: &str = "\\EFI\\BOOT\\KERNEL.ELF";
/// How many memory regions the handoff can describe. Real machines are far below this.
const MAX_REGIONS: usize = 512;
/// Port of QEMU's `isa-debug-exit` device, used to end a test run promptly.
const DEBUG_EXIT_PORT: u16 = 0xf4;

type Result<T> = core::result::Result<T, &'static str>;

/// The firmware's entry point.
///
/// # Safety
/// Called by the firmware with a valid system table and image handle, before boot services
/// are gone. Nothing else may call it.
#[no_mangle]
pub unsafe extern "efiapi" fn efi_main(
    image: EfiHandle,
    system_table: *mut SystemTable,
) -> EfiStatus {
    serial::init();
    println!("FerrumOS loader: UEFI entry reached");

    let boot_services = (*system_table).boot_services;
    match hand_off(image, boot_services) {
        Ok(()) => unreachable!("the kernel never returns"),
        Err(reason) => {
            println!("FerrumOS loader: failed: {}", reason);
            die(0x11)
        }
    }
}

/// Do everything, up to and including the jump into the kernel.
unsafe fn hand_off(image: EfiHandle, bs: *mut efi::BootServices) -> Result<()> {
    let bs = &mut *bs;

    // The firmware tells us which device we were loaded from; the kernel is on that device.
    let mut loaded_image: *mut c_void = ptr::null_mut();
    check((bs.handle_protocol)(
        image,
        &LOADED_IMAGE_GUID,
        &mut loaded_image,
    ))?;
    let loaded = &*(loaded_image as *const LoadedImage);

    let mut fs_ptr: *mut c_void = ptr::null_mut();
    check((bs.handle_protocol)(
        loaded.device_handle,
        &SIMPLE_FILE_SYSTEM_GUID,
        &mut fs_ptr,
    ))?;
    let fs = &mut *(fs_ptr as *mut SimpleFileSystem);
    let mut root: *mut File = ptr::null_mut();
    check((fs.open_volume)(fs, &mut root))?;

    // Read the kernel image into firmware-allocated memory.
    let mut path = [0u16; KERNEL_PATH.len() + 1];
    for (slot, byte) in path.iter_mut().zip(KERNEL_PATH.bytes()) {
        *slot = byte as u16;
    }
    let mut file: *mut File = ptr::null_mut();
    check(((*root).open)(
        root,
        &mut file,
        path.as_ptr(),
        EFI_FILE_MODE_READ,
        0,
    ))?;
    let image_size = file_size(bs, file)?;
    if image_size == 0 {
        return Err("the kernel image is empty");
    }
    let mut image_buffer: *mut c_void = ptr::null_mut();
    check((bs.allocate_pool)(
        EFI_LOADER_DATA,
        image_size as usize,
        &mut image_buffer,
    ))?;
    read_exact(file, image_buffer as *mut u8, image_size)?;
    ((*file).close)(file);
    println!(
        "FerrumOS loader: kernel image {} bytes read from the boot disk",
        image_size
    );

    // Place it exactly where it was linked, then jump there later.
    let bytes = core::slice::from_raw_parts(image_buffer as *const u8, image_size as usize);
    let elf = Elf64::parse(bytes).map_err(|_| "the kernel image is not an ELF64 executable")?;
    let (low, high) = elf
        .span()
        .map_err(|_| "the kernel image has no loadable segments")?;
    if low % 4096 != 0 {
        return Err("the kernel's lowest segment is not page aligned");
    }
    let pages = ((high - low) as usize).div_ceil(4096);
    let mut kernel_base = low;
    check((bs.allocate_pages)(
        ALLOCATE_ADDRESS,
        EFI_LOADER_DATA,
        pages,
        &mut kernel_base,
    ))?;
    if kernel_base != low {
        return Err("the firmware could not place the kernel at its link address");
    }
    ptr::write_bytes(kernel_base as *mut u8, 0, pages * 4096);
    for segment in elf.segments() {
        let segment = segment.map_err(|_| "the kernel image has a broken segment")?;
        let destination = (kernel_base + (segment.vaddr - low)) as *mut u8;
        ptr::copy_nonoverlapping(segment.data.as_ptr(), destination, segment.data.len());
    }
    let entry = elf.entry();
    println!(
        "FerrumOS loader: kernel placed at {:#x} ({} pages), entry {:#x}",
        kernel_base, pages, entry
    );

    // Take the memory map. The firmware may grow it between two calls, so ask once to size
    // the buffer and then keep a margin.
    let mut map_size = 0usize;
    let mut map_key = 0usize;
    let mut descriptor_size = 0usize;
    let mut descriptor_version = 0u32;
    let status = (bs.get_memory_map)(
        &mut map_size,
        ptr::null_mut(),
        &mut map_key,
        &mut descriptor_size,
        &mut descriptor_version,
    );
    if status != EFI_BUFFER_TOO_SMALL || descriptor_size == 0 {
        return Err("the firmware would not report a memory map");
    }
    map_size += 8 * descriptor_size;
    let mut map_buffer: *mut c_void = ptr::null_mut();
    check((bs.allocate_pool)(
        EFI_LOADER_DATA,
        map_size,
        &mut map_buffer,
    ))?;

    let mut regions: *mut c_void = ptr::null_mut();
    check((bs.allocate_pool)(
        EFI_LOADER_DATA,
        MAX_REGIONS * core::mem::size_of::<MemoryRegion>(),
        &mut regions,
    ))?;
    let mut boot_info: *mut c_void = ptr::null_mut();
    check((bs.allocate_pool)(
        EFI_LOADER_DATA,
        core::mem::size_of::<BootInfo>(),
        &mut boot_info,
    ))?;

    // Leaving boot services can fail if the firmware changed the memory map since the key
    // was issued. Fetching a fresh map and trying again is the documented way to handle it.
    let mut attempts = 0;
    let entries = loop {
        attempts += 1;
        if attempts > 8 {
            return Err("could not leave boot services");
        }
        let mut size = map_size;
        check((bs.get_memory_map)(
            &mut size,
            map_buffer as *mut MemoryDescriptor,
            &mut map_key,
            &mut descriptor_size,
            &mut descriptor_version,
        ))?;
        if (bs.exit_boot_services)(image, map_key) == EFI_SUCCESS {
            break size / descriptor_size;
        }
    };

    // No firmware from here on. Describe the map in the kernel's own vocabulary.
    let region_slice = core::slice::from_raw_parts_mut(regions as *mut MemoryRegion, MAX_REGIONS);
    let mut count = 0usize;
    for index in 0..entries.min(MAX_REGIONS) {
        let descriptor =
            &*((map_buffer as *const u8).add(index * descriptor_size) as *const MemoryDescriptor);
        let length = descriptor.number_of_pages * 4096;
        region_slice[count] = MemoryRegion {
            base: descriptor.physical_start,
            length,
            kind: kind_from_efi(descriptor.kind),
            reserved: 0,
        };
        count += 1;
    }
    if entries > MAX_REGIONS {
        return Err("the memory map has more regions than the handoff can describe");
    }

    let info = &mut *(boot_info as *mut BootInfo);
    info.magic = BOOT_INFO_MAGIC;
    info.version = BOOT_INFO_VERSION;
    info.reserved = 0;
    info.memory_map = regions as u64;
    info.memory_map_len = count as u64;
    info.kernel_base = kernel_base;
    info.kernel_size = (pages * 4096) as u64;
    info.self_address = boot_info as u64;

    // The firmware's map is not identical from boot to boot (region counts and boundaries
    // move), so the count is not printed: the boot log has to be the same every time.
    let _ = count;
    println!("FerrumOS loader: memory map described, leaving the firmware");
    jump_to_kernel(entry, boot_info as u64)
}

unsafe fn file_size(bs: &mut efi::BootServices, file: *mut File) -> Result<u64> {
    let mut info = [0u8; 512];
    let mut size = info.len();
    check(((*file).get_info)(
        file,
        &FILE_INFO_GUID,
        &mut size,
        info.as_mut_ptr(),
    ))?;
    let _ = bs;
    let file_info = &*(info.as_ptr() as *const FileInfo);
    Ok(file_info.file_size)
}

/// Read until `length` bytes have arrived. The firmware is allowed to return short reads,
/// so a single call is not enough.
unsafe fn read_exact(file: *mut File, buffer: *mut u8, length: u64) -> Result<()> {
    let mut done = 0u64;
    while done < length {
        let mut chunk = (length - done) as usize;
        check(((*file).read)(file, &mut chunk, buffer.add(done as usize)))?;
        if chunk == 0 {
            return Err("the kernel image ended early");
        }
        done += chunk as u64;
    }
    Ok(())
}

fn check(status: EfiStatus) -> Result<()> {
    if is_error(status) {
        Err("a firmware call failed")
    } else {
        Ok(())
    }
}

/// Hand the machine to the kernel: interrupts off, the handoff structure in the first
/// argument register, and a jump. The kernel is not a function that returns.
unsafe fn jump_to_kernel(entry: u64, boot_info: u64) -> ! {
    core::arch::asm!(
        "cli",
        "mov rdi, {info}",
        "jmp {entry}",
        info = in(reg) boot_info,
        entry = in(reg) entry,
        options(noreturn)
    );
}

/// End the machine. On the test machine that is a request to the emulator to exit; on real
/// hardware it is a halted processor with interrupts off.
fn die(code: u8) -> ! {
    unsafe {
        core::arch::asm!("out dx, al", in("dx") DEBUG_EXIT_PORT, in("al") code, options(nomem, nostack, preserves_flags));
        loop {
            core::arch::asm!("cli; hlt", options(nomem, nostack, preserves_flags));
        }
    }
}

#[panic_handler]
fn panic(info: &core::panic::PanicInfo) -> ! {
    print!("FerrumOS loader: panic: ");
    if let Some(message) = info.message().as_str() {
        println!("{}", message);
    } else {
        println!();
    }
    die(0x11)
}
