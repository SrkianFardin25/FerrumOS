//! Compressed-boot stage: what Linux does in boot/compressed/ is unpack
//! the kernel image and hand control to startup. FerrumOS is not
//! compressed yet, so this stage reports the image state honestly.
pub fn stage() -> &'static str {
    "compressed: image not compressed, passing through"
}
