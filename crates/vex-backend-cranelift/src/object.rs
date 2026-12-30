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

/// C99 runtime shim สำหรับ native executable (`__vex_panic`, `__vex_dbg_*`, `__vex_str_eq`)
const C_RUNTIME_SHIM: &str = r#"#define _POSIX_C_SOURCE 200809L
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>
#include "vex_text_tables.h"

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
static uint64_t vex_grow_cap(uint64_t cap) {
    if (cap > UINT64_MAX / 2) vex_oom();
    return cap * 2;
}
static void vex_write_err(uint8_t *out, const char *msg) {
    uint64_t p = (uint64_t)(uintptr_t)msg, l = (uint64_t)strlen(msg);
    memcpy(out, &p, 8);
    memcpy(out + 8, &l, 8);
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

uint8_t __vex_str_eq(const uint8_t *p1, uint64_t l1, const uint8_t *p2, uint64_t l2) {
    if (l1 != l2) return 0;
    if (l1 == 0) return 1;
    if (p1 == NULL || p2 == NULL) return 0;
    return memcmp(p1, p2, (size_t)l1) == 0 ? 1 : 0;
}

static void vex_dbg_header(
    const uint8_t *file_ptr, uint64_t file_len,
    uint32_t line, uint32_t col,
    const uint8_t *label_ptr, uint64_t label_len
) {
    fprintf(stderr, "[%.*s:%u:%u] %.*s = ",
        (int)file_len, (const char *)file_ptr,
        (unsigned)line, (unsigned)col,
        (int)label_len, (const char *)label_ptr);
}

static void vex_dbg_footer(const uint8_t *ty_ptr, uint64_t ty_len) {
    fprintf(stderr, " (%.*s)\n", (int)ty_len, (const char *)ty_ptr);
    fflush(stderr);
}

void __vex_dbg_i64(
    const uint8_t *fp, uint64_t fl, uint32_t line, uint32_t col,
    const uint8_t *lp, uint64_t ll, const uint8_t *tp, uint64_t tl, int64_t val
) {
    vex_dbg_header(fp, fl, line, col, lp, ll);
    fprintf(stderr, "%lld", (long long)val);
    vex_dbg_footer(tp, tl);
}

void __vex_dbg_u64(
    const uint8_t *fp, uint64_t fl, uint32_t line, uint32_t col,
    const uint8_t *lp, uint64_t ll, const uint8_t *tp, uint64_t tl, uint64_t val
) {
    vex_dbg_header(fp, fl, line, col, lp, ll);
    fprintf(stderr, "%llu", (unsigned long long)val);
    vex_dbg_footer(tp, tl);
}

/* รูปแบบทศนิยมของ `std/io` และ `dbg` (D-031) · ขั้นตอนเดียวกับ `float_fmt.rs` ทุกข้อ แก้ที่ใดต้องแก้ทั้งสองที่ */
#define VEX_SCALAR_MAX 48
static size_t vex_format_float(char *out, double val, int single) {
    size_t len = 0;
    if (val != val) { memcpy(out, "NaN", 3); return 3; }
    uint64_t bits;
    memcpy(&bits, &val, sizeof(bits));
    if (bits >> 63) { out[len++] = '-'; val = -val; }
    if (val > 1.7976931348623157e308) { memcpy(out + len, "inf", 3); return len + 3; }
    char sci[40];
    for (int precision = 0; precision < 17; precision++) {
        snprintf(sci, sizeof(sci), "%.*e", precision, val);
        double back = single ? (double)strtof(sci, NULL) : strtod(sci, NULL);
        if (back == val) break;
    }
    char digits[20];
    int n = 0;
    const char *p = sci;
    for (; *p != 'e' && *p != '\0'; p++) {
        if (*p >= '0' && *p <= '9' && n < (int)sizeof(digits)) digits[n++] = *p;
    }
    int exp = *p == 'e' ? atoi(p + 1) : 0;
    if (exp < -4 || exp >= 16) {
        out[len++] = digits[0];
        if (n > 1) {
            out[len++] = '.';
            memcpy(out + len, digits + 1, (size_t)(n - 1));
            len += (size_t)(n - 1);
        }
        return len + (size_t)snprintf(out + len, VEX_SCALAR_MAX - len, "e%c%02d", exp < 0 ? '-' : '+', exp < 0 ? -exp : exp);
    }
    if (exp < 0) {
        out[len++] = '0';
        out[len++] = '.';
        for (int i = 1; i < -exp; i++) out[len++] = '0';
        memcpy(out + len, digits, (size_t)n);
        return len + (size_t)n;
    }
    for (int i = 0; i <= exp; i++) out[len++] = i < n ? digits[i] : '0';
    out[len++] = '.';
    if (n > exp + 1) {
        memcpy(out + len, digits + exp + 1, (size_t)(n - exp - 1));
        return len + (size_t)(n - exp - 1);
    }
    out[len++] = '0';
    return len;
}

/* kind: 0 = unsigned, 1 = signed, 2 = bool, 3 = f64, 4 = f32 · ทศนิยมส่งมาเป็นบิตของ f64 เสมอ (ตรงกับ `format_scalar`) */
static size_t vex_format_scalar(char *out, uint64_t bits, uint64_t kind) {
    if (kind >= 3) {
        double val;
        memcpy(&val, &bits, sizeof(val));
        return vex_format_float(out, val, kind == 4);
    }
    if (kind == 2) return (size_t)snprintf(out, VEX_SCALAR_MAX, "%s", bits ? "true" : "false");
    if (kind == 1) return (size_t)snprintf(out, VEX_SCALAR_MAX, "%lld", (long long)(int64_t)bits);
    return (size_t)snprintf(out, VEX_SCALAR_MAX, "%llu", (unsigned long long)bits);
}

static void vex_put_float(FILE *out, double val, int single) {
    char text[VEX_SCALAR_MAX];
    fwrite(text, 1, vex_format_float(text, val, single), out);
}

void __vex_dbg_f64(
    const uint8_t *fp, uint64_t fl, uint32_t line, uint32_t col,
    const uint8_t *lp, uint64_t ll, const uint8_t *tp, uint64_t tl, double val
) {
    vex_dbg_header(fp, fl, line, col, lp, ll);
    vex_put_float(stderr, val, tl == 3 && memcmp(tp, "f32", 3) == 0);
    vex_dbg_footer(tp, tl);
}

void __vex_dbg_bool(
    const uint8_t *fp, uint64_t fl, uint32_t line, uint32_t col,
    const uint8_t *lp, uint64_t ll, const uint8_t *tp, uint64_t tl, uint8_t val
) {
    vex_dbg_header(fp, fl, line, col, lp, ll);
    fprintf(stderr, "%s", val ? "true" : "false");
    vex_dbg_footer(tp, tl);
}

void __vex_dbg_str(
    const uint8_t *fp, uint64_t fl, uint32_t line, uint32_t col,
    const uint8_t *lp, uint64_t ll, const uint8_t *tp, uint64_t tl,
    const uint8_t *vp, uint64_t vl
) {
    vex_dbg_header(fp, fl, line, col, lp, ll);
    fprintf(stderr, "\"%.*s\"", (int)vl, (const char *)vp);
    vex_dbg_footer(tp, tl);
}

void __vex_dbg_ptr(
    const uint8_t *fp, uint64_t fl, uint32_t line, uint32_t col,
    const uint8_t *lp, uint64_t ll, const uint8_t *tp, uint64_t tl, uint64_t val
) {
    vex_dbg_header(fp, fl, line, col, lp, ll);
    fprintf(stderr, "0x%llx", (unsigned long long)val);
    vex_dbg_footer(tp, tl);
}

void __vex_dbg_struct(
    const uint8_t *fp, uint64_t fl, uint32_t line, uint32_t col,
    const uint8_t *lp, uint64_t ll, const uint8_t *tp, uint64_t tl
) {
    vex_dbg_header(fp, fl, line, col, lp, ll);
    fprintf(stderr, "<struct>");
    vex_dbg_footer(tp, tl);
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

/* ค่าหนึ่งตัวของ `arena_str(a, b, ...)`; kind 5 = str (a = ptr, b = len) นอกนั้นดู `vex_format_scalar` */
typedef struct {
    uint64_t a;
    uint64_t b;
    uint64_t kind;
} vex_text_part_t;

static const char *vex_text_part_bytes(const vex_text_part_t *part, char *scratch, uint64_t *len) {
    if (part->kind == 5) {
        *len = part->a ? part->b : 0;
        return (const char *)(uintptr_t)part->a;
    }
    *len = vex_format_scalar(scratch, part->a, part->kind);
    return scratch;
}

uint8_t *__vex_arena_concat(
    void *handle, const vex_text_part_t *parts, uint64_t count, uint64_t *out_len,
    const uint8_t *file_ptr, uint64_t file_len, uint32_t line, uint32_t col
) {
    if (handle == NULL || parts == NULL || out_len == NULL || count == 0) return NULL;
    char scratch[VEX_SCALAR_MAX];
    uint64_t total = 0;
    uint64_t len = 0;
    for (uint64_t i = 0; i < count; i++) {
        (void)vex_text_part_bytes(&parts[i], scratch, &len);
        if (len >= UINT64_MAX - total) return NULL;
        total += len;
    }
    uint8_t *dst = __vex_arena_alloc(handle, total + 1, 1, 1, file_ptr, file_len, line, col);
    if (dst == NULL) return NULL;
    uint64_t pos = 0;
    for (uint64_t i = 0; i < count; i++) {
        const char *src = vex_text_part_bytes(&parts[i], scratch, &len);
        if (len > 0) memcpy(dst + pos, src, (size_t)len);
        pos += len;
    }
    dst[pos] = 0;
    *out_len = total;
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

typedef struct {
    const uint8_t *file_ptr;
    uint64_t file_len;
    uint32_t line;
    uint32_t col;
} vex_slot_origin_t;

typedef struct {
    uint8_t occupied;
    uint32_t generation;
    vex_slot_origin_t created_at;
    vex_slot_origin_t removed_at;
} vex_slot_meta_t;

typedef struct {
    uint8_t *data;
    vex_slot_meta_t *slots;
    uint32_t *free_list;
    uint32_t free_len;
    uint32_t cap;
    uint64_t len;
    size_t stride;
    size_t elem_size;
    uint8_t zero_on_free;
} vex_slotmap_t;

static void vex_wipe_bytes(uint8_t *buf, size_t n) {
    volatile uint8_t *vp = (volatile uint8_t *)buf;
    for (size_t i = 0; i < n; i++) {
        vp[i] = 0;
    }
}

void *__vex_slotmap_new(uint64_t cap, uint64_t elem_size, uint64_t elem_align, uint8_t zero_on_free) {
    if (cap == 0) cap = 1;
    if (cap > (uint64_t)UINT32_MAX) return NULL;
    uint32_t c = (uint32_t)cap;
    size_t esz = (size_t)elem_size;
    size_t eal = (elem_align == 0) ? 1 : (size_t)elem_align;
    size_t rem = esz % eal;
    size_t stride = (rem == 0) ? esz : (esz + (eal - rem));
    if (stride == 0) stride = 1;
    if ((size_t)c > SIZE_MAX / stride) return NULL;

    vex_slotmap_t *sm = (vex_slotmap_t *)calloc(1, sizeof(vex_slotmap_t));
    if (sm == NULL) return NULL;
    sm->data = (uint8_t *)calloc((size_t)c, stride);
    sm->slots = (vex_slot_meta_t *)calloc((size_t)c, sizeof(vex_slot_meta_t));
    sm->free_list = (uint32_t *)calloc((size_t)c, sizeof(uint32_t));
    if (sm->data == NULL || sm->slots == NULL || sm->free_list == NULL) {
        free(sm->data);
        free(sm->slots);
        free(sm->free_list);
        free(sm);
        return NULL;
    }
    for (uint32_t i = 0; i < c; i++) {
        sm->slots[i].generation = 1;
        sm->free_list[i] = c - 1 - i;
    }
    sm->free_len = c;
    sm->cap = c;
    sm->len = 0;
    sm->stride = stride;
    sm->elem_size = esz;
    sm->zero_on_free = zero_on_free;
    return sm;
}

uint64_t __vex_slotmap_insert(
    void *map, const uint8_t *val_ptr,
    const uint8_t *file_ptr, uint64_t file_len, uint32_t line, uint32_t col
) {
    if (map == NULL) return 0;
    vex_slotmap_t *sm = (vex_slotmap_t *)map;
    if (sm->free_len == 0) return 0;
    sm->free_len -= 1;
    uint32_t idx = sm->free_list[sm->free_len];
    if (sm->elem_size > 0 && val_ptr != NULL) {
        memcpy(sm->data + (size_t)idx * sm->stride, val_ptr, sm->elem_size);
    }
    vex_slot_meta_t *m = &sm->slots[idx];
    m->occupied = 1;
    m->created_at.file_ptr = file_ptr;
    m->created_at.file_len = file_len;
    m->created_at.line = line;
    m->created_at.col = col;
    m->removed_at.file_ptr = NULL;
    m->removed_at.file_len = 0;
    m->removed_at.line = 0;
    m->removed_at.col = 0;
    sm->len += 1;
    return ((uint64_t)m->generation << 32) | (uint64_t)idx;
}

uint8_t __vex_slotmap_remove(
    void *map, uint64_t handle,
    const uint8_t *file_ptr, uint64_t file_len, uint32_t line, uint32_t col
) {
    if (map == NULL) return 0;
    vex_slotmap_t *sm = (vex_slotmap_t *)map;
    uint32_t idx = (uint32_t)(handle & 0xffffffffULL);
    uint32_t gen = (uint32_t)(handle >> 32);
    if (idx >= sm->cap) return 0;
    vex_slot_meta_t *m = &sm->slots[idx];
    if (!m->occupied || m->generation != gen) return 0;
    if (sm->zero_on_free && sm->elem_size > 0) {
        vex_wipe_bytes(sm->data + (size_t)idx * sm->stride, sm->elem_size);
    }
    m->occupied = 0;
    m->generation = (m->generation + 1U == 0U) ? 1U : (m->generation + 1U);
    m->removed_at.file_ptr = file_ptr;
    m->removed_at.file_len = file_len;
    m->removed_at.line = line;
    m->removed_at.col = col;
    sm->free_list[sm->free_len] = idx;
    sm->free_len += 1;
    sm->len -= 1;
    return 1;
}

uint8_t __vex_slotmap_get(
    void *map, uint64_t handle, uint8_t *out_ptr, uint8_t is_dev,
    const uint8_t *file_ptr, uint64_t file_len,
    uint32_t line, uint32_t col, uint64_t byte_start, uint64_t byte_end
) {
    if (map == NULL) return 0;
    vex_slotmap_t *sm = (vex_slotmap_t *)map;
    uint32_t idx = (uint32_t)(handle & 0xffffffffULL);
    uint32_t gen = (uint32_t)(handle >> 32);
    if (idx < sm->cap) {
        vex_slot_meta_t *m = &sm->slots[idx];
        if (m->occupied && m->generation == gen) {
            if (sm->elem_size > 0 && out_ptr != NULL) {
                memcpy(out_ptr, sm->data + (size_t)idx * sm->stride, sm->elem_size);
            }
            return 1;
        }
    }
    if (!is_dev) return 0;

    if (idx < sm->cap) {
        vex_slot_meta_t *m = &sm->slots[idx];
        int th = vex_use_thai();
        if (th) {
            fprintf(stderr,
                "error[E0911]: เข้าถึง Handle ของ SlotMap ที่ถูกลบไปแล้ว "
                "(index=%u, handle_gen=%u, current_gen=%u, created_at %.*s:%u:%u, removed_at %.*s:%u:%u)\n"
                "  --> %.*s:%u:%u (bytes %llu..%llu)\n",
                (unsigned)idx, (unsigned)gen, (unsigned)m->generation,
                (int)m->created_at.file_len, (const char *)(m->created_at.file_ptr ? m->created_at.file_ptr : (const uint8_t *)""),
                (unsigned)m->created_at.line, (unsigned)m->created_at.col,
                (int)m->removed_at.file_len, (const char *)(m->removed_at.file_ptr ? m->removed_at.file_ptr : (const uint8_t *)""),
                (unsigned)m->removed_at.line, (unsigned)m->removed_at.col,
                (int)file_len, (const char *)file_ptr,
                (unsigned)line, (unsigned)col,
                (unsigned long long)byte_start, (unsigned long long)byte_end);
        } else {
            fprintf(stderr,
                "error[E0911]: stale SlotMap handle "
                "(index=%u, handle_gen=%u, current_gen=%u, created_at %.*s:%u:%u, removed_at %.*s:%u:%u)\n"
                "  --> %.*s:%u:%u (bytes %llu..%llu)\n",
                (unsigned)idx, (unsigned)gen, (unsigned)m->generation,
                (int)m->created_at.file_len, (const char *)(m->created_at.file_ptr ? m->created_at.file_ptr : (const uint8_t *)""),
                (unsigned)m->created_at.line, (unsigned)m->created_at.col,
                (int)m->removed_at.file_len, (const char *)(m->removed_at.file_ptr ? m->removed_at.file_ptr : (const uint8_t *)""),
                (unsigned)m->removed_at.line, (unsigned)m->removed_at.col,
                (int)file_len, (const char *)file_ptr,
                (unsigned)line, (unsigned)col,
                (unsigned long long)byte_start, (unsigned long long)byte_end);
        }
    } else {
        fprintf(stderr,
            "error[E0911]: out-of-bounds SlotMap handle (index=%u, cap=%u)\n"
            "  --> %.*s:%u:%u (bytes %llu..%llu)\n",
            (unsigned)idx, (unsigned)sm->cap,
            (int)file_len, (const char *)file_ptr,
            (unsigned)line, (unsigned)col,
            (unsigned long long)byte_start, (unsigned long long)byte_end);
    }
    fflush(stderr);
    exit(1);
}

uint64_t __vex_slotmap_len(void *map) {
    if (map == NULL) return 0;
    return ((vex_slotmap_t *)map)->len;
}

void __vex_slotmap_free(void *map) {
    if (map == NULL) return;
    vex_slotmap_t *sm = (vex_slotmap_t *)map;
    if (sm->zero_on_free && sm->data != NULL) {
        vex_wipe_bytes(sm->data, (size_t)sm->cap * sm->stride);
    }
    free(sm->data);
    free(sm->slots);
    free(sm->free_list);
    free(sm);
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

uint64_t __vex_text_byte_len(const uint8_t *p, uint64_t len) { (void)p; return len; }
uint64_t __vex_text_cp_count(const uint8_t *p, uint64_t len) {
    uint64_t n = 0;
    for (uint64_t i = 0; i < len; i++) { if ((p[i] & 0xC0) != 0x80) n++; }
    return n;
}
static int vex_is_grapheme_ext(uint32_t cp) {
    for (size_t i = 0; i < sizeof(VEX_GRAPHEME_EXT) / sizeof(VEX_GRAPHEME_EXT[0]); i++) {
        if (cp >= VEX_GRAPHEME_EXT[i].lo && cp <= VEX_GRAPHEME_EXT[i].hi) return 1;
    }
    return 0;
}
static uint32_t vex_utf8_next(const uint8_t *p, uint64_t len, uint64_t *pos) {
    uint64_t i = *pos;
    if (i >= len) return 0;
    uint8_t b0 = p[i];
    if (b0 < 0x80) { *pos = i + 1; return b0; }
    if ((b0 & 0xE0) == 0xC0 && i + 1 < len) { *pos = i + 2; return ((uint32_t)(b0 & 0x1F) << 6) | (p[i+1] & 0x3F); }
    if ((b0 & 0xF0) == 0xE0 && i + 2 < len) { *pos = i + 3; return ((uint32_t)(b0 & 0x0F) << 12) | ((uint32_t)(p[i+1] & 0x3F) << 6) | (p[i+2] & 0x3F); }
    if ((b0 & 0xF8) == 0xF0 && i + 3 < len) { *pos = i + 4; return ((uint32_t)(b0 & 0x07) << 18) | ((uint32_t)(p[i+1] & 0x3F) << 12) | ((uint32_t)(p[i+2] & 0x3F) << 6) | (p[i+3] & 0x3F); }
    *pos = i + 1; return 0xFFFD;
}
uint64_t __vex_text_grapheme_next(const uint8_t *p, uint64_t len, uint64_t idx) {
    while (idx < len && (p[idx] & 0xC0) == 0x80) idx++;
    if (idx >= len) return len;
    uint64_t pos = idx;
    uint32_t first = vex_utf8_next(p, len, &pos);
    if (first == '\r' && pos < len && p[pos] == '\n') return pos + 1;
    int pending_zwj = first == 0x200D;
    while (pos < len) {
        uint64_t next = pos;
        uint32_t cp = vex_utf8_next(p, len, &next);
        if (!pending_zwj && !vex_is_grapheme_ext(cp)) break;
        pos = next;
        pending_zwj = cp == 0x200D;
    }
    return pos;
}
uint64_t __vex_text_grapheme_count(const uint8_t *p, uint64_t len) {
    uint64_t n = 0, i = 0;
    while (i < len) { uint64_t nx = __vex_text_grapheme_next(p, len, i); if (nx <= i) break; n++; i = nx; }
    return n;
}
static uint32_t vex_ccc(uint32_t cp) {
    for (size_t i = 0; i < sizeof(VEX_CCC) / sizeof(VEX_CCC[0]); i++) {
        if (cp >= VEX_CCC[i].lo && cp <= VEX_CCC[i].hi) return VEX_CCC[i].ccc;
    }
    return 0;
}
static uint32_t vex_compose(uint32_t base, uint32_t mark) {
    for (size_t i = 0; i < sizeof(VEX_COMPOSE) / sizeof(VEX_COMPOSE[0]); i++) {
        if (VEX_COMPOSE[i].base == base && VEX_COMPOSE[i].mark == mark) return VEX_COMPOSE[i].composed;
    }
    return 0;
}
static uint64_t vex_utf8_put(uint8_t *o, uint32_t cp) {
    if (cp < 0x80) { o[0] = (uint8_t)cp; return 1; }
    if (cp < 0x800) { o[0] = (uint8_t)(0xC0 | (cp >> 6)); o[1] = (uint8_t)(0x80 | (cp & 0x3F)); return 2; }
    if (cp < 0x10000) {
        o[0] = (uint8_t)(0xE0 | (cp >> 12)); o[1] = (uint8_t)(0x80 | ((cp >> 6) & 0x3F));
        o[2] = (uint8_t)(0x80 | (cp & 0x3F)); return 3;
    }
    o[0] = (uint8_t)(0xF0 | (cp >> 18)); o[1] = (uint8_t)(0x80 | ((cp >> 12) & 0x3F));
    o[2] = (uint8_t)(0x80 | ((cp >> 6) & 0x3F)); o[3] = (uint8_t)(0x80 | (cp & 0x3F)); return 4;
}
/* Canonical Ordering + composition แบบเดียวกับ `text_runtime::normalize_nfc`; คืน buffer ใหม่เสมอ ไม่ alias input */
void __vex_text_nfc(const uint8_t *p, uint64_t len, const uint8_t **out_p, uint64_t *out_l) {
    uint32_t *cps = (uint32_t *)vex_xrealloc(NULL, len, sizeof(uint32_t));
    uint64_t n = 0, pos = 0;
    while (pos < len) cps[n++] = vex_utf8_next(p, len, &pos);
    /* stable insertion sort ภายในช่วง combining mark ที่ติดกัน */
    for (uint64_t i = 1; i < n; i++) {
        uint32_t cp = cps[i], c = vex_ccc(cp);
        uint64_t j = i;
        while (c != 0 && j > 0 && vex_ccc(cps[j - 1]) > c) { cps[j] = cps[j - 1]; j--; }
        cps[j] = cp;
    }
    uint64_t w = 0, i = 0;
    while (i < n) {
        uint64_t base = w++;
        uint32_t last = 0;
        int starter = vex_ccc(cps[i]) == 0;
        cps[base] = cps[i++];
        while (starter && i < n) {
            uint32_t mark = cps[i], c = vex_ccc(mark), made;
            if (c == 0) break;
            i++;
            made = last < c ? vex_compose(cps[base], mark) : 0;
            if (made != 0) { cps[base] = made; } else { cps[w++] = mark; last = c; }
        }
    }
    uint8_t *out = (uint8_t *)vex_xrealloc(NULL, w, 4);
    uint64_t o = 0;
    for (uint64_t k = 0; k < w; k++) o += vex_utf8_put(out + o, cps[k]);
    free(cps);
    if (out_p) *out_p = out;
    if (out_l) *out_l = o;
}
uint8_t __vex_text_is_valid_utf8(const uint8_t *p, uint64_t len) {
    uint64_t i = 0;
    while (i < len) {
        uint8_t b = p[i];
        if (b <= 0x7F) {
            i++;
        } else if (b >= 0xC2 && b <= 0xDF) {
            if (i + 1 >= len || (p[i+1] & 0xC0) != 0x80) return 0;
            i += 2;
        } else if (b == 0xE0) {
            if (i + 2 >= len || p[i+1] < 0xA0 || p[i+1] > 0xBF || (p[i+2] & 0xC0) != 0x80) return 0;
            i += 3;
        } else if ((b >= 0xE1 && b <= 0xEC) || (b >= 0xEE && b <= 0xEF)) {
            if (i + 2 >= len || (p[i+1] & 0xC0) != 0x80 || (p[i+2] & 0xC0) != 0x80) return 0;
            i += 3;
        } else if (b == 0xED) {
            if (i + 2 >= len || p[i+1] < 0x80 || p[i+1] > 0x9F || (p[i+2] & 0xC0) != 0x80) return 0;
            i += 3;
        } else if (b == 0xF0) {
            if (i + 3 >= len || p[i+1] < 0x90 || p[i+1] > 0xBF || (p[i+2] & 0xC0) != 0x80 || (p[i+3] & 0xC0) != 0x80) return 0;
            i += 4;
        } else if (b >= 0xF1 && b <= 0xF3) {
            if (i + 3 >= len || (p[i+1] & 0xC0) != 0x80 || (p[i+2] & 0xC0) != 0x80 || (p[i+3] & 0xC0) != 0x80) return 0;
            i += 4;
        } else if (b == 0xF4) {
            if (i + 3 >= len || p[i+1] < 0x80 || p[i+1] > 0x8F || (p[i+2] & 0xC0) != 0x80 || (p[i+3] & 0xC0) != 0x80) return 0;
            i += 4;
        } else {
            return 0;
        }
    }
    return 1;
}
/* คืน 0 = Ok, 1 = Err, 2 = arena เต็ม; ตรวจทุกอย่างก่อนจองพื้นที่ */
uint8_t __vex_text_from_utf8(
    void *handle, const uint8_t *p, uint64_t len, uint64_t start, uint64_t end,
    const uint8_t *file_ptr, uint64_t file_len, uint32_t line, uint32_t col,
    const uint8_t **out_p, uint64_t *out_l
) {
    static const char bad_range[] = "byte range out of bounds";
    static const char bad_utf8[] = "invalid utf-8";
    if (start > end || end > len) {
        *out_p = (const uint8_t *)bad_range;
        *out_l = sizeof(bad_range) - 1;
        return 1;
    }
    uint64_t n = end - start;
    const uint8_t *src = n == 0 ? NULL : p + start;
    if (!__vex_text_is_valid_utf8(src, n)) {
        *out_p = (const uint8_t *)bad_utf8;
        *out_l = sizeof(bad_utf8) - 1;
        return 1;
    }
    const uint8_t *dst = __vex_arena_copy_str(handle, src, n, file_ptr, file_len, line, col);
    if (dst == NULL) return 2;
    *out_p = dst;
    *out_l = n;
    return 0;
}
void __vex_io_print_scalar(uint64_t bits, uint8_t kind, uint8_t to_stderr) {
    FILE *out = to_stderr ? stderr : stdout;
    char text[VEX_SCALAR_MAX];
    fwrite(text, 1, vex_format_scalar(text, bits, kind), out);
    fflush(out);
}
void __vex_io_print(const uint8_t *p, uint64_t len) { if (p && len) fwrite(p, 1, (size_t)len, stdout); fflush(stdout); }
void __vex_io_println(const uint8_t *p, uint64_t len) { if (p && len) fwrite(p, 1, (size_t)len, stdout); fputc('\n', stdout); fflush(stdout); }
void __vex_io_eprint(const uint8_t *p, uint64_t len) { if (p && len) fwrite(p, 1, (size_t)len, stderr); fflush(stderr); }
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
typedef struct { uint8_t *data; uint64_t len; uint64_t cap; uint64_t es; } vex_vec_t;
void *__vex_vec_new(uint64_t cap, uint64_t es, uint64_t ea) {
    (void)ea;
    vex_vec_t *v = (vex_vec_t *)vex_xrealloc(NULL, 1, sizeof(vex_vec_t));
    v->es = es ? es : 1;
    v->cap = cap ? cap : 4;
    v->len = 0;
    v->data = (uint8_t *)vex_try_realloc(NULL, v->cap, v->es);
    if (v->data == NULL) { free(v); return NULL; }
    return v;
}
void __vex_vec_push(void *vp, const uint8_t *val) {
    vex_vec_t *v = (vex_vec_t *)vp;
    if (!v || !val) return;
    if (v->len >= v->cap) {
        uint64_t cap = vex_grow_cap(v->cap);
        v->data = (uint8_t *)vex_xrealloc(v->data, cap, v->es);
        v->cap = cap;
    }
    memcpy(v->data + v->len * v->es, val, (size_t)v->es);
    v->len++;
}
uint8_t __vex_vec_get(void *vp, uint64_t idx, uint8_t *out) {
    vex_vec_t *v = (vex_vec_t *)vp;
    if (!v || !out || idx >= v->len) {
        if (out) vex_write_err(out, "index out of bounds");
        return 1;
    }
    memcpy(out, v->data + idx * v->es, (size_t)v->es);
    return 0;
}
uint64_t __vex_vec_len(void *vp) { return vp ? ((vex_vec_t *)vp)->len : 0; }
void __vex_vec_free(void *vp) { if (vp) { free(((vex_vec_t *)vp)->data); free(vp); } }

typedef struct { uint8_t *k; uint64_t kl; uint8_t *v; } vex_map_entry_t;
typedef struct { vex_map_entry_t *entries; uint64_t len; uint64_t cap; uint8_t kstr; uint64_t ks; uint64_t vs; } vex_map_t;
void *__vex_map_new(uint64_t cap, uint8_t kstr, uint64_t ks, uint64_t vs, uint64_t va) {
    (void)va;
    vex_map_t *m = (vex_map_t *)vex_xrealloc(NULL, 1, sizeof(vex_map_t));
    m->len = 0;
    m->kstr = kstr; m->ks = ks ? ks : 1; m->vs = vs ? vs : 1; m->cap = cap ? cap : 4;
    m->entries = (vex_map_entry_t *)vex_try_realloc(NULL, m->cap, sizeof(vex_map_entry_t));
    if (m->entries == NULL) { free(m); return NULL; }
    return m;
}
static void vex_map_key_slice(vex_map_t *m, const uint8_t *kp, const uint8_t **out_k, uint64_t *out_kl) {
    if (m->kstr) {
        uint64_t p = 0, l = 0; memcpy(&p, kp, 8); memcpy(&l, kp + 8, 8);
        *out_k = (const uint8_t *)(uintptr_t)p; *out_kl = l;
    } else { *out_k = kp; *out_kl = m->ks; }
}
void __vex_map_insert(void *mp, const uint8_t *kp, const uint8_t *vp) {
    vex_map_t *m = (vex_map_t *)mp;
    if (!m || !kp || !vp) return;
    const uint8_t *kb; uint64_t kl; vex_map_key_slice(m, kp, &kb, &kl);
    for (uint64_t i = 0; i < m->len; i++) {
        if (m->entries[i].kl == kl && (kl == 0 || memcmp(m->entries[i].k, kb, (size_t)kl) == 0)) {
            memcpy(m->entries[i].v, vp, (size_t)m->vs); return;
        }
    }
    if (m->len >= m->cap) {
        uint64_t cap = vex_grow_cap(m->cap);
        m->entries = (vex_map_entry_t *)vex_xrealloc(m->entries, cap, sizeof(vex_map_entry_t));
        m->cap = cap;
    }
    uint8_t *kc = (uint8_t *)vex_xrealloc(NULL, kl, 1);
    uint8_t *vc = (uint8_t *)vex_xrealloc(NULL, m->vs, 1);
    if (kl) memcpy(kc, kb, (size_t)kl);
    memcpy(vc, vp, (size_t)m->vs);
    m->entries[m->len].k = kc; m->entries[m->len].kl = kl; m->entries[m->len].v = vc; m->len++;
}
uint8_t __vex_map_get(void *mp, const uint8_t *kp, uint8_t *out) {
    vex_map_t *m = (vex_map_t *)mp;
    if (!out) return 1;
    if (!m || !kp) { vex_write_err(out, "key not found"); return 1; }
    const uint8_t *kb; uint64_t kl; vex_map_key_slice(m, kp, &kb, &kl);
    for (uint64_t i = 0; i < m->len; i++) {
        if (m->entries[i].kl == kl && (kl == 0 || memcmp(m->entries[i].k, kb, (size_t)kl) == 0)) {
            memcpy(out, m->entries[i].v, (size_t)m->vs); return 0;
        }
    }
    vex_write_err(out, "key not found");
    return 1;
}
uint64_t __vex_map_len(void *mp) { return mp ? ((vex_map_t *)mp)->len : 0; }
void __vex_map_free(void *mp) {
    vex_map_t *m = (vex_map_t *)mp;
    if (!m) return;
    for (uint64_t i = 0; i < m->len; i++) { free(m->entries[i].k); free(m->entries[i].v); }
    free(m->entries); free(m);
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
    std::fs::write(
        tmp_dir.join("vex_text_tables.h"),
        crate::text_runtime::c_tables(),
    )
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
