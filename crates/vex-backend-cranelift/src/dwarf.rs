//! ตัวสร้าง section `.debug_line` แบบ DWARF v4 ขั้นต่ำ (ปราศจาก `unsafe` และไม่พึ่ง crate ภายนอก)
//!
//! ผูก offset ของคำสั่งเครื่องในแต่ละฟังก์ชันเข้ากับเลขบรรทัดในไฟล์ซอร์สต้นฉบับ
//! เพื่อให้ `gdb`/`lldb` และเครื่องมือวิเคราะห์ crash แสดงบรรทัดของโค้ด Vex ได้ (`D-010`)

use cranelift_object::object::write::{Object, Relocation, StandardSegment, SymbolId};
use cranelift_object::object::{RelocationEncoding, RelocationFlags, RelocationKind, SectionKind};
use std::collections::BTreeMap;

/// รายการข้อมูลตำแหน่งบรรทัดของฟังก์ชันหนึ่งหลัง Cranelift สร้าง machine code แล้ว
#[derive(Debug, Clone)]
pub(crate) struct FuncLineInfo {
    pub symbol_id: SymbolId,
    pub code_len: u32,
    pub file: String,
    /// ลำดับ `(code_offset, source_line)` ที่เรียงตาม offset แล้ว
    pub entries: Vec<(u32, u32)>,
}

/// เพิ่ม section `.debug_line` ลงใน ELF object (ข้ามเมื่อไม่มีข้อมูลบรรทัด)
pub(crate) fn emit_debug_line(object: &mut Object<'static>, funcs: &[FuncLineInfo]) {
    let active: Vec<&FuncLineInfo> = funcs
        .iter()
        .filter(|f| !f.entries.is_empty() && f.code_len > 0)
        .collect();
    if active.is_empty() {
        return;
    }

    // สร้างตารางชื่อไฟล์ (DWARF file index เริ่มที่ 1)
    let mut file_indices: BTreeMap<&str, u64> = BTreeMap::new();
    let mut files: Vec<&str> = Vec::new();
    for info in &active {
        let key = info.file.as_str();
        if !file_indices.contains_key(key) {
            let idx = (files.len() + 1) as u64;
            file_indices.insert(key, idx);
            files.push(key);
        }
    }

    let mut data: Vec<u8> = Vec::new();
    let mut relocs: Vec<Relocation> = Vec::new();

    // unit_length (u32) — จะเติมค่าจริงท้ายฟังก์ชัน
    let unit_len_pos = data.len();
    data.extend_from_slice(&0u32.to_le_bytes());

    // version (DWARF v4)
    data.extend_from_slice(&4u16.to_le_bytes());

    // header_length (u32) — จะเติมค่าจริงหลังจบ file table
    let header_len_pos = data.len();
    data.extend_from_slice(&0u32.to_le_bytes());
    let header_body_start = data.len();

    // ค่าคงที่มาตรฐานของ DWARF v4 line number program
    data.push(1); // minimum_instruction_length
    data.push(1); // maximum_operations_per_instruction
    data.push(1); // default_is_stmt
    data.push((-5i8).to_ne_bytes()[0]); // line_base
    data.push(14); // line_range
    data.push(13); // opcode_base
    // standard_opcode_lengths (12 รายการสำหรับ opcode 1..=12)
    data.extend_from_slice(&[0, 1, 1, 1, 1, 0, 0, 0, 1, 0, 0, 1]);

    // include_directories (ว่าง, ปิดด้วย NUL)
    data.push(0);

    // file_names table
    for file in &files {
        data.extend_from_slice(file.as_bytes());
        data.push(0);
        push_uleb128(&mut data, 0); // directory index
        push_uleb128(&mut data, 0); // mtime
        push_uleb128(&mut data, 0); // file size
    }
    data.push(0); // จบ file_names table

    let header_len = (data.len() - header_body_start) as u32;
    data[header_len_pos..header_len_pos + 4].copy_from_slice(&header_len.to_le_bytes());

    // เขียน line number program ของแต่ละฟังก์ชัน
    for info in &active {
        let Some(&file_idx) = file_indices.get(info.file.as_str()) else {
            continue;
        };

        // DW_LNS_set_file
        data.push(4);
        push_uleb128(&mut data, file_idx);

        // DW_LNE_set_address (pointer ขนาด 8 ไบต์บนเป้าหมาย 64-bit)
        data.push(0);
        push_uleb128(&mut data, 9);
        data.push(2);
        let addr_offset = data.len() as u64;
        data.extend_from_slice(&0u64.to_le_bytes());
        relocs.push(Relocation {
            offset: addr_offset,
            symbol: info.symbol_id,
            addend: 0,
            flags: RelocationFlags::Generic {
                kind: RelocationKind::Absolute,
                encoding: RelocationEncoding::Generic,
                size: 64,
            },
        });

        let mut cur_off: u32 = 0;
        let mut cur_line: i64 = 1;
        for &(offset, line) in &info.entries {
            if line == 0 {
                continue;
            }
            if offset < cur_off {
                continue;
            }
            if offset > cur_off {
                // DW_LNS_advance_pc
                data.push(2);
                push_uleb128(&mut data, u64::from(offset - cur_off));
                cur_off = offset;
            }
            let target_line = i64::from(line);
            if target_line != cur_line {
                // DW_LNS_advance_line
                data.push(3);
                push_sleb128(&mut data, target_line - cur_line);
                cur_line = target_line;
            }
            // DW_LNS_copy
            data.push(1);
        }

        if info.code_len > cur_off {
            data.push(2);
            push_uleb128(&mut data, u64::from(info.code_len - cur_off));
        }

        // DW_LNE_end_sequence
        data.push(0);
        data.push(1);
        data.push(1);
    }

    let unit_len = (data.len() - (unit_len_pos + 4)) as u32;
    data[unit_len_pos..unit_len_pos + 4].copy_from_slice(&unit_len.to_le_bytes());

    let seg = object.segment_name(StandardSegment::Debug).to_vec();
    let section_id = object.add_section(seg, b".debug_line".to_vec(), SectionKind::Debug);
    object.set_section_data(section_id, data, 1);
    for reloc in relocs {
        // ข้ามเฉพาะกรณี relocation ลง Debug section ไม่รองรับในฟอร์แมตเป้าหมาย (ไม่ทำให้ panic)
        let _ = object.add_relocation(section_id, reloc);
    }
}

/// เข้ารหัสจำนวนเต็มไม่ติดเครื่องหมายแบบ ULEB128 สำหรับตาราง DWARF `.debug_line`
fn push_uleb128(out: &mut Vec<u8>, mut value: u64) {
    loop {
        let mut byte = (value & 0x7f) as u8;
        value >>= 7;
        if value != 0 {
            byte |= 0x80;
        }
        out.push(byte);
        if value == 0 {
            break;
        }
    }
}

/// เข้ารหัสจำนวนเต็มติดเครื่องหมายแบบ SLEB128 สำหรับค่า line offset ใน DWARF `.debug_line`
fn push_sleb128(out: &mut Vec<u8>, mut value: i64) {
    loop {
        let byte = (value & 0x7f) as u8;
        value >>= 7;
        let sign_bit_set = (byte & 0x40) != 0;
        let done = (value == 0 && !sign_bit_set) || (value == -1 && sign_bit_set);
        if done {
            out.push(byte);
            break;
        }
        out.push(byte | 0x80);
    }
}
