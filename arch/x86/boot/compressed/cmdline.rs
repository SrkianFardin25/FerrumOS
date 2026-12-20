// SPDX-License-Identifier: GPL-2.0
//! Rust conversion of Linux 7.3.10 `arch/x86/boot/compressed/cmdline.c`.
//!
//! The C file sets up the `fs`-segment byte reader used by the shared
//! parser and then textually includes `arch/x86/boot/cmdline.c`, so this
//! conversion contains that parser too: `__cmdline_find_option` and
//! `__cmdline_find_option_bool`, plus the compressed-boot wrappers
//! `get_cmd_line_ptr`, `cmdline_find_option` and
//! `cmdline_find_option_bool`.
//!
//! Neighbouring files (`misc.h`, `bootparam.h`) are not converted yet, so
//! the boot-parameter fields arrive as values and memory reads arrive as
//! an injected `read` closure instead of raw pointer dereferences. The
//! state machines, constants, return values and quirks match the C
//! original. Two deliberate safety differences: the option is a byte
//! slice, so the parser never reads past its end the way the C code reads
//! the byte after the terminating NUL on a mismatch, and `bufsize` is the
//! buffer slice length, so a negative C `bufsize` cannot be expressed.

/// Segment base set by `set_fs`, mirroring the C `static unsigned long fs`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Fs {
    base: u64,
}

impl Fs {
    /// `set_fs(seg)`: `fs = seg << 4` ("shift it back").
    fn set_fs(&mut self, seg: u64) {
        self.base = seg << 4;
    }

    /// `rdfs8(addr)`: the byte at `fs + addr`, via the injected reader.
    fn rdfs8(&self, addr: u64, read: &impl Fn(u64) -> u8) -> u8 {
        read(self.base + addr)
    }
}

/// `myisspace(c)`: "close enough approximation" — anything at or below
/// the space character counts as whitespace.
fn myisspace(c: u8) -> bool {
    c <= b' '
}

/// Parser states of `__cmdline_find_option`.
#[derive(Clone, Copy, PartialEq, Eq)]
enum FindState {
    /// Start of word / after whitespace.
    WordStart,
    /// Comparing this word against the option.
    WordCmp,
    /// Miscompare, skip this word.
    WordSkip,
    /// Copying the argument to the buffer.
    BufCpy,
}

/// Parser states of `__cmdline_find_option_bool`.
#[derive(Clone, Copy, PartialEq, Eq)]
enum BoolState {
    /// Start of word / after whitespace (`st_wordstart`).
    Start,
    /// Comparing this word against the option (`st_wordcmp`).
    Cmp,
    /// Miscompare, skip this word (`st_wordskip`).
    Skip,
}

/// Find a non-boolean option, that is, "option=argument". In accordance
/// with standard Linux practice, if this option is repeated, this returns
/// the last instance on the command line.
///
/// Returns the length of the argument (regardless of if it was truncated
/// to fit in the buffer), or -1 on not found. A zero `cmdline_ptr`
/// (no command line) also returns -1. When `buffer` is non-empty it is
/// always NUL-terminated, even when the option is not found.
///
/// `read` stands in for the C `rdfs8` dereference: it returns the byte at
/// the given physical address.
pub fn __cmdline_find_option(
    cmdline_ptr: u64,
    option: &[u8],
    buffer: &mut [u8],
    read: impl Fn(u64) -> u8,
) -> i32 {
    let mut fs = Fs::default();
    let mut len: i32 = -1;
    // Index into `option`; `option.len()` plays the role of `*opptr == 0`.
    let mut opptr: usize = 0;
    // Bytes written to `buffer` so far for the current match.
    let mut bufwritten: usize = 0;
    let mut state = FindState::WordStart;

    if cmdline_ptr == 0 {
        return -1; // No command line
    }

    let mut cptr: u64 = cmdline_ptr & 0xf;
    fs.set_fs(cmdline_ptr >> 4);

    while cptr < 0x10000 {
        let c = fs.rdfs8(cptr, &read);
        cptr += 1;
        if c == 0 {
            break;
        }
        match state {
            FindState::WordStart => {
                if myisspace(c) {
                    continue;
                }
                // else fall through to comparing this word
                state = FindState::WordCmp;
                opptr = 0;
                // fallthrough
                if c == b'=' && opptr == option.len() {
                    len = 0;
                    bufwritten = 0;
                    state = FindState::BufCpy;
                } else if myisspace(c) {
                    state = FindState::WordStart;
                } else if opptr >= option.len() || c != option[opptr] {
                    // C: `c != *opptr++` — the increment past the
                    // terminating NUL is unobservable, since the parser
                    // leaves WordCmp here and resets `opptr` per word.
                    state = FindState::WordSkip;
                } else {
                    opptr += 1;
                }
            }
            FindState::WordCmp => {
                if c == b'=' && opptr == option.len() {
                    len = 0;
                    bufwritten = 0;
                    state = FindState::BufCpy;
                } else if myisspace(c) {
                    state = FindState::WordStart;
                } else if opptr >= option.len() || c != option[opptr] {
                    state = FindState::WordSkip;
                } else {
                    opptr += 1;
                }
            }
            FindState::WordSkip => {
                if myisspace(c) {
                    state = FindState::WordStart;
                }
            }
            FindState::BufCpy => {
                if myisspace(c) {
                    state = FindState::WordStart;
                } else {
                    // C: `if (len < bufsize - 1) *bufptr++ = c;`
                    if len >= 0 && (len as usize) + 1 < buffer.len() {
                        buffer[bufwritten] = c;
                        bufwritten += 1;
                    }
                    len += 1;
                }
            }
        }
    }

    if !buffer.is_empty() {
        buffer[bufwritten] = 0;
    }

    len
}

/// Find a boolean option (like quiet, noapic, nosmp...).
///
/// Returns the position of that option (starts counting with 1) or 0 on
/// not found. A zero `cmdline_ptr` (no command line) returns -1.
///
/// `read` stands in for the C `rdfs8` dereference: it returns the byte at
/// the given physical address.
pub fn __cmdline_find_option_bool(
    cmdline_ptr: u64,
    option: &[u8],
    read: impl Fn(u64) -> u8,
) -> i32 {
    let mut fs = Fs::default();
    let mut pos: i32 = 0;
    let mut wstart: i32 = 0;
    // Index into `option`; `option.len()` plays the role of `*opptr == 0`.
    let mut opptr: usize = 0;
    let mut state = BoolState::Start;

    if cmdline_ptr == 0 {
        return -1; // No command line
    }

    let mut cptr: u64 = cmdline_ptr & 0xf;
    fs.set_fs(cmdline_ptr >> 4);

    while cptr < 0x10000 {
        let c = fs.rdfs8(cptr, &read);
        cptr += 1;
        pos += 1;

        match state {
            BoolState::Start => {
                if c == 0 {
                    return 0;
                } else if myisspace(c) {
                    continue;
                }
                state = BoolState::Cmp;
                opptr = 0;
                wstart = pos;
                // fallthrough
                if opptr == option.len() {
                    if c == 0 || myisspace(c) {
                        return wstart;
                    }
                    state = BoolState::Skip;
                } else if c == 0 {
                    return 0;
                } else if c != option[opptr] {
                    state = BoolState::Skip;
                } else {
                    opptr += 1;
                }
            }
            BoolState::Cmp => {
                if opptr == option.len() {
                    if c == 0 || myisspace(c) {
                        return wstart;
                    }
                    state = BoolState::Skip;
                } else if c == 0 {
                    return 0;
                } else if c != option[opptr] {
                    state = BoolState::Skip;
                } else {
                    opptr += 1;
                }
            }
            BoolState::Skip => {
                if c == 0 {
                    return 0;
                } else if myisspace(c) {
                    state = BoolState::Start;
                }
            }
        }
    }

    0 // Buffer overrun
}

/// `get_cmd_line_ptr()`: combine the low 32 bits from
/// `boot_params.hdr.cmd_line_ptr` with the high 32 bits from
/// `boot_params.ext_cmd_line_ptr`. The fields arrive as values because
/// `bootparam.h` is not converted yet.
pub fn get_cmd_line_ptr(cmd_line_ptr: u32, ext_cmd_line_ptr: u32) -> u64 {
    u64::from(cmd_line_ptr) | (u64::from(ext_cmd_line_ptr) << 32)
}

/// `cmdline_find_option()`: search the boot command line for
/// "option=argument". See [`__cmdline_find_option`] for the return value.
pub fn cmdline_find_option(
    cmd_line_ptr: u32,
    ext_cmd_line_ptr: u32,
    option: &[u8],
    buffer: &mut [u8],
    read: impl Fn(u64) -> u8,
) -> i32 {
    __cmdline_find_option(
        get_cmd_line_ptr(cmd_line_ptr, ext_cmd_line_ptr),
        option,
        buffer,
        read,
    )
}

/// `cmdline_find_option_bool()`: search the boot command line for a
/// boolean option. See [`__cmdline_find_option_bool`] for the return
/// value.
pub fn cmdline_find_option_bool(
    cmd_line_ptr: u32,
    ext_cmd_line_ptr: u32,
    option: &[u8],
    read: impl Fn(u64) -> u8,
) -> i32 {
    __cmdline_find_option_bool(
        get_cmd_line_ptr(cmd_line_ptr, ext_cmd_line_ptr),
        option,
        read,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Reader over a command line placed at `base` in fake memory.
    fn reader<'a>(base: u64, cmdline: &'a [u8]) -> impl Fn(u64) -> u8 + 'a {
        move |addr| {
            if addr >= base && (addr - base) < cmdline.len() as u64 {
                cmdline[(addr - base) as usize]
            } else {
                0
            }
        }
    }

    fn find(cmdline: &[u8], option: &[u8], bufsize: usize) -> (i32, Vec<u8>) {
        let mut buffer = vec![0xAA; bufsize];
        let len = __cmdline_find_option(0x1000, option, &mut buffer, reader(0x1000, cmdline));
        (len, buffer)
    }

    fn find_bool(cmdline: &[u8], option: &[u8]) -> i32 {
        __cmdline_find_option_bool(0x1000, option, reader(0x1000, cmdline))
    }

    #[test]
    fn no_command_line_returns_minus_one() {
        let mut buffer = [0xAA; 8];
        assert_eq!(__cmdline_find_option(0, b"opt", &mut buffer, |_| 0), -1);
        // Buffer untouched on the early return, as in C.
        assert_eq!(buffer, [0xAA; 8]);
        assert_eq!(__cmdline_find_option_bool(0, b"quiet", |_| 0), -1);
    }

    #[test]
    fn finds_simple_option() {
        let (len, buffer) = find(b"quiet root=/dev/sda1 ro\0", b"root", 32);
        assert_eq!(len, 9);
        assert_eq!(&buffer[..10], b"/dev/sda1\0");
    }

    #[test]
    fn last_instance_wins() {
        let (len, buffer) = find(b"opt=first opt=second\0", b"opt", 32);
        assert_eq!(len, 6);
        assert_eq!(&buffer[..7], b"second\0");
    }

    #[test]
    fn not_found_writes_nul_and_returns_minus_one() {
        let (len, buffer) = find(b"quiet ro\0", b"root", 8);
        assert_eq!(len, -1);
        assert_eq!(buffer[0], 0);
    }

    #[test]
    fn prefix_and_suffix_do_not_match() {
        assert_eq!(find(b"rootx=/dev/sda\0", b"root", 32).0, -1);
        assert_eq!(find(b"roo=/dev/sda\0", b"root", 32).0, -1);
        // Option without '=' is not a non-boolean match.
        assert_eq!(find(b"root /dev/sda\0", b"root", 32).0, -1);
    }

    #[test]
    fn empty_argument_returns_zero() {
        let (len, buffer) = find(b"opt= quiet\0", b"opt", 8);
        assert_eq!(len, 0);
        assert_eq!(buffer[0], 0);
        let (len, _) = find(b"opt=\0", b"opt", 8);
        assert_eq!(len, 0);
    }

    #[test]
    fn truncation_reports_full_length() {
        let (len, buffer) = find(b"opt=abcdefghij\0", b"opt", 5);
        assert_eq!(len, 10);
        assert_eq!(&buffer, b"abcd\0");
        // bufsize 1: only the terminating NUL fits.
        let (len, buffer) = find(b"opt=abc\0", b"opt", 1);
        assert_eq!(len, 3);
        assert_eq!(&buffer, b"\0");
        // bufsize 0: nothing written, length still reported.
        let (len, buffer) = find(b"opt=abc\0", b"opt", 0);
        assert_eq!(len, 3);
        assert!(buffer.is_empty());
    }

    #[test]
    fn argument_may_contain_equals() {
        let (len, buffer) = find(b"opt=a=b=c\0", b"opt", 16);
        assert_eq!(len, 5);
        assert_eq!(&buffer[..6], b"a=b=c\0");
    }

    #[test]
    fn all_bytes_at_or_below_space_are_whitespace() {
        let (len, buffer) = find(b"\t\n\x01opt=val\x1fquiet\0", b"opt", 16);
        assert_eq!(len, 3);
        assert_eq!(&buffer[..4], b"val\0");
        assert_eq!(find_bool(b"a\tquiet\nro\0", b"quiet"), 3);
    }

    #[test]
    fn empty_option_matches_word_starting_with_equals() {
        let (len, buffer) = find(b"quiet =val\0", b"", 16);
        assert_eq!(len, 3);
        assert_eq!(&buffer[..4], b"val\0");
        assert_eq!(find_bool(b"quiet ro\0", b""), 0);
    }

    #[test]
    fn bool_position_counts_from_one() {
        assert_eq!(find_bool(b"quiet ro\0", b"quiet"), 1);
        assert_eq!(find_bool(b"ro quiet\0", b"quiet"), 4);
        assert_eq!(find_bool(b"  quiet\0", b"quiet"), 3);
        assert_eq!(find_bool(b"ro\0", b"quiet"), 0);
        // At the very end, terminated by NUL.
        assert_eq!(find_bool(b"ro quiet\0", b"quiet"), 4);
    }

    #[test]
    fn bool_does_not_match_assignment_or_prefix() {
        assert_eq!(find_bool(b"quiet=1\0", b"quiet"), 0);
        assert_eq!(find_bool(b"quietly\0", b"quiet"), 0);
        assert_eq!(find_bool(b"quie\0", b"quiet"), 0);
        // The mem_encrypt=on style used by misc.c does match as a word.
        assert_eq!(find_bool(b"mem_encrypt=on\0", b"mem_encrypt=on"), 1);
    }

    #[test]
    fn unaligned_pointer_reads_from_pointer() {
        // cmdline_ptr & 0xf is the starting offset, set_fs shifts back.
        let cmdline = b"opt=val\0";
        let mut buffer = [0u8; 16];
        let len = __cmdline_find_option(0x1003, b"opt", &mut buffer, reader(0x1003, cmdline));
        assert_eq!(len, 3);
        assert_eq!(&buffer[..4], b"val\0");
        assert_eq!(
            __cmdline_find_option_bool(0x1003, b"opt=val", reader(0x1003, cmdline)),
            1
        );
    }

    #[test]
    fn scan_is_capped_at_64k() {
        // Endless non-NUL memory: both parsers stop at cptr == 0x10000.
        let mut buffer = [0xAA; 8];
        assert_eq!(__cmdline_find_option(0x1000, b"opt", &mut buffer, |_| b'a'), -1);
        assert_eq!(buffer[0], 0);
        assert_eq!(__cmdline_find_option_bool(0x1000, b"quiet", |_| b'a'), 0);
    }

    #[test]
    fn get_cmd_line_ptr_combines_halves() {
        assert_eq!(get_cmd_line_ptr(0x1234_5678, 0), 0x1234_5678);
        assert_eq!(
            get_cmd_line_ptr(0x1234_5678, 0x9abc_def0),
            0x9abc_def0_1234_5678
        );
        assert_eq!(get_cmd_line_ptr(0, 0), 0);
    }

    #[test]
    fn wrappers_use_boot_param_pointer() {
        let cmdline = b"nokaslr opt=val\0";
        let mut buffer = [0u8; 16];
        let len = cmdline_find_option(0x1000, 0, b"opt", &mut buffer, reader(0x1000, cmdline));
        assert_eq!(len, 3);
        assert_eq!(&buffer[..4], b"val\0");
        assert_eq!(
            cmdline_find_option_bool(0x1000, 0, b"nokaslr", reader(0x1000, cmdline)),
            1
        );
        // Zero pointer in boot params: no command line.
        assert_eq!(
            cmdline_find_option_bool(0, 0, b"nokaslr", reader(0x1000, cmdline)),
            -1
        );
    }
}
