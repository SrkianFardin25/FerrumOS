//! A reader for 64-bit ELF files.
//!
//! The loader uses this to place the kernel image, and the kernel uses the same code to
//! place user programs, so there is one implementation of "what does this file say" and one
//! set of checks. Nothing here trusts the file: every field is read from bytes with bounds
//! checks, and a file that does not hold together is rejected before anything is written to
//! memory.
//!
//! Field offsets and meanings come from the System V gABI, book III, and the x86-64 psABI
//! supplement.

const ELF_MAGIC: [u8; 4] = [0x7f, b'E', b'L', b'F'];
const CLASS_64: u8 = 2;
const DATA_LITTLE_ENDIAN: u8 = 1;
const MACHINE_X86_64: u16 = 0x3e;
const TYPE_EXECUTABLE: u16 = 2;

const PT_LOAD: u32 = 1;
const PF_X: u32 = 1;
const PF_W: u32 = 2;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ElfError {
    TooSmall,
    BadMagic,
    NotElf64,
    NotLittleEndian,
    NotX86_64,
    NotExecutable,
    BadProgramHeaders,
    SegmentOutOfRange,
    NoLoadableSegments,
}

/// One PT_LOAD segment of an ELF file.
#[derive(Clone, Copy)]
pub struct Segment<'a> {
    /// Where the segment wants to live in memory.
    pub vaddr: u64,
    /// Bytes present in the file.
    pub data: &'a [u8],
    /// Bytes the segment occupies in memory; the tail beyond `data` must be zeroed.
    pub memsz: u64,
    pub executable: bool,
    pub writable: bool,
}

impl<'a> Segment<'a> {
    /// How many zero bytes follow the file contents in memory.
    pub fn zero_fill(&self) -> u64 {
        self.memsz.saturating_sub(self.data.len() as u64)
    }
}

/// A parsed ELF file.
pub struct Elf64<'a> {
    bytes: &'a [u8],
    entry: u64,
    phoff: u64,
    phnum: u16,
    phentsize: u16,
}

impl<'a> Elf64<'a> {
    pub fn parse(bytes: &'a [u8]) -> Result<Self, ElfError> {
        if bytes.len() < 64 {
            return Err(ElfError::TooSmall);
        }
        if bytes[0..4] != ELF_MAGIC {
            return Err(ElfError::BadMagic);
        }
        if bytes[4] != CLASS_64 {
            return Err(ElfError::NotElf64);
        }
        if bytes[5] != DATA_LITTLE_ENDIAN {
            return Err(ElfError::NotLittleEndian);
        }
        if read_u16(bytes, 18) != MACHINE_X86_64 {
            return Err(ElfError::NotX86_64);
        }
        if read_u16(bytes, 16) != TYPE_EXECUTABLE {
            return Err(ElfError::NotExecutable);
        }
        let entry = read_u64(bytes, 24);
        let phoff = read_u64(bytes, 32);
        let phentsize = read_u16(bytes, 54);
        let phnum = read_u16(bytes, 56);
        if phnum == 0 || phentsize < 56 {
            return Err(ElfError::BadProgramHeaders);
        }
        let table_end = phoff
            .checked_add(phnum as u64 * phentsize as u64)
            .ok_or(ElfError::BadProgramHeaders)?;
        if table_end > bytes.len() as u64 {
            return Err(ElfError::BadProgramHeaders);
        }
        Ok(Elf64 {
            bytes,
            entry,
            phoff,
            phnum,
            phentsize,
        })
    }

    /// The address execution starts at.
    pub fn entry(&self) -> u64 {
        self.entry
    }

    /// Walk the loadable segments, checking each against the file.
    pub fn segments(&self) -> impl Iterator<Item = Result<Segment<'a>, ElfError>> + '_ {
        (0..self.phnum)
            .map(move |index| {
                let base = (self.phoff + index as u64 * self.phentsize as u64) as usize;
                let header = &self.bytes[base..base + self.phentsize as usize];
                let kind = read_u32(header, 0);
                if kind != PT_LOAD {
                    return Ok(None);
                }
                let flags = read_u32(header, 4);
                let offset = read_u64(header, 8);
                let vaddr = read_u64(header, 16);
                let filesz = read_u64(header, 32);
                let memsz = read_u64(header, 40);
                if memsz < filesz {
                    return Err(ElfError::SegmentOutOfRange);
                }
                let end = offset
                    .checked_add(filesz)
                    .ok_or(ElfError::SegmentOutOfRange)?;
                if end > self.bytes.len() as u64 {
                    return Err(ElfError::SegmentOutOfRange);
                }
                let data = &self.bytes[offset as usize..end as usize];
                Ok(Some(Segment {
                    vaddr,
                    data,
                    memsz,
                    executable: flags & PF_X != 0,
                    writable: flags & PF_W != 0,
                }))
            })
            .filter_map(|item| match item {
                Ok(Some(segment)) => Some(Ok(segment)),
                Ok(None) => None,
                Err(error) => Some(Err(error)),
            })
    }

    /// Total memory the file asks for, from the lowest segment address to the highest end.
    pub fn span(&self) -> Result<(u64, u64), ElfError> {
        let mut low = u64::MAX;
        let mut high = 0u64;
        let mut found = false;
        for segment in self.segments() {
            let segment = segment?;
            found = true;
            low = low.min(segment.vaddr);
            high = high.max(segment.vaddr.saturating_add(segment.memsz));
        }
        if !found {
            return Err(ElfError::NoLoadableSegments);
        }
        Ok((low, high))
    }
}

fn read_u16(bytes: &[u8], offset: usize) -> u16 {
    u16::from_le_bytes([bytes[offset], bytes[offset + 1]])
}

fn read_u32(bytes: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes([
        bytes[offset],
        bytes[offset + 1],
        bytes[offset + 2],
        bytes[offset + 3],
    ])
}

fn read_u64(bytes: &[u8], offset: usize) -> u64 {
    let mut value = [0u8; 8];
    value.copy_from_slice(&bytes[offset..offset + 8]);
    u64::from_le_bytes(value)
}
