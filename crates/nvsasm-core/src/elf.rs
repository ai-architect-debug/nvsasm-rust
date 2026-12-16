//! Checked, lossless ELF64 CUDA views; this module does not interpret GPU instructions.
use std::ops::Range;

const ELF_HEADER_SIZE: usize = 64;
const PROGRAM_HEADER_SIZE: u16 = 56;
const SECTION_HEADER_SIZE: u16 = 64;
const SHT_NOBITS: u32 = 8;

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum ElfError {
    #[error("invalid ELF header: {0}")]
    InvalidHeader(&'static str),
    #[error("unsupported ELF feature: {0}")]
    Unsupported(&'static str),
    #[error("{region} range (offset {offset:#x}, size {size:#x}) exceeds the input or overflows")]
    InvalidRange {
        region: &'static str,
        offset: u64,
        size: u64,
    },
    #[error("invalid {table} table: {reason}")]
    InvalidTable {
        table: &'static str,
        reason: &'static str,
    },
    #[error("section index {0} is out of bounds")]
    SectionIndex(usize),
    #[error("invalid section {index}: {reason}")]
    InvalidSection { index: usize, reason: &'static str },
    #[error("invalid name for section {index}: {reason}")]
    InvalidName { index: usize, reason: &'static str },
    #[error("invalid program header {index}: {reason}")]
    InvalidProgram { index: usize, reason: &'static str },
    #[error("overlapping file ownership: {first} and {second}")]
    Overlap { first: String, second: String },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ElfHeader {
    pub os_abi: u8,
    pub abi_version: u8,
    pub flags: u32,
    pub elf_type: u16,
    pub version: u32,
    pub entry: u64,
    pub ph_offset: u64,
    pub sh_offset: u64,
    pub header_size: u16,
    pub ph_entry_size: u16,
    pub ph_count: u16,
    pub sh_entry_size: u16,
    pub sh_count: u16,
    pub sh_names_index: u16,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SectionHeader {
    pub index: usize,
    pub name_offset: u32,
    pub kind: u32,
    pub flags: u64,
    pub address: u64,
    pub offset: u64,
    pub size: u64,
    pub link: u32,
    pub info: u32,
    pub alignment: u64,
    pub entry_size: u64,
}

impl SectionHeader {
    pub fn is_executable(&self) -> bool {
        self.flags & 4 != 0
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProgramHeader {
    pub index: usize,
    pub kind: u32,
    pub flags: u32,
    pub offset: u64,
    pub virtual_address: u64,
    pub physical_address: u64,
    pub file_size: u64,
    pub memory_size: u64,
    pub alignment: u64,
}

#[derive(Debug)]
enum Owner {
    Header,
    ProgramHeaders,
    SectionHeaders,
    Section(usize),
    SharedDataSections(Vec<usize>),
    Gap,
    Trailer,
}

impl Owner {
    fn label(&self) -> String {
        match self {
            Self::Header => "ELF header".into(),
            Self::ProgramHeaders => "program header table".into(),
            Self::SectionHeaders => "section header table".into(),
            Self::Section(index) => format!("section[{index}]"),
            Self::SharedDataSections(indices) => format!("shared data sections{indices:?}"),
            Self::Gap => "gap".into(),
            Self::Trailer => "trailer".into(),
        }
    }
}

#[derive(Debug)]
struct Span {
    range: Range<usize>,
    owner: Owner,
}

/// The original file is authoritative, including unknown fields, gaps and trailer bytes.
/// Parsed headers and ranges are indexed views, never a reconstructed representation.
#[derive(Debug)]
pub struct Cubin<'a> {
    bytes: &'a [u8],
    header: ElfHeader,
    sections: Vec<SectionHeader>,
    segments: Vec<ProgramHeader>,
    names: Vec<Range<usize>>,
    payloads: Vec<Option<Range<usize>>>,
    layout: Vec<Span>,
}

impl<'a> Cubin<'a> {
    pub fn parse(bytes: &'a [u8]) -> Result<Self, ElfError> {
        checked_range(bytes.len(), 0, ELF_HEADER_SIZE as u64, "ELF header")?;
        if &bytes[..4] != b"\x7fELF" {
            return Err(ElfError::InvalidHeader("bad magic"));
        }
        if bytes[4] != 2 || bytes[5] != 1 {
            return Err(ElfError::Unsupported(
                "only little-endian ELF64 is supported",
            ));
        }
        if bytes[6] != 1 {
            return Err(ElfError::InvalidHeader("EI_VERSION must be 1"));
        }
        if u16_at(bytes, 18) != 190 {
            return Err(ElfError::InvalidHeader("e_machine must be EM_CUDA (190)"));
        }
        let header = ElfHeader {
            os_abi: bytes[7],
            abi_version: bytes[8],
            elf_type: u16_at(bytes, 16),
            version: u32_at(bytes, 20),
            entry: u64_at(bytes, 24),
            ph_offset: u64_at(bytes, 32),
            sh_offset: u64_at(bytes, 40),
            flags: u32_at(bytes, 48),
            header_size: u16_at(bytes, 52),
            ph_entry_size: u16_at(bytes, 54),
            ph_count: u16_at(bytes, 56),
            sh_entry_size: u16_at(bytes, 58),
            sh_count: u16_at(bytes, 60),
            sh_names_index: u16_at(bytes, 62),
        };
        // Unlike EI_VERSION, CUDA's e_version is toolkit-specific (e.g. 111).
        if !matches!(header.elf_type, 1 | 2) {
            return Err(ElfError::Unsupported(
                "only ET_REL and ET_EXEC are supported",
            ));
        }
        if header.header_size != ELF_HEADER_SIZE as u16 {
            return Err(ElfError::InvalidHeader("e_ehsize must be 64"));
        }
        if header.ph_count == 0xffff
            || header.sh_count >= 0xff00
            || header.sh_names_index >= 0xff00
            || (header.sh_count == 0 && header.sh_offset != 0)
        {
            return Err(ElfError::Unsupported("extended or reserved ELF numbering"));
        }
        let ph_range = table_range(
            bytes.len(),
            header.ph_offset,
            header.ph_count,
            header.ph_entry_size,
            PROGRAM_HEADER_SIZE,
            "program header",
        )?;
        let sh_range = table_range(
            bytes.len(),
            header.sh_offset,
            header.sh_count,
            header.sh_entry_size,
            SECTION_HEADER_SIZE,
            "section header",
        )?;
        if header.sh_names_index != 0 && header.sh_names_index >= header.sh_count {
            return Err(ElfError::InvalidHeader(
                "section-name table index is out of bounds",
            ));
        }
        let sections: Vec<_> = bytes[sh_range.clone()]
            .chunks_exact(64)
            .enumerate()
            .map(|(index, b)| SectionHeader {
                index,
                name_offset: u32_at(b, 0),
                kind: u32_at(b, 4),
                flags: u64_at(b, 8),
                address: u64_at(b, 16),
                offset: u64_at(b, 24),
                size: u64_at(b, 32),
                link: u32_at(b, 40),
                info: u32_at(b, 44),
                alignment: u64_at(b, 48),
                entry_size: u64_at(b, 56),
            })
            .collect();
        if let Some(first) = sections.first() {
            if first.kind != 0 || first.size != 0 {
                return Err(ElfError::InvalidSection {
                    index: 0,
                    reason: "section zero must be an empty SHT_NULL section",
                });
            }
        }
        let segments: Vec<_> = bytes[ph_range.clone()]
            .chunks_exact(56)
            .enumerate()
            .map(|(index, b)| ProgramHeader {
                index,
                kind: u32_at(b, 0),
                flags: u32_at(b, 4),
                offset: u64_at(b, 8),
                virtual_address: u64_at(b, 16),
                physical_address: u64_at(b, 24),
                file_size: u64_at(b, 32),
                memory_size: u64_at(b, 40),
                alignment: u64_at(b, 48),
            })
            .collect();
        for segment in &segments {
            checked_range(
                bytes.len(),
                segment.offset,
                segment.file_size,
                "segment payload",
            )?;
            if segment.kind == 1 && segment.file_size > segment.memory_size {
                return Err(ElfError::InvalidProgram {
                    index: segment.index,
                    reason: "PT_LOAD file size exceeds memory size",
                });
            }
        }
        let mut payloads = Vec::with_capacity(sections.len());
        let mut occupied = vec![Span {
            range: 0..ELF_HEADER_SIZE,
            owner: Owner::Header,
        }];
        if !ph_range.is_empty() {
            occupied.push(Span {
                range: ph_range,
                owner: Owner::ProgramHeaders,
            });
        }
        if !sh_range.is_empty() {
            occupied.push(Span {
                range: sh_range,
                owner: Owner::SectionHeaders,
            });
        }
        for section in &sections {
            // NOBITS has a logical size, not a file range; even its offset can exceed EOF.
            let range = if section.kind == SHT_NOBITS {
                None
            } else {
                Some(checked_range(
                    bytes.len(),
                    section.offset,
                    section.size,
                    "section payload",
                )?)
            };
            if let Some(r) = &range {
                if !r.is_empty() {
                    occupied.push(Span {
                        range: r.clone(),
                        owner: Owner::Section(section.index),
                    });
                }
            }
            payloads.push(range);
        }
        let names = name_ranges(bytes, &header, &sections, &payloads)?;
        // Segments are views, not file owners. CUDA ABI 8 also exposes the same
        // constant payload through .nv.constant3 and .nv.merc.nv.constant.user.
        // Coalesce only exact aliases of non-executable section data. Partial
        // overlap, executable aliases, and header/table overlap remain errors.
        occupied.sort_by_key(|span| (span.range.start, span.range.end));
        let mut layout: Vec<Span> = Vec::with_capacity(occupied.len() * 2 + 1);
        let mut cursor = 0;
        for span in occupied {
            if span.range.start < cursor {
                if let Some(previous) = layout.last_mut() {
                    if previous.range == span.range {
                        if let Owner::Section(index) = &span.owner {
                            if !sections[*index].is_executable() {
                                match &mut previous.owner {
                                    Owner::Section(first) if !sections[*first].is_executable() => {
                                        previous.owner =
                                            Owner::SharedDataSections(vec![*first, *index]);
                                        continue;
                                    }
                                    Owner::SharedDataSections(indices) => {
                                        indices.push(*index);
                                        continue;
                                    }
                                    _ => {}
                                }
                            }
                        }
                    }
                }
                return Err(ElfError::Overlap {
                    first: layout.last().map(|s| s.owner.label()).unwrap_or_default(),
                    second: span.owner.label(),
                });
            }
            if cursor < span.range.start {
                layout.push(Span {
                    range: cursor..span.range.start,
                    owner: Owner::Gap,
                });
            }
            cursor = span.range.end;
            layout.push(span);
        }
        if cursor < bytes.len() {
            layout.push(Span {
                range: cursor..bytes.len(),
                owner: Owner::Trailer,
            });
        }
        Ok(Self {
            bytes,
            header,
            sections,
            segments,
            names,
            payloads,
            layout,
        })
    }

    pub fn bytes(&self) -> &[u8] {
        self.bytes
    }
    pub fn header(&self) -> &ElfHeader {
        &self.header
    }
    pub fn sections(&self) -> &[SectionHeader] {
        &self.sections
    }
    pub fn segments(&self) -> &[ProgramHeader] {
        &self.segments
    }

    pub fn section_name(&self, index: usize) -> Result<&[u8], ElfError> {
        let range = self.names.get(index).ok_or(ElfError::SectionIndex(index))?;
        Ok(&self.bytes[range.clone()])
    }

    pub fn section_data(&self, index: usize) -> Result<Option<&[u8]>, ElfError> {
        let range = self
            .payloads
            .get(index)
            .ok_or(ElfError::SectionIndex(index))?;
        Ok(range.as_ref().map(|r| &self.bytes[r.clone()]))
    }

    pub fn region_at(&self, offset: usize) -> String {
        if offset >= self.bytes.len() {
            return format!(
                "outside file (offset {offset:#x}, length {:#x})",
                self.bytes.len()
            );
        }
        let span = &self.layout[self.layout.partition_point(|s| s.range.end <= offset)];
        let label = match &span.owner {
            Owner::Section(index) => format!(
                "section[{index}] b\"{}\"",
                self.bytes[self.names[*index].clone()].escape_ascii()
            ),
            _ => span.owner.label(),
        };
        format!("{label} +{:#x}", offset - span.range.start)
    }
}

fn checked_range(
    len: usize,
    offset: u64,
    size: u64,
    region: &'static str,
) -> Result<Range<usize>, ElfError> {
    let invalid = || ElfError::InvalidRange {
        region,
        offset,
        size,
    };
    let end = offset.checked_add(size).ok_or_else(invalid)?;
    let start = usize::try_from(offset).map_err(|_| invalid())?;
    let end = usize::try_from(end).map_err(|_| invalid())?;
    if end > len {
        return Err(invalid());
    }
    Ok(start..end)
}

fn table_range(
    len: usize,
    offset: u64,
    count: u16,
    stride: u16,
    expected: u16,
    table: &'static str,
) -> Result<Range<usize>, ElfError> {
    let invalid = |reason| ElfError::InvalidTable { table, reason };
    if count == 0 {
        if offset != 0 || (stride != 0 && stride != expected) {
            return Err(invalid(
                "absent table must have zero offset and zero or standard entry size",
            ));
        }
        return Ok(0..0);
    }
    if offset == 0 || stride != expected {
        return Err(invalid(
            "nonempty table needs a nonzero offset and standard entry size",
        ));
    }
    let size = u64::from(count)
        .checked_mul(u64::from(stride))
        .ok_or_else(|| invalid("table size overflow"))?;
    checked_range(len, offset, size, table)
}

fn name_ranges(
    bytes: &[u8],
    header: &ElfHeader,
    sections: &[SectionHeader],
    payloads: &[Option<Range<usize>>],
) -> Result<Vec<Range<usize>>, ElfError> {
    let table = if header.sh_names_index == 0 {
        None
    } else {
        let index = usize::from(header.sh_names_index);
        if sections[index].kind != 3 {
            return Err(ElfError::InvalidSection {
                index,
                reason: "section-name table must be SHT_STRTAB",
            });
        }
        let range = payloads[index].as_ref().ok_or(ElfError::InvalidSection {
            index,
            reason: "section-name table must have file data",
        })?;
        if bytes[range.clone()].first() != Some(&0) {
            return Err(ElfError::InvalidSection {
                index,
                reason: "string table must start with NUL",
            });
        }
        Some(range)
    };
    sections
        .iter()
        .map(|section| {
            let invalid = |reason| ElfError::InvalidName {
                index: section.index,
                reason,
            };
            let Some(table) = table else {
                return if section.name_offset == 0 {
                    Ok(0..0)
                } else {
                    Err(invalid("nonzero name offset without a section-name table"))
                };
            };
            let offset = usize::try_from(section.name_offset)
                .map_err(|_| invalid("name offset overflow"))?;
            let tail = bytes[table.clone()]
                .get(offset..)
                .ok_or_else(|| invalid("offset outside string table"))?;
            let length = tail
                .iter()
                .position(|&b| b == 0)
                .ok_or_else(|| invalid("name is not NUL-terminated"))?;
            let start = table.start + offset; // Both additions are bounded by the validated table range.
            Ok(start..start + length)
        })
        .collect()
}

// Callers only use these after validating the complete fixed-size record.
fn u16_at(b: &[u8], p: usize) -> u16 {
    u16::from_le_bytes([b[p], b[p + 1]])
}
fn u32_at(b: &[u8], p: usize) -> u32 {
    u32::from_le_bytes([b[p], b[p + 1], b[p + 2], b[p + 3]])
}
fn u64_at(b: &[u8], p: usize) -> u64 {
    u64::from_le_bytes([
        b[p],
        b[p + 1],
        b[p + 2],
        b[p + 3],
        b[p + 4],
        b[p + 5],
        b[p + 6],
        b[p + 7],
    ])
}

#[cfg(test)]
mod tests {
    use super::*;

    const SH: usize = 192;
    const STRINGS: usize = 152;
    const NAMES: &[u8] = b"\0.text\0.bss\0.shstrtab\0";
    fn put16(b: &mut [u8], p: usize, v: u16) {
        b[p..p + 2].copy_from_slice(&v.to_le_bytes());
    }
    fn put32(b: &mut [u8], p: usize, v: u32) {
        b[p..p + 4].copy_from_slice(&v.to_le_bytes());
    }
    fn put64(b: &mut [u8], p: usize, v: u64) {
        b[p..p + 8].copy_from_slice(&v.to_le_bytes());
    }

    fn fixture() -> Vec<u8> {
        let mut b = vec![0xa5; SH + 5 * 64 + 7];
        b[..120].fill(0);
        b[SH..SH + 5 * 64].fill(0);
        b[..7].copy_from_slice(b"\x7fELF\x02\x01\x01");
        b[7] = 0x33;
        b[9] = 0x9c; // Unknown ident data must survive unchanged.
        put16(&mut b, 16, 2);
        put16(&mut b, 18, 190);
        put32(&mut b, 20, 111);
        put64(&mut b, 24, 0x1234);
        put64(&mut b, 32, 64);
        put64(&mut b, 40, SH as u64);
        put32(&mut b, 48, 0xdead005a);
        for (p, value) in [(52, 64), (54, 56), (56, 1), (58, 64), (60, 5), (62, 4)] {
            put16(&mut b, p, value);
        }
        put32(&mut b, 64, 1);
        put32(&mut b, 68, 5);
        for (p, value) in [
            (72, 128),
            (80, 0x1000),
            (88, 0x2000),
            (96, 46),
            (104, 0x1000),
            (112, 8),
        ] {
            put64(&mut b, p, value);
        }
        for (i, name, kind, flags, offset, size) in [
            (1, 1, 1, 6, 128, 8),
            (2, 1, 1, 6, 144, 4),
            (3, 7, 8, 3, 0x10000, 0x1000),
            (4, 12, 3, 0, STRINGS as u64, NAMES.len() as u64),
        ] {
            let p = SH + i * 64;
            put32(&mut b, p, name);
            put32(&mut b, p + 4, kind);
            put64(&mut b, p + 8, flags);
            put64(&mut b, p + 24, offset);
            put64(&mut b, p + 32, size);
            put64(&mut b, p + 48, 1);
        }
        b[128..136].copy_from_slice(b"CODE1234");
        b[144..148].copy_from_slice(b"MORE");
        b[STRINGS..STRINGS + NAMES.len()].copy_from_slice(NAMES);
        b
    }

    #[test]
    fn cuda_views_are_indexed_borrowed_and_lossless() {
        let b = fixture();
        let cubin = Cubin::parse(&b).unwrap();
        assert_eq!(cubin.bytes().as_ptr(), b.as_ptr());
        assert_eq!(cubin.bytes(), b);
        assert_eq!(cubin.header().version, 111);
        assert_eq!(cubin.header().flags, 0xdead005a);
        assert_eq!(cubin.header().entry, 0x1234);
        assert_eq!(cubin.sections().len(), 5);
        assert!(cubin.sections()[1].is_executable());
        assert!(!cubin.sections()[3].is_executable());
        assert_eq!(cubin.section_name(1).unwrap(), b".text");
        assert_eq!(cubin.section_name(2).unwrap(), b".text");
        assert_eq!(cubin.section_data(1).unwrap().unwrap(), b"CODE1234");
        assert_eq!(
            cubin.section_data(1).unwrap().unwrap().as_ptr(),
            b[128..].as_ptr()
        );
        assert_eq!(cubin.section_data(3).unwrap(), None);
        assert_eq!(cubin.sections()[3].size, 0x1000);
        assert_eq!(cubin.segments()[0].physical_address, 0x2000);
        assert_eq!(cubin.segments()[0].file_size, 46);
        assert!(matches!(
            cubin.section_name(5),
            Err(ElfError::SectionIndex(5))
        ));
        assert!(cubin.section_data(usize::MAX).is_err());
    }

    #[test]
    fn layout_covers_each_byte_once_including_nonzero_gaps_and_trailer() {
        let b = fixture();
        let cubin = Cubin::parse(&b).unwrap();
        let mut cursor = 0;
        for span in &cubin.layout {
            assert_eq!(span.range.start, cursor);
            assert!(span.range.end > cursor);
            cursor = span.range.end;
        }
        assert_eq!(cursor, b.len());
        assert!(cubin.region_at(1).starts_with("ELF header"));
        assert!(cubin.region_at(64).starts_with("program header table"));
        assert!(cubin.region_at(121).starts_with("gap"));
        assert_eq!(b[121], 0xa5);
        assert!(cubin.region_at(129).starts_with("section[1] b\".text\""));
        assert!(cubin.region_at(SH).starts_with("section header table"));
        assert!(cubin.region_at(b.len() - 1).starts_with("trailer"));
        assert_eq!(b[b.len() - 1], 0xa5);
        assert!(cubin.region_at(b.len()).starts_with("outside file"));
        assert!(cubin.region_at(usize::MAX).starts_with("outside file"));
    }

    #[test]
    fn raw_names_unknown_fields_and_nobits_are_not_reinterpreted() {
        let mut b = fixture();
        b[STRINGS + 2] = 0xff;
        put32(&mut b, SH + 64 + 4, 0x70000042);
        put32(&mut b, SH + 64 + 40, 0xffffffff);
        put64(&mut b, SH + 3 * 64 + 24, u64::MAX);
        put64(&mut b, SH + 3 * 64 + 32, u64::MAX);
        let cubin = Cubin::parse(&b).unwrap();
        assert_eq!(cubin.section_name(1).unwrap(), b".\xffext");
        assert_eq!(
            cubin.section_name(1).unwrap().as_ptr(),
            b[STRINGS + 1..].as_ptr()
        );
        assert_eq!(cubin.sections()[1].kind, 0x70000042);
        assert_eq!(cubin.sections()[1].link, u32::MAX);
        assert_eq!(cubin.section_data(3).unwrap(), None);
        assert!(cubin.region_at(128).contains("\\xff"));
    }

    #[test]
    fn rel_and_absent_tables_are_supported() {
        let mut b = fixture();
        put16(&mut b, 16, 1);
        put64(&mut b, 32, 0);
        put16(&mut b, 56, 0);
        assert!(Cubin::parse(&b).unwrap().segments().is_empty());
        put64(&mut b, 40, 0);
        put16(&mut b, 60, 0);
        put16(&mut b, 62, 0);
        b.truncate(64);
        let cubin = Cubin::parse(&b).unwrap();
        assert!(cubin.sections().is_empty());
        assert!(cubin.section_data(0).is_err());
    }

    #[test]
    fn missing_name_table_requires_zero_name_offsets() {
        let mut b = fixture();
        put16(&mut b, 62, 0);
        assert!(Cubin::parse(&b).is_err());
        for i in 0..5 {
            put32(&mut b, SH + i * 64, 0);
        }
        let cubin = Cubin::parse(&b).unwrap();
        assert_eq!(cubin.section_name(1).unwrap(), b"");
    }

    #[test]
    fn rejects_invalid_ident_header_sizes_and_types() {
        for (offset, value) in [
            (0, 0),
            (4, 1),
            (5, 2),
            (6, 0),
            (16, 3),
            (18, 0),
            (52, 63),
            (54, 55),
            (58, 63),
        ] {
            let mut b = fixture();
            b[offset] = value;
            assert!(Cubin::parse(&b).is_err(), "byte {offset}");
        }
    }

    #[test]
    fn rejects_extended_numbering_and_inconsistent_tables() {
        for (offset, value) in [
            (56, 0xffff),
            (60, 0),
            (60, 0xff00),
            (62, 0xffff),
            (62, 5),
            (56, 0),
        ] {
            let mut b = fixture();
            put16(&mut b, offset, value);
            assert!(Cubin::parse(&b).is_err(), "field {offset} = {value}");
        }
        for offset in [32, 40] {
            let mut b = fixture();
            put64(&mut b, offset, 0);
            assert!(Cubin::parse(&b).is_err());
        }
    }

    #[test]
    fn rejects_bad_names_and_name_table_types() {
        for name_offset in [NAMES.len() as u32, NAMES.len() as u32 + 1, u32::MAX] {
            let mut b = fixture();
            put32(&mut b, SH + 64, name_offset);
            assert!(Cubin::parse(&b).is_err());
        }
        let mut b = fixture();
        b[STRINGS + NAMES.len() - 1] = b'x';
        // The zero-filled section table must not terminate a name outside the string table.
        assert!(Cubin::parse(&b).is_err());
        let mut b = fixture();
        put32(&mut b, SH + 4 * 64 + 4, 1);
        assert!(Cubin::parse(&b).is_err());
        let mut b = fixture();
        b[STRINGS] = b'x';
        assert!(Cubin::parse(&b).is_err());
    }

    #[test]
    fn rejects_overflow_out_of_bounds_and_ambiguous_primary_owners() {
        for offset in [32, 40, 72, 96, SH + 64 + 24, SH + 64 + 32] {
            let mut b = fixture();
            put64(&mut b, offset, u64::MAX);
            assert!(Cubin::parse(&b).is_err(), "field {offset}");
        }
        for offset in [32, 40, 72, SH + 64 + 24] {
            let mut b = fixture();
            let end = b.len() as u64;
            put64(&mut b, offset, end);
            assert!(Cubin::parse(&b).is_err());
        }
        for overlap in [0, 64, 128, SH as u64] {
            let mut b = fixture();
            put64(&mut b, SH + 2 * 64 + 24, overlap);
            assert!(matches!(Cubin::parse(&b), Err(ElfError::Overlap { .. })));
        }
        let mut b = fixture();
        put64(&mut b, 104, 45);
        assert!(matches!(
            Cubin::parse(&b),
            Err(ElfError::InvalidProgram { .. })
        ));
    }

    #[test]
    fn exact_data_aliases_have_one_owner_but_code_and_partial_aliases_fail() {
        let mut b = fixture();
        put64(&mut b, SH + 64 + 8, 2);
        put64(&mut b, SH + 2 * 64 + 8, 2);
        put32(&mut b, SH + 2 * 64 + 4, 0x7000007c);
        put64(&mut b, SH + 2 * 64 + 24, 128);
        put64(&mut b, SH + 2 * 64 + 32, 8);
        let cubin = Cubin::parse(&b).unwrap();
        assert_eq!(
            cubin.section_data(1).unwrap().unwrap().as_ptr(),
            cubin.section_data(2).unwrap().unwrap().as_ptr()
        );
        assert!(cubin.region_at(128).contains("shared data sections[1, 2]"));
        assert_eq!(
            cubin.layout.iter().map(|s| s.range.len()).sum::<usize>(),
            b.len()
        );
        assert_eq!(cubin.bytes(), b);
        let mut partial = b.clone();
        put64(&mut partial, SH + 2 * 64 + 32, 4);
        assert!(matches!(
            Cubin::parse(&partial),
            Err(ElfError::Overlap { .. })
        ));
        for index in [1, 2] {
            let mut executable = b.clone();
            put64(&mut executable, SH + index * 64 + 8, 6);
            assert!(matches!(
                Cubin::parse(&executable),
                Err(ElfError::Overlap { .. })
            ));
        }
    }

    #[test]
    fn every_prefix_and_single_byte_mutation_is_panic_free() {
        let b = fixture();
        for end in 0..=b.len() {
            let result = std::panic::catch_unwind(|| Cubin::parse(&b[..end]));
            assert!(result.is_ok(), "prefix {end} panicked");
            if end < SH + 5 * 64 {
                assert!(result.unwrap().is_err());
            }
        }
        for index in 0..b.len() {
            let mut changed = b.clone();
            changed[index] ^= 0xff;
            assert!(
                std::panic::catch_unwind(|| {
                    if let Ok(cubin) = Cubin::parse(&changed) {
                        for offset in 0..=changed.len() {
                            cubin.region_at(offset);
                        }
                        for i in 0..cubin.sections().len() {
                            cubin.section_name(i).unwrap();
                            cubin.section_data(i).unwrap();
                        }
                    }
                })
                .is_ok(),
                "mutation at {index} panicked"
            );
        }
    }
}
