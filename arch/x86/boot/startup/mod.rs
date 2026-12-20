//! Startup stage: what Linux does in boot/startup/ is set up the CPU
//! (GDT/IDT, paging) before the kernel proper. FerrumOS still runs on
//! UEFI services here; own CPU setup comes with arch/x86/kernel/.
pub fn stage() -> &'static str {
    "startup: running on UEFI services, own CPU setup next folder"
}
