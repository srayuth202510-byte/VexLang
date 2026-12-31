//! ตัวสร้าง DWARF debug metadata ในรูปแบบข้อความ LLVM IR (`--release --debug`, `D-010`, `D-040`)
//!
//! ใช้ `call void @llvm.dbg.declare(...)` เพื่อให้ทำงานได้ทั้งบน LLVM 18 (CI Ubuntu 24.04) และ LLVM 23

use std::collections::BTreeMap;
use std::fmt::Write;
use vex_diag::Span;
use vex_ir::{IrFunction, IrModule, IrType, Verified};

/// escape สตริงสำหรับ LLVM metadata literal (`!"..."`) โดยคง UTF-8 (ชื่อภาษาไทย) ไว้ตามเดิม
fn escape_meta_str(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            c if c.is_control() => {
                for &b in c.encode_utf8(&mut [0u8; 4]).as_bytes() {
                    let _ = write!(out, "\\{b:02X}");
                }
            }
            c => out.push(c),
        }
    }
    out
}

/// แยก path เป็น `(directory, filename)` สำหรับ `!DIFile`
fn split_file_dir(path: &str) -> (&str, &str) {
    if path.is_empty() {
        return (".", "unknown.vex");
    }
    match path.rsplit_once('/') {
        Some((dir, name)) if !name.is_empty() => {
            let clean_dir = if dir.is_empty() { "/" } else { dir };
            (clean_dir, name)
        }
        _ => (".", path),
    }
}

/// ตัวสร้าง metadata DWARF ระดับโมดูล
pub(crate) struct DwarfEmitter {
    next_id: u32,
    cu_id: u32,
    dwarf_ver_id: u32,
    dbg_info_ver_id: u32,
    is_optimized: bool,
    files: BTreeMap<String, u32>,
    types: BTreeMap<IrType, u32>,
    lex_scopes: BTreeMap<(u32, u32), u32>,
    locations: BTreeMap<(u32, u32, u32), u32>,
    defs: String,
}

impl DwarfEmitter {
    /// สร้าง `DwarfEmitter` พร้อม `!DICompileUnit` และ `!llvm.module.flags`
    pub(crate) fn new(main_file: &str, is_optimized: bool) -> Self {
        let mut emitter = Self {
            next_id: crate::lower::FIRST_FREE_METADATA,
            cu_id: 0,
            dwarf_ver_id: 0,
            dbg_info_ver_id: 0,
            is_optimized,
            files: BTreeMap::new(),
            types: BTreeMap::new(),
            lex_scopes: BTreeMap::new(),
            locations: BTreeMap::new(),
            defs: String::new(),
        };
        let main_file_id = emitter.file_id(main_file);
        let cu_id = emitter.alloc_id();
        let opt_str = if is_optimized { "true" } else { "false" };
        let _ = writeln!(
            emitter.defs,
            "!{cu_id} = distinct !DICompileUnit(language: DW_LANG_C99, file: !{main_file_id}, producer: \"vex\", isOptimized: {opt_str}, runtimeVersion: 0, emissionKind: FullDebug)"
        );
        let dwarf_ver_id = emitter.alloc_id();
        let _ = writeln!(
            emitter.defs,
            "!{dwarf_ver_id} = !{{i32 7, !\"Dwarf Version\", i32 4}}"
        );
        let dbg_info_ver_id = emitter.alloc_id();
        let _ = writeln!(
            emitter.defs,
            "!{dbg_info_ver_id} = !{{i32 2, !\"Debug Info Version\", i32 3}}"
        );
        emitter.cu_id = cu_id;
        emitter.dwarf_ver_id = dwarf_ver_id;
        emitter.dbg_info_ver_id = dbg_info_ver_id;
        emitter
    }

    fn alloc_id(&mut self) -> u32 {
        let id = self.next_id;
        self.next_id += 1;
        id
    }

    /// คืน metadata id ของ `!DIFile` สำหรับ `path` (cache เพื่อไม่ให้ซ้ำ)
    pub(crate) fn file_id(&mut self, path: &str) -> u32 {
        if let Some(&id) = self.files.get(path) {
            return id;
        }
        let (dir, name) = split_file_dir(path);
        let id = self.alloc_id();
        let _ = writeln!(
            self.defs,
            "!{id} = !DIFile(filename: \"{}\", directory: \"{}\")",
            escape_meta_str(name),
            escape_meta_str(dir)
        );
        self.files.insert(path.to_string(), id);
        id
    }

    /// คืน metadata id ของชนิด DWARF สำหรับ `IrType` (`None` สำหรับ `Void`)
    pub(crate) fn type_id(&mut self, ty: IrType, ir: &IrModule<Verified>) -> Option<u32> {
        if ty == IrType::Void {
            return None;
        }
        if let Some(&id) = self.types.get(&ty) {
            return Some(id);
        }
        let id = match ty {
            IrType::Void => return None,
            IrType::I8 => self.emit_basic_type("i8", 8, "DW_ATE_signed"),
            IrType::I16 => self.emit_basic_type("i16", 16, "DW_ATE_signed"),
            IrType::I32 => self.emit_basic_type("i32", 32, "DW_ATE_signed"),
            IrType::I64 => self.emit_basic_type("i64", 64, "DW_ATE_signed"),
            IrType::Isize => self.emit_basic_type("isize", 64, "DW_ATE_signed"),
            IrType::U8 => self.emit_basic_type("u8", 8, "DW_ATE_unsigned"),
            IrType::U16 => self.emit_basic_type("u16", 16, "DW_ATE_unsigned"),
            IrType::U32 => self.emit_basic_type("u32", 32, "DW_ATE_unsigned"),
            IrType::U64 => self.emit_basic_type("u64", 64, "DW_ATE_unsigned"),
            IrType::Usize => self.emit_basic_type("usize", 64, "DW_ATE_unsigned"),
            IrType::F32 => self.emit_basic_type("f32", 32, "DW_ATE_float"),
            IrType::F64 => self.emit_basic_type("f64", 64, "DW_ATE_float"),
            IrType::Bool => self.emit_basic_type("bool", 8, "DW_ATE_boolean"),
            IrType::Ptr => {
                let id = self.alloc_id();
                let _ = writeln!(
                    self.defs,
                    "!{id} = !DIDerivedType(tag: DW_TAG_pointer_type, baseType: null, size: 64)"
                );
                id
            }
            IrType::Str => self.emit_pair_struct("vex_str", ir),
            IrType::Slice => self.emit_pair_struct("vex_slice", ir),
            IrType::Struct(sid) => self.emit_struct_type(sid.0, ir),
            IrType::Result(rid) => self.emit_result_type(rid.0, ir),
            IrType::Enum(eid) => self.emit_enum_type(eid.0, ir),
        };
        self.types.insert(ty, id);
        Some(id)
    }

    fn emit_basic_type(&mut self, name: &str, size_bits: u32, encoding: &str) -> u32 {
        let id = self.alloc_id();
        let _ = writeln!(
            self.defs,
            "!{id} = !DIBasicType(name: \"{name}\", size: {size_bits}, encoding: {encoding})"
        );
        id
    }

    fn emit_member(
        &mut self,
        name: &str,
        file_id: u32,
        line: u32,
        base_ty: u32,
        size_bits: u32,
        offset_bits: u32,
    ) -> u32 {
        let id = self.alloc_id();
        let _ = writeln!(
            self.defs,
            "!{id} = !DIDerivedType(tag: DW_TAG_member, name: \"{}\", scope: null, file: !{file_id}, line: {line}, baseType: !{base_ty}, size: {size_bits}, offset: {offset_bits})",
            escape_meta_str(name)
        );
        id
    }

    fn emit_pair_struct(&mut self, name: &str, ir: &IrModule<Verified>) -> u32 {
        let file_id = self.file_id(&ir.span().file);
        let ptr_ty = self.type_id(IrType::Ptr, ir).unwrap_or(0);
        let len_ty = self.type_id(IrType::Usize, ir).unwrap_or(0);
        let m_ptr = self.emit_member("ptr", file_id, 1, ptr_ty, 64, 0);
        let m_len = self.emit_member("len", file_id, 1, len_ty, 64, 64);
        let elems_id = self.alloc_id();
        let _ = writeln!(self.defs, "!{elems_id} = !{{!{m_ptr}, !{m_len}}}");
        let id = self.alloc_id();
        let _ = writeln!(
            self.defs,
            "!{id} = !DICompositeType(tag: DW_TAG_structure_type, name: \"{name}\", file: !{file_id}, line: 1, size: 128, align: 64, elements: !{elems_id})"
        );
        id
    }

    fn emit_struct_type(&mut self, sid: u32, ir: &IrModule<Verified>) -> u32 {
        let Some(st) = ir.structs().get(sid as usize) else {
            return self.emit_basic_type("struct", 64, "DW_ATE_unsigned");
        };
        let file_id = self.file_id(&st.span.file);
        let line = st.span.line.max(1);
        let mut members: Vec<u32> = Vec::with_capacity(st.fields.len());
        for f in &st.fields {
            if let Some(fty) = self.type_id(f.ty, ir) {
                let (sz_bytes, _) =
                    f.ty.size_and_align_with(ir.structs(), ir.results(), ir.enums());
                let m = self.emit_member(
                    &f.name,
                    file_id,
                    line,
                    fty,
                    sz_bytes.saturating_mul(8),
                    f.offset.saturating_mul(8),
                );
                members.push(m);
            }
        }
        let elems_id = self.alloc_id();
        let list = members
            .iter()
            .map(|m| format!("!{m}"))
            .collect::<Vec<_>>()
            .join(", ");
        let _ = writeln!(self.defs, "!{elems_id} = !{{{list}}}");
        let id = self.alloc_id();
        let _ = writeln!(
            self.defs,
            "!{id} = !DICompositeType(tag: DW_TAG_structure_type, name: \"{}\", file: !{file_id}, line: {line}, size: {}, align: {}, elements: !{elems_id})",
            escape_meta_str(&st.name),
            st.size.max(1).saturating_mul(8),
            st.align.max(1).saturating_mul(8)
        );
        id
    }

    fn emit_result_type(&mut self, rid: u32, ir: &IrModule<Verified>) -> u32 {
        let Some(res) = ir.results().get(rid as usize) else {
            return self.emit_basic_type("Result", 64, "DW_ATE_unsigned");
        };
        let file_id = self.file_id(&ir.span().file);
        let u8_ty = self.type_id(IrType::U8, ir).unwrap_or(0);
        let mut members: Vec<u32> = vec![self.emit_member("tag", file_id, 1, u8_ty, 8, 0)];
        let pay_ty = if res.ok != IrType::Void {
            Some(res.ok)
        } else if res.err != IrType::Void {
            Some(res.err)
        } else {
            None
        };
        if let Some(pty) = pay_ty
            && let Some(pty_id) = self.type_id(pty, ir)
        {
            let (sz_bytes, _) = pty.size_and_align_with(ir.structs(), ir.results(), ir.enums());
            let m = self.emit_member(
                "payload",
                file_id,
                1,
                pty_id,
                sz_bytes.saturating_mul(8),
                res.payload_offset.saturating_mul(8),
            );
            members.push(m);
        }
        let elems_id = self.alloc_id();
        let list = members
            .iter()
            .map(|m| format!("!{m}"))
            .collect::<Vec<_>>()
            .join(", ");
        let _ = writeln!(self.defs, "!{elems_id} = !{{{list}}}");
        let id = self.alloc_id();
        let _ = writeln!(
            self.defs,
            "!{id} = !DICompositeType(tag: DW_TAG_structure_type, name: \"vex_result_{rid}\", file: !{file_id}, line: 1, size: {}, align: {}, elements: !{elems_id})",
            res.size.max(1).saturating_mul(8),
            res.align.max(1).saturating_mul(8)
        );
        id
    }

    fn emit_enum_type(&mut self, eid: u32, ir: &IrModule<Verified>) -> u32 {
        let Some(en) = ir.enums().get(eid as usize) else {
            return self.emit_basic_type("enum", 64, "DW_ATE_unsigned");
        };
        let file_id = self.file_id(&en.span.file);
        let line = en.span.line.max(1);
        let u8_ty = self.type_id(IrType::U8, ir).unwrap_or(0);
        let m_tag = self.emit_member("tag", file_id, line, u8_ty, 8, 0);
        let elems_id = self.alloc_id();
        let _ = writeln!(self.defs, "!{elems_id} = !{{!{m_tag}}}");
        let id = self.alloc_id();
        let _ = writeln!(
            self.defs,
            "!{id} = !DICompositeType(tag: DW_TAG_structure_type, name: \"{}\", file: !{file_id}, line: {line}, size: {}, align: {}, elements: !{elems_id})",
            escape_meta_str(&en.name),
            en.size.max(1).saturating_mul(8),
            en.align.max(1).saturating_mul(8)
        );
        id
    }

    /// เริ่ม `!DISubprogram` สำหรับฟังก์ชันหนึ่ง และคืน `(sp_id, retained_nodes_id)`
    pub(crate) fn begin_function(
        &mut self,
        func: &IrFunction,
        ir: &IrModule<Verified>,
    ) -> (u32, u32) {
        let file_id = self.file_id(&func.span.file);
        let line = func.span.line.max(1);

        let mut sig_types: Vec<String> = Vec::with_capacity(func.params.len() + 1);
        match self.type_id(func.ret, ir) {
            Some(ret_id) => sig_types.push(format!("!{ret_id}")),
            None => sig_types.push("null".to_string()),
        }
        for p in &func.params {
            if let Some(pid) = self.type_id(p.ty, ir) {
                sig_types.push(format!("!{pid}"));
            }
        }
        let types_list_id = self.alloc_id();
        let _ = writeln!(
            self.defs,
            "!{types_list_id} = !{{{}}}",
            sig_types.join(", ")
        );
        let sub_ty_id = self.alloc_id();
        let _ = writeln!(
            self.defs,
            "!{sub_ty_id} = !DISubroutineType(types: !{types_list_id})"
        );
        let retained_id = self.alloc_id();
        let sp_flags = if self.is_optimized {
            "DISPFlagDefinition | DISPFlagLocalToUnit | DISPFlagOptimized"
        } else {
            "DISPFlagDefinition | DISPFlagLocalToUnit"
        };
        let sp_id = self.alloc_id();
        let _ = writeln!(
            self.defs,
            "!{sp_id} = distinct !DISubprogram(name: \"{}\", linkageName: \"__vex_fn_{}\", scope: !{file_id}, file: !{file_id}, line: {line}, type: !{sub_ty_id}, scopeLine: {line}, spFlags: {sp_flags}, unit: !{}, retainedNodes: !{retained_id})",
            escape_meta_str(&func.name),
            func.id.0,
            self.cu_id
        );
        (sp_id, retained_id)
    }

    /// เริ่ม `!DISubprogram` สำหรับ `@__vex_entry()` เพื่อไม่ให้ LLVM ลบ debug info เมื่อ inline `main`
    pub(crate) fn entry_wrapper_dbg(
        &mut self,
        file: &str,
        line: u32,
        ir: &IrModule<Verified>,
    ) -> (u32, u32) {
        let file_id = self.file_id(file);
        let safe_line = line.max(1);
        let i32_id = self.type_id(IrType::I32, ir).unwrap_or(0);
        let types_list_id = self.alloc_id();
        let _ = writeln!(self.defs, "!{types_list_id} = !{{!{i32_id}}}");
        let sub_ty_id = self.alloc_id();
        let _ = writeln!(
            self.defs,
            "!{sub_ty_id} = !DISubroutineType(types: !{types_list_id})"
        );
        let retained_id = self.alloc_id();
        let _ = writeln!(self.defs, "!{retained_id} = !{{}}");
        let sp_flags = if self.is_optimized {
            "DISPFlagDefinition | DISPFlagOptimized"
        } else {
            "DISPFlagDefinition"
        };
        let sp_id = self.alloc_id();
        let _ = writeln!(
            self.defs,
            "!{sp_id} = distinct !DISubprogram(name: \"__vex_entry\", linkageName: \"__vex_entry\", scope: !{file_id}, file: !{file_id}, line: {safe_line}, type: !{sub_ty_id}, scopeLine: {safe_line}, spFlags: {sp_flags}, unit: !{}, retainedNodes: !{retained_id})",
            self.cu_id
        );
        let loc_id = self.alloc_id();
        let _ = writeln!(
            self.defs,
            "!{loc_id} = !DILocation(line: {safe_line}, column: 1, scope: !{sp_id})"
        );
        (sp_id, loc_id)
    }

    /// ปิดรายการ `retainedNodes` ของฟังก์ชัน
    pub(crate) fn finish_function(&mut self, retained_id: u32, var_ids: &[u32]) {
        let items = var_ids
            .iter()
            .map(|id| format!("!{id}"))
            .collect::<Vec<_>>()
            .join(", ");
        let _ = writeln!(self.defs, "!{retained_id} = !{{{items}}}");
    }

    /// สร้าง `!DILocalVariable` สำหรับตัวแปรท้องถิ่น
    pub(crate) fn local_var_id(
        &mut self,
        sp_id: u32,
        name: &str,
        span: &Span,
        fn_file: &str,
        fn_line: u32,
        ty_id: u32,
    ) -> u32 {
        let file_path = if span.file.is_empty() {
            fn_file
        } else {
            &span.file
        };
        let file_id = self.file_id(file_path);
        let line = if span.line == 0 {
            fn_line.max(1)
        } else {
            span.line
        };
        let id = self.alloc_id();
        let _ = writeln!(
            self.defs,
            "!{id} = !DILocalVariable(name: \"{}\", scope: !{sp_id}, file: !{file_id}, line: {line}, type: !{ty_id})",
            escape_meta_str(name)
        );
        id
    }

    /// คืน metadata id ของ `!DILocation` โดยสร้าง `!DILexicalBlockFile` อัตโนมัติเมื่อข้ามไฟล์ (เช่น inlining)
    pub(crate) fn location_id(
        &mut self,
        sp_id: u32,
        fn_file: &str,
        fn_line: u32,
        span: &Span,
    ) -> u32 {
        let scope_id = if span.file.is_empty() || span.file == fn_file {
            sp_id
        } else {
            let fid = self.file_id(&span.file);
            if let Some(&sid) = self.lex_scopes.get(&(sp_id, fid)) {
                sid
            } else {
                let sid = self.alloc_id();
                let _ = writeln!(
                    self.defs,
                    "!{sid} = !DILexicalBlockFile(scope: !{sp_id}, file: !{fid}, discriminator: 0)"
                );
                self.lex_scopes.insert((sp_id, fid), sid);
                sid
            }
        };
        let line = if span.line == 0 {
            fn_line.max(1)
        } else {
            span.line
        };
        let col = span.col;
        if let Some(&id) = self.locations.get(&(scope_id, line, col)) {
            return id;
        }
        let id = self.alloc_id();
        let _ = writeln!(
            self.defs,
            "!{id} = !DILocation(line: {line}, column: {col}, scope: !{scope_id})"
        );
        self.locations.insert((scope_id, line, col), id);
        id
    }

    /// ปิดและคืนข้อความ metadata section ทั้งหมดสำหรับต่อท้ายไฟล์ `.ll`
    pub(crate) fn finish(self) -> String {
        let mut out = String::with_capacity(self.defs.len() + 128);
        let _ = writeln!(out, "!llvm.dbg.cu = !{{!{}}}", self.cu_id);
        let _ = writeln!(
            out,
            "!llvm.module.flags = !{{!{}, !{}}}",
            self.dwarf_ver_id, self.dbg_info_ver_id
        );
        out.push_str(&self.defs);
        out
    }
}

/// แปะ `, !dbg !<loc_id>` ท้ายทุกบรรทัดคำสั่งใหม่ในช่วง `&buf[start..]`
pub(crate) fn attach_dbg_to_range(buf: &mut String, start: usize, loc_id: u32) {
    if start >= buf.len() {
        return;
    }
    let tail = buf.split_off(start);
    let suffix = format!(", !dbg !{loc_id}");
    for chunk in tail.split_inclusive('\n') {
        let (line, nl) = match chunk.strip_suffix('\n') {
            Some(l) => (l, "\n"),
            None => (chunk, ""),
        };
        if line.starts_with("  ") && !line.contains("!dbg !") {
            buf.push_str(line);
            buf.push_str(&suffix);
            buf.push_str(nl);
        } else {
            buf.push_str(chunk);
        }
    }
}
