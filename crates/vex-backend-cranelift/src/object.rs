//! โหมด `BackendMode::Object` ด้วย `cranelift-object` และตัว link C99 runtime shim สำหรับ `vex build`
//!
//! โมดูลนี้ปราศจาก `unsafe` โดยสิ้นเชิง (`#[forbid(unsafe_code)]`)

use cranelift_codegen::Context;
use cranelift_codegen::settings::{self, Configurable};
use cranelift_module::{FuncId as ClFuncId, Linkage};
use cranelift_object::{ObjectBuilder, ObjectModule};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;
use vex_diag::{Diagnostic, Lang, Severity};
use vex_ir::{IrModule, Verified};
use vex_sema::BuildProfile;

use crate::dwarf::{self, FuncLineInfo};
use crate::lower::{backend_err, define_entry_wrapper, find_main_func, lower_module};

/// C99 runtime shim สำหรับ native executable ส่วนที่ยังไม่ย้ายไป `rt/vexrt.zig` (`D-039`)
const C_RUNTIME_SHIM: &str = r#"#define _POSIX_C_SOURCE 200809L
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>

#ifndef VEX_DEFAULT_LANG_TH
#define VEX_DEFAULT_LANG_TH 0
#endif

static int vex_use_thai(void) {
    const char *env = getenv("VEX_LANG");
    if (env != NULL) {
        if (strcmp(env, "th") == 0) return 1;
        if (strcmp(env, "en") == 0) return 0;
    }
    return VEX_DEFAULT_LANG_TH;
}

/* หยุดแบบ fail-closed เมื่อ runtime ทำงานต่ออย่างถูกต้องไม่ได้ (`P1`) */
static void vex_fatal(const char *en, const char *th) {
    fprintf(stderr, "error[E0910]: %s\n", vex_use_thai() ? th : en);
    fflush(stderr);
    exit(1);
}
static void vex_oom(void) { vex_fatal("out of memory", "หน่วยความจำไม่พอ"); }
/* จอง count * size ไบต์ คืน NULL เมื่อ overflow หรือจองไม่ได้ */
static void *vex_try_realloc(void *old, uint64_t count, uint64_t size) {
    if (size != 0 && count > (uint64_t)SIZE_MAX / size) return NULL;
    size_t bytes = (size_t)(count * size);
    return realloc(old, bytes ? bytes : 1);
}
/* เหมือน vex_try_realloc แต่จบโปรแกรมแทนการคืน NULL */
static void *vex_xrealloc(void *old, uint64_t count, uint64_t size) {
    void *p = vex_try_realloc(old, count, size);
    if (p == NULL) vex_oom();
    return p;
}
static int vex_argc = 0;
static char **vex_argv = NULL;
extern int32_t __vex_entry(void);
int main(int argc, char **argv) {
    vex_argc = argc;
    vex_argv = argv;
    return (int)__vex_entry();
}

void __vex_panic(
    const uint8_t *code_ptr, uint64_t code_len,
    const uint8_t *msg_en_ptr, uint64_t msg_en_len,
    const uint8_t *msg_th_ptr, uint64_t msg_th_len,
    const uint8_t *file_ptr, uint64_t file_len,
    uint32_t line, uint32_t col,
    uint64_t byte_start, uint64_t byte_end
) {
    int th = vex_use_thai();
    const uint8_t *msg_ptr = th ? msg_th_ptr : msg_en_ptr;
    uint64_t msg_len = th ? msg_th_len : msg_en_len;
    fprintf(stderr, "error[%.*s]: %.*s\n  --> %.*s:%u:%u (bytes %llu..%llu)\n",
        (int)code_len, (const char *)code_ptr,
        (int)msg_len, (const char *)msg_ptr,
        (int)file_len, (const char *)file_ptr,
        (unsigned)line, (unsigned)col,
        (unsigned long long)byte_start, (unsigned long long)byte_end);
    fflush(stderr);
    exit(1);
}

uint8_t __vex_panicked(void) {
    return 0;
}

#define VEX_MAX_PROP_TRACE 15

typedef struct {
    const uint8_t *file_ptr;
    uint64_t file_len;
    uint32_t line;
    uint32_t col;
    uint8_t kind;
} vex_err_trace_frame_t;

static uint8_t g_err_has_origin = 0;
static vex_err_trace_frame_t g_err_origin;
static vex_err_trace_frame_t g_err_prop[VEX_MAX_PROP_TRACE];
static uint32_t g_err_head = 0;
static uint32_t g_err_len = 0;
static uint32_t g_err_dropped = 0;

void __vex_err_trace_clear(void) {
    g_err_has_origin = 0;
    g_err_head = 0;
    g_err_len = 0;
    g_err_dropped = 0;
}

void __vex_err_trace_push(
    const uint8_t *file_ptr, uint64_t file_len,
    uint32_t line, uint32_t col, uint8_t kind
) {
    vex_err_trace_frame_t f;
    f.file_ptr = file_ptr;
    f.file_len = file_len;
    f.line = line;
    f.col = col;
    f.kind = kind;
    if (kind == 0) {
        g_err_origin = f;
        g_err_has_origin = 1;
        g_err_head = 0;
        g_err_len = 0;
        g_err_dropped = 0;
    } else if (g_err_len < VEX_MAX_PROP_TRACE) {
        g_err_prop[(g_err_head + g_err_len) % VEX_MAX_PROP_TRACE] = f;
        g_err_len += 1;
    } else {
        g_err_prop[g_err_head] = f;
        g_err_head = (g_err_head + 1) % VEX_MAX_PROP_TRACE;
        g_err_dropped += 1;
    }
}

void __vex_err_trace_report(void) {
    int th = vex_use_thai();
    if (th) {
        fprintf(stderr, "error[E0910]: ฟังก์ชัน `main` คืนค่า `Err` ที่ยังไม่ได้จัดการ\n");
    } else {
        fprintf(stderr, "error[E0910]: unhandled `Err` returned from `main`\n");
    }
    if (g_err_has_origin) {
        fprintf(stderr, "  at %.*s:%u:%u (Err)\n",
            (int)g_err_origin.file_len, (const char *)g_err_origin.file_ptr,
            (unsigned)g_err_origin.line, (unsigned)g_err_origin.col);
    }
    if (g_err_dropped > 0) {
        if (th) {
            fprintf(stderr, "  ... (ละเว้นเฟรมเก่ากว่า %u เฟรม)\n", (unsigned)g_err_dropped);
        } else {
            fprintf(stderr, "  ... (%u older frames dropped)\n", (unsigned)g_err_dropped);
        }
    }
    for (uint32_t i = 0; i < g_err_len; i++) {
        vex_err_trace_frame_t f = g_err_prop[(g_err_head + i) % VEX_MAX_PROP_TRACE];
        const char *label = (f.kind == 0) ? "Err" : "?";
        fprintf(stderr, "  at %.*s:%u:%u (%s)\n",
            (int)f.file_len, (const char *)f.file_ptr,
            (unsigned)f.line, (unsigned)f.col, label);
    }
    fflush(stderr);
}

typedef struct {
    uint8_t *buf;
    uint64_t cap;
    uint64_t used;
    uint64_t peak;
    uint32_t region_id;
    uint8_t zero_on_free;
} vex_arena_t;

static int vex_trace_arena_enabled(void) {
    const char *env = getenv("VEX_TRACE_ARENA");
    return (env != NULL && strcmp(env, "1") == 0);
}

static void vex_trace_arena_event(
    const char *event,
    uint32_t region_id,
    const uint8_t *file_ptr, uint64_t file_len,
    uint32_t line, uint32_t col,
    uint64_t cap, uint64_t used, uint64_t peak,
    uint8_t zero_on_free
) {
    if (!vex_trace_arena_enabled()) return;
    fprintf(stderr,
        "{\"event\":\"%s\",\"region_id\":%u,\"file\":\"%.*s\",\"line\":%u,\"col\":%u,"
        "\"capacity_bytes\":%llu,\"used_bytes\":%llu,\"peak_bytes\":%llu,\"zero_on_free\":%s}\n",
        event,
        (unsigned)region_id,
        (int)file_len, (const char *)file_ptr,
        (unsigned)line, (unsigned)col,
        (unsigned long long)cap,
        (unsigned long long)used,
        (unsigned long long)peak,
        zero_on_free ? "true" : "false"
    );
    fflush(stderr);
}

static uint64_t vex_align_up_u64(uint64_t off, uint64_t align) {
    uint64_t a = align == 0 ? 1 : align;
    uint64_t rem = off % a;
    if (rem == 0) return off;
    uint64_t add = a - rem;
    if (off > UINT64_MAX - add) return UINT64_MAX;
    return off + add;
}

void *__vex_arena_enter(
    uint32_t region_id, uint64_t cap, uint8_t zero_on_free,
    const uint8_t *file_ptr, uint64_t file_len, uint32_t line, uint32_t col
) {
    vex_arena_t *a = (vex_arena_t *)calloc(1, sizeof(vex_arena_t));
    if (a == NULL) return NULL;
    size_t alloc_cap = (cap == 0) ? 1 : (size_t)cap;
    a->buf = (uint8_t *)calloc(1, alloc_cap);
    if (a->buf == NULL) {
        free(a);
        return NULL;
    }
    a->cap = cap;
    a->used = 0;
    a->peak = 0;
    a->region_id = region_id;
    a->zero_on_free = zero_on_free;
    vex_trace_arena_event("arena_enter", region_id, file_ptr, file_len, line, col, cap, 0, 0, zero_on_free);
    return a;
}

uint8_t *__vex_arena_alloc(
    void *handle, uint64_t count, uint64_t elem_size, uint64_t elem_align,
    const uint8_t *file_ptr, uint64_t file_len, uint32_t line, uint32_t col
) {
    if (handle == NULL) return NULL;
    vex_arena_t *a = (vex_arena_t *)handle;
    if (elem_size != 0 && count > UINT64_MAX / elem_size) return NULL;
    uint64_t total = count * elem_size;
    uint64_t start = vex_align_up_u64(a->used, elem_align);
    if (start == UINT64_MAX || start > a->cap || total > a->cap - start) return NULL;
    a->used = start + total;
    if (a->used > a->peak) a->peak = a->used;
    vex_trace_arena_event("arena_alloc", a->region_id, file_ptr, file_len, line, col, a->cap, a->used, a->peak, a->zero_on_free);
    return a->buf + start;
}

uint8_t *__vex_arena_copy_str(
    void *handle, const uint8_t *src_ptr, uint64_t src_len,
    const uint8_t *file_ptr, uint64_t file_len, uint32_t line, uint32_t col
) {
    if (handle == NULL) return NULL;
    if (src_len == UINT64_MAX) return NULL;
    uint64_t needed = src_len + 1;
    uint8_t *dst = __vex_arena_alloc(handle, needed, 1, 1, file_ptr, file_len, line, col);
    if (dst == NULL) return NULL;
    if (src_ptr != NULL && src_len > 0) {
        memcpy(dst, src_ptr, (size_t)src_len);
    }
    dst[src_len] = 0;
    return dst;
}

void __vex_arena_exit(
    void *handle, uint32_t region_id, uint8_t zero_on_free,
    const uint8_t *file_ptr, uint64_t file_len, uint32_t line, uint32_t col
) {
    if (handle == NULL) return;
    vex_arena_t *a = (vex_arena_t *)handle;
    if (zero_on_free && a->buf != NULL) {
        volatile uint8_t *vp = (volatile uint8_t *)a->buf;
        for (uint64_t i = 0; i < a->peak; i++) {
            vp[i] = 0;
        }
        vex_trace_arena_event("arena_zero_wipe", region_id, file_ptr, file_len, line, col, a->cap, a->used, a->peak, 1);
    }
    vex_trace_arena_event("arena_free", region_id, file_ptr, file_len, line, col, a->cap, a->used, a->peak, zero_on_free);
    free(a->buf);
    free(a);
}

void __vex_test_fail(
    const uint8_t *msg_ptr, uint64_t msg_len,
    const uint8_t *file_ptr, uint64_t file_len,
    uint32_t line, uint32_t col
) {
    fprintf(stderr, "test failed at %.*s:%u:%u: %.*s\n",
        (int)file_len, (const char *)file_ptr,
        (unsigned)line, (unsigned)col,
        (int)msg_len, (const char *)msg_ptr);
    fflush(stderr);
    exit(1);
}

void __vex_trace_event(
    uint8_t kind,
    const uint8_t *func_ptr, uint64_t func_len,
    uint32_t block_id,
    const uint8_t *file_ptr, uint64_t file_len,
    uint32_t line, uint32_t col
) {
    (void)kind;
    (void)func_ptr;
    (void)func_len;
    (void)block_id;
    (void)file_ptr;
    (void)file_len;
    (void)line;
    (void)col;
}

/* อยู่ใน rt/vexrt.zig */
extern uint8_t __vex_text_is_valid_utf8(const uint8_t *p, uint64_t len);
uint8_t __vex_io_read_line(const uint8_t **out_p, uint64_t *out_l) {
    size_t cap = 256;
    size_t len = 0;
    uint8_t *buf = (uint8_t *)malloc(cap);
    if (!buf) {
        static const char e[] = "out of memory";
        if (out_p) *out_p = (const uint8_t *)e;
        if (out_l) *out_l = 13;
        return 1;
    }
    int ch = EOF;
    for (;;) {
        ch = fgetc(stdin);
        if (ch == EOF || ch == '\n') break;
        if (len == cap) {
            if (cap > ((size_t)-1) / 2) {
                free(buf);
                static const char e[] = "line too long";
                if (out_p) *out_p = (const uint8_t *)e;
                if (out_l) *out_l = 13;
                return 1;
            }
            size_t next_cap = cap * 2;
            uint8_t *nbuf = (uint8_t *)realloc(buf, next_cap);
            if (!nbuf) {
                free(buf);
                static const char e[] = "out of memory";
                if (out_p) *out_p = (const uint8_t *)e;
                if (out_l) *out_l = 13;
                return 1;
            }
            buf = nbuf;
            cap = next_cap;
        }
        buf[len++] = (uint8_t)ch;
    }
    if (len == 0 && ch == EOF) {
        free(buf);
        static const char e[] = "eof";
        if (out_p) *out_p = (const uint8_t *)e;
        if (out_l) *out_l = 3;
        return 1;
    }
    if (len > 0 && buf[len - 1] == '\r') len--;
    if (!__vex_text_is_valid_utf8(buf, (uint64_t)len)) {
        free(buf);
        static const char e[] = "invalid utf-8";
        if (out_p) *out_p = (const uint8_t *)e;
        if (out_l) *out_l = 13;
        return 1;
    }
    if (out_p) *out_p = buf;
    if (out_l) *out_l = (uint64_t)len;
    return 0;
}
typedef struct { const uint8_t *ptr; uint64_t len; } vex_str_t;
void __vex_os_args(const uint8_t **out_p, uint64_t *out_l) {
    static vex_str_t *cached = NULL;
    uint64_t n = vex_argc > 0 ? (uint64_t)vex_argc : 0;
    if (cached == NULL) {
        cached = (vex_str_t *)vex_xrealloc(NULL, n, sizeof(vex_str_t));
        for (uint64_t i = 0; i < n; i++) {
            cached[i].ptr = (const uint8_t *)vex_argv[i];
            cached[i].len = (uint64_t)strlen(vex_argv[i]);
            if (!__vex_text_is_valid_utf8(cached[i].ptr, cached[i].len)) {
                vex_fatal("command-line argument is not valid UTF-8", "อาร์กิวเมนต์ของโปรแกรมไม่ใช่ UTF-8 ที่ถูกต้อง");
            }
        }
    }
    if (out_p) *out_p = (const uint8_t *)cached;
    if (out_l) *out_l = n;
}
uint8_t __vex_os_getenv(const uint8_t *kp, uint64_t kl, const uint8_t **out_p, uint64_t *out_l) {
    char *k = (char *)malloc((size_t)kl + 1);
    if (!k) return 1;
    if (kl) memcpy(k, kp, (size_t)kl);
    k[kl] = '\0';
    const char *v = getenv(k);
    free(k);
    if (!v) {
        static const char e[] = "env var not set";
        if (out_p) *out_p = (const uint8_t *)e;
        if (out_l) *out_l = 15;
        return 1;
    }
    if (out_p) *out_p = (const uint8_t *)v;
    if (out_l) *out_l = (uint64_t)strlen(v);
    return 0;
}
void __vex_os_exit(int32_t code) { exit(code); }
uint64_t __vex_clock_now_ms(void) {
    struct timespec ts;
    if (clock_gettime(CLOCK_REALTIME, &ts) != 0) {
        vex_fatal("cannot read system clock", "อ่านนาฬิกาของระบบไม่สำเร็จ");
    }
    return (uint64_t)ts.tv_sec * 1000u + (uint64_t)ts.tv_nsec / 1000000u;
}
int32_t __vex_net_tcp_connect(const uint8_t *ap, uint64_t al, const uint8_t **ep, uint64_t *el) {
    (void)ap; (void)al;
    static const char e[] = "network disabled in safe runtime";
    if (ep) *ep = (const uint8_t *)e;
    if (el) *el = sizeof(e) - 1;
    return -1;
}
"#;

/// RAII guard สำหรับลบโฟลเดอร์ชั่วคราวหลัง link เสร็จ (หรือล้มเหลว)
struct TempDirGuard {
    path: PathBuf,
}

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

/// คอมไพล์ `IrModule<Verified>` เป็นไบต์ของ ELF object (`.o`) พร้อม `.debug_line`
pub(crate) fn compile_object(ir: &IrModule<Verified>) -> Result<Vec<u8>, Box<Diagnostic>> {
    let main_fn = find_main_func(ir)?;
    let main_ret = main_fn.ret;
    let main_ir_id = main_fn.id;

    let mut flag_builder = settings::builder();
    let opt_level = match ir.profile() {
        BuildProfile::Dev => "none",
        BuildProfile::Release => "speed",
    };
    flag_builder.set("opt_level", opt_level).map_err(|e| {
        backend_err(
            ir.span(),
            format!("invalid Cranelift flag: {e}"),
            format!("ตั้งค่า Cranelift flag ไม่สำเร็จ: {e}"),
        )
    })?;
    // จำเป็นสำหรับ Linux linker ที่เปิด PIE โดยค่าเริ่มต้น
    flag_builder.set("is_pic", "true").map_err(|e| {
        backend_err(
            ir.span(),
            format!("invalid Cranelift flag: {e}"),
            format!("ตั้งค่า Cranelift flag ไม่สำเร็จ: {e}"),
        )
    })?;

    let isa_builder = cranelift_native::builder().map_err(|e| {
        backend_err(
            ir.span(),
            format!("host machine is not supported by Cranelift: {e}"),
            format!("Cranelift ไม่รองรับสถาปัตยกรรมของเครื่องนี้: {e}"),
        )
    })?;
    let isa = isa_builder
        .finish(settings::Flags::new(flag_builder))
        .map_err(|e| {
            backend_err(
                ir.span(),
                format!("failed to create host TargetISA: {e}"),
                format!("สร้าง TargetISA ของเครื่องไม่สำเร็จ: {e}"),
            )
        })?;

    let obj_builder = ObjectBuilder::new(
        isa,
        ir.package().to_string(),
        cranelift_module::default_libcall_names(),
    )
    .map_err(|e| {
        backend_err(
            ir.span(),
            format!("failed to create object builder: {e}"),
            format!("สร้าง object builder ไม่สำเร็จ: {e}"),
        )
    })?;
    let mut module = ObjectModule::new(obj_builder);

    type RawLineRecord = (ClFuncId, u32, String, Vec<(u32, u32)>);
    let mut raw_lines: Vec<RawLineRecord> = Vec::new();
    let func_ids = lower_module(
        &mut module,
        ir,
        false,
        |cl_id, ctx: &Context, file: &str| {
            if let Some(compiled) = ctx.compiled_code() {
                let code_len = u32::try_from(compiled.code_buffer().len()).unwrap_or(0);
                let mut entries = Vec::new();
                for loc in compiled.buffer.get_srclocs_sorted() {
                    let line = loc.loc.bits();
                    if line != 0 && line != u32::MAX {
                        entries.push((loc.start, line));
                    }
                }
                if !entries.is_empty() {
                    raw_lines.push((cl_id, code_len, file.to_string(), entries));
                }
            }
        },
    )?;

    let Some(&main_cl_id) = func_ids.get(&main_ir_id) else {
        return Err(backend_err(
            ir.span(),
            "internal error: lowered `main` function id missing",
            "ข้อผิดพลาดภายใน: ไม่พบ id ของฟังก์ชัน `main` หลังแปลง IR",
        ));
    };
    let _ = define_entry_wrapper(
        &mut module,
        // `main` ตัวจริงอยู่ใน C shim เพื่อรับ argc/argv ให้ `os.args()`
        "__vex_entry",
        Linkage::Export,
        main_cl_id,
        main_ret,
        ir,
    )?;

    let mut product = module.finish();
    let mut sym_lines: Vec<FuncLineInfo> = Vec::with_capacity(raw_lines.len());
    let mut seen_ids: BTreeMap<ClFuncId, ()> = BTreeMap::new();
    for (cl_id, code_len, file, entries) in raw_lines {
        if seen_ids.insert(cl_id, ()).is_some() {
            continue;
        }
        let symbol_id = product.function_symbol(cl_id);
        sym_lines.push(FuncLineInfo {
            symbol_id,
            code_len,
            file,
            entries,
        });
    }
    dwarf::emit_debug_line(&mut product.object, &sym_lines);

    product.emit().map_err(|e| {
        backend_err(
            ir.span(),
            format!("failed to emit object file: {e}"),
            format!("สร้างไบต์ของไฟล์ object ไม่สำเร็จ: {e}"),
        )
    })
}

/// สร้าง native executable ที่ `output_path` ด้วย `cc`
pub(crate) fn build_executable(
    ir: &IrModule<Verified>,
    output_path: &Path,
    lang: Lang,
) -> Result<(), Box<Diagnostic>> {
    let obj_bytes = compile_object(ir)?;

    let tmp_dir = std::env::temp_dir().join(format!(
        "vex_build_{}_{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos())
    ));
    std::fs::create_dir_all(&tmp_dir).map_err(|e| {
        Box::new(Diagnostic {
            code: "E0402",
            kind: "linker_failed",
            severity: Severity::Error,
            span: Some(ir.span().clone()),
            message_en: format!("failed to create temporary build directory: {e}"),
            message_th: format!("สร้างโฟลเดอร์ชั่วคราวสำหรับ link ไม่สำเร็จ: {e}"),
            suggested_edits: Vec::new(),
        })
    })?;
    let _guard = TempDirGuard {
        path: tmp_dir.clone(),
    };

    let obj_path = tmp_dir.join("module.o");
    let rt_path = tmp_dir.join("vex_rt.c");
    let lib_path = tmp_dir.join("libvexrt.a");
    std::fs::write(&obj_path, &obj_bytes).map_err(|e| {
        Box::new(Diagnostic {
            code: "E0402",
            kind: "linker_failed",
            severity: Severity::Error,
            span: Some(ir.span().clone()),
            message_en: format!("failed to write object file: {e}"),
            message_th: format!("เขียนไฟล์ object ชั่วคราวไม่สำเร็จ: {e}"),
            suggested_edits: Vec::new(),
        })
    })?;
    std::fs::write(&lib_path, crate::runtime::STATIC_LIB)
        .and_then(|()| std::fs::write(&rt_path, C_RUNTIME_SHIM))
        .map_err(|e| {
            Box::new(Diagnostic {
                code: "E0402",
                kind: "linker_failed",
                severity: Severity::Error,
                span: Some(ir.span().clone()),
                message_en: format!("failed to write runtime shim: {e}"),
                message_th: format!("เขียนไฟล์ runtime shim ไม่สำเร็จ: {e}"),
                suggested_edits: Vec::new(),
            })
        })?;

    let default_th = if lang == Lang::Th { "1" } else { "0" };
    let output = Command::new("cc")
        .arg("-g")
        .arg("-std=c99")
        .arg(format!("-DVEX_DEFAULT_LANG_TH={default_th}"))
        .arg(&obj_path)
        .arg(&rt_path)
        .arg(&lib_path)
        .arg("-o")
        .arg(output_path)
        .output()
        .map_err(|e| {
            Box::new(Diagnostic {
                code: "E0402",
                kind: "linker_failed",
                severity: Severity::Error,
                span: Some(ir.span().clone()),
                message_en: format!("failed to invoke linker `cc`: {e}"),
                message_th: format!("เรียก linker `cc` ไม่สำเร็จ: {e}"),
                suggested_edits: Vec::new(),
            })
        })?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(Box::new(Diagnostic {
            code: "E0402",
            kind: "linker_failed",
            severity: Severity::Error,
            span: Some(ir.span().clone()),
            message_en: format!("linker `cc` failed: {}", stderr.trim()),
            message_th: format!("linker `cc` ทำงานล้มเหลว: {}", stderr.trim()),
            suggested_edits: Vec::new(),
        }));
    }
    Ok(())
}
