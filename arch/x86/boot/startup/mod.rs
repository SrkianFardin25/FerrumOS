//! Startup stage: what Linux does in boot/startup/ is set up the CPU
//! (GDT/IDT, paging) before the kernel proper. FerrumOS hands over to
//! arch/x86/kernel/ for its own CPU setup right after this stage.
pub fn stage() -> &'static str {
    "startup: handing over to arch/x86/kernel/ for own CPU setup"
}
