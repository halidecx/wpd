
#if defined(__APPLE__)
#define _DARWIN_C_SOURCE
#endif
#define _POSIX_C_SOURCE 200809L

#include "cpu.h"
#include "rescaler.h"
#include "vp8dsp.h"
#include "yuvdsp.h"

#include <errno.h>
#include <setjmp.h>
#include <signal.h>
#include <stddef.h>
#include <stdint.h>
#include <stdio.h>
#include <string.h>
#include <sys/mman.h>
#include <sys/wait.h>
#include <unistd.h>

typedef void (*row_func)(uint8_t *dst, const uint8_t *src, int num_pixels);
typedef void (*inplace_func)(uint8_t *row, int num_pixels);
typedef void (*alpha_first_func)(uint8_t *row, int alpha_first, int num_pixels);
typedef void (*yuv444_func)(uint8_t *y, uint8_t *u, uint8_t *v,
                            const uint8_t *argb, int num_pixels);

enum { KIND_ROW, KIND_INPLACE, KIND_ALPHA_FIRST };

typedef struct {
    const char *name;
    int         kind;
    int         dst_bpp;
    int         src_bpp;
    int         alpha_first;
    const void *func;
} RowTest;

static sigjmp_buf   escape;
static volatile int trapped;

static void on_fault(int sig) {
    (void)sig;
    trapped = 1;
    siglongjmp(escape, 1);
}

static uint8_t *guarded(uint8_t **map, size_t *map_size, size_t bytes) {
    const size_t page = (size_t)sysconf(_SC_PAGESIZE);
    const size_t body = (bytes + page - 1) / page * page;

    *map_size = body + page;
    *map      = mmap(NULL,
                     *map_size,
                     PROT_READ | PROT_WRITE,
                     MAP_PRIVATE | MAP_ANONYMOUS,
                     -1,
                     0);
    if (*map == MAP_FAILED)
        return NULL;
    if (mprotect(*map + body, page, PROT_NONE) < 0) {
        munmap(*map, *map_size);
        return NULL;
    }
    memset(*map, 0x5a, body);
    return *map + body - bytes;
}

/* A guard page only reports an overrun if the fault reaches a handler. Some
 * hosts never deliver a synchronous access fault: the faulting instruction
 * retries forever, so an overrun would hang the test instead of failing it
 * and a clean run would prove nothing. Fault a page in a child under an
 * alarm and find out before any probe runs. */
#define FAULT_DELIVERED 42

static void on_child_fault(int sig) {
    (void)sig;
    _exit(FAULT_DELIVERED);
}

static int fault_delivery_works(void) {
    const pid_t pid = fork();
    int         status;

    if (pid < 0) {
        fprintf(stderr, "fork failed\n");
        return 0;
    }
    if (pid == 0) {
        const size_t page = (size_t)sysconf(_SC_PAGESIZE);
        uint8_t     *p    = mmap(NULL,
                                 page,
                                 PROT_READ | PROT_WRITE,
                                 MAP_PRIVATE | MAP_ANONYMOUS,
                                 -1,
                                 0);

        if (p == MAP_FAILED || mprotect(p, page, PROT_NONE) < 0)
            _exit(1);
        signal(SIGSEGV, on_child_fault);
        signal(SIGBUS, on_child_fault);
        /* SIGALRM's default action ends the child, so a store that spins
         * instead of faulting still lets the parent make progress. */
        alarm(5);
        *(volatile uint8_t *)p = 1;
        _exit(1); /* the store never faulted at all */
    }
    while (waitpid(pid, &status, 0) < 0)
        if (errno != EINTR)
            return 0;
    return WIFEXITED(status) && WEXITSTATUS(status) == FAULT_DELIVERED;
}

static void run(const RowTest *t, uint8_t *dst, const uint8_t *src, int n) {
    switch (t->kind) {
    case KIND_ROW: ((row_func)t->func)(dst, src, n); break;
    case KIND_INPLACE: ((inplace_func)t->func)(dst, n); break;
    default: ((alpha_first_func)t->func)(dst, t->alpha_first, n); break;
    }
}

static int probe(const RowTest *t, int n) {
    uint8_t *dst_map = NULL, *src_map = NULL;
    size_t   dst_size = 0, src_size = 0;
    uint8_t *dst, *src;
    int      failed = 0;

    dst = guarded(&dst_map, &dst_size, (size_t)n * t->dst_bpp);
    src = t->src_bpp ? guarded(&src_map, &src_size, (size_t)n * t->src_bpp)
                     : NULL;
    if (!dst || (t->src_bpp && !src)) {
        fprintf(stderr, "mmap failed\n");
        return 1;
    }

    trapped = 0;
    signal(SIGSEGV, on_fault);
    signal(SIGBUS, on_fault);
    if (sigsetjmp(escape, 1) == 0)
        run(t, dst, src, n);
    signal(SIGSEGV, SIG_DFL);
    signal(SIGBUS, SIG_DFL);

    if (trapped) {
        printf("FAIL %s: n=%d ran past the end of a row\n", t->name, n);
        failed = 1;
    }
    munmap(dst_map, dst_size);
    if (src_map)
        munmap(src_map, src_size);
    return failed;
}

static int probe_chroma(const WPDYUVDSP *dsp, int blocks, int fast) {
    uint8_t       *maps[23]  = {0};
    size_t         sizes[23] = {0};
    const int      n         = 8 * blocks;
    const int16_t *u[10], *v[10];
    uint8_t *src = guarded(&maps[0], &sizes[0], (size_t)n + (fast ? 4 : 10));
    int16_t *horizontal = (int16_t *)guarded(
        &maps[1], &sizes[1], (size_t)n * 4);
    uint8_t *y      = guarded(&maps[2], &sizes[2], (size_t)n);
    int      failed = 0;

    for (int t = 0; t < 20; t++) {
        const int16_t *row = (const int16_t *)guarded(
            &maps[t + 3], &sizes[t + 3], (size_t)n * 2);

        if (t < 10)
            u[t] = row;
        else
            v[t - 10] = row;
    }
    for (int t = 0; t < 23; t++)
        if (!maps[t]) {
            failed = 1;
            goto done;
        }
    trapped = 0;
    signal(SIGSEGV, on_fault);
    signal(SIGBUS, on_fault);
    if (sigsetjmp(escape, 1) == 0)
        (fast ? dsp->fast_chroma_horizontal : dsp->chroma_horizontal)(
            horizontal, src, blocks);
    for (int layout = 0; layout < WPD_LAYOUT_NB; layout++) {
        uint8_t  *dst_map  = NULL;
        size_t    dst_size = 0;
        const int bpp      = layout >= WPD_LAYOUT_RGB ? 3 : 4;
        uint8_t  *dst      = guarded(&dst_map, &dst_size, (size_t)n * bpp);

        if (!dst) {
            failed = 1;
            break;
        }
        for (int odd = 0; odd < 2; odd++)
            if (sigsetjmp(escape, 1) == 0)
                (fast ? dsp->fast_chroma_row[layout] : dsp->chroma_row[layout])(
                    dst, y, u, v, odd, blocks);
        munmap(dst_map, dst_size);
    }
    signal(SIGSEGV, SIG_DFL);
    signal(SIGBUS, SIG_DFL);
    if (trapped) {
        printf("FAIL chroma: fast=%d blocks=%d ran past a row\n", fast, blocks);
        failed = 1;
    }
done:
    for (int t = 0; t < 23; t++)
        if (maps[t])
            munmap(maps[t], sizes[t]);
    return failed;
}

static int probe_yuv444(yuv444_func func, int n) {
    uint8_t *y_map = NULL, *u_map = NULL, *v_map = NULL, *src_map = NULL;
    size_t   y_size = 0, u_size = 0, v_size = 0, src_size = 0;
    uint8_t *y, *u, *v, *src;
    int      failed = 0;

    y   = guarded(&y_map, &y_size, (size_t)n);
    u   = guarded(&u_map, &u_size, (size_t)n);
    v   = guarded(&v_map, &v_size, (size_t)n);
    src = guarded(&src_map, &src_size, (size_t)n * 4);
    if (!y || !u || !v || !src) {
        fprintf(stderr, "mmap failed\n");
        failed = 1;
        goto done;
    }

    trapped = 0;
    signal(SIGSEGV, on_fault);
    signal(SIGBUS, on_fault);
    if (sigsetjmp(escape, 1) == 0)
        func(y, u, v, src, n);
    signal(SIGSEGV, SIG_DFL);
    signal(SIGBUS, SIG_DFL);
    if (trapped) {
        printf("FAIL argb_to_yuv444: n=%d ran past the end of a row\n", n);
        failed = 1;
    }
done:
    if (y_map)
        munmap(y_map, y_size);
    if (u_map)
        munmap(u_map, u_size);
    if (v_map)
        munmap(v_map, v_size);
    if (src_map)
        munmap(src_map, src_size);
    return failed;
}

/* A zero-length row starts on the guard page itself, so a rescaler kernel
 * that stores before it tests its count faults on the first write. The
 * source row is wide enough to reach the vector paths. */
#define RESCALE_SRC 64

static int probe_rescale(const WPDRESCALEDSP *dsp) {
    uint8_t *maps[4]  = {NULL, NULL, NULL, NULL};
    size_t   sizes[4] = {0, 0, 0, 0};
    uint8_t *dst      = guarded(&maps[0], &sizes[0], 0);
    uint8_t *src      = guarded(&maps[1], &sizes[1], 4 * RESCALE_SRC);
    uint8_t *frow     = guarded(&maps[2], &sizes[2], 0);
    uint8_t *irow     = guarded(&maps[3], &sizes[3], 0);
    int      failed   = 0;

    if (!dst || !src || !frow || !irow) {
        fprintf(stderr, "mmap failed\n");
        failed = 1;
        goto done;
    }

    trapped = 0;
    signal(SIGSEGV, on_fault);
    signal(SIGBUS, on_fault);
    if (sigsetjmp(escape, 1) == 0) {
        dsp->import_row_expand(
            (uint32_t *)frow, src, 0, RESCALE_SRC, 4, 1, 1, 0);
        dsp->import_row_shrink(
            (uint32_t *)frow, src, 0, RESCALE_SRC, 4, 1, 1, 0);
        /* Each export slot picks between two kernels, so both a y_accum
         * that lands on a source row and one that does not. */
        dsp->export_row_expand(
            dst, (const uint32_t *)irow, (const uint32_t *)frow, 0, 0, 1, 0);
        dsp->export_row_expand(
            dst, (const uint32_t *)irow, (const uint32_t *)frow, 0, -3, 7, 0);
        dsp->export_row_shrink(
            dst, (uint32_t *)irow, (const uint32_t *)frow, 0, 0, 0, 0);
        dsp->export_row_shrink(
            dst, (uint32_t *)irow, (const uint32_t *)frow, 0, -3, 1 << 29, 0);
    }
    signal(SIGSEGV, SIG_DFL);
    signal(SIGBUS, SIG_DFL);
    if (trapped) {
        printf("FAIL rescale: an empty row was still written\n");
        failed = 1;
    }
done:
    for (size_t i = 0; i < 4; i++)
        if (maps[i])
            munmap(maps[i], sizes[i]);
    return failed;
}

/* The loop filters run on windows that src/asm/vp8.rs checks before it hands
 * the kernel a pointer, and the check is the only thing standing between a
 * plane and the assembly. A kernel that loads a wider row than it filters
 * reads and stores back bytes nobody checked, and since they come back
 * unchanged no comparison can see it. So each kernel gets exactly the window
 * its wrapper promises, once ending against a guard page and once starting
 * against one.
 *
 * This runs in a child because a host that never delivers the fault (see
 * above) leaves the overrunning instruction spinning. Any end other than a
 * clean exit, the alarm included, is an overrun. */
enum {
    LF_Y,
    LF_UV,
    LF_Y_MB,
    LF_UV_MB,
    LF_SIMPLE,
    LF_SIMPLE_MB,
    LF_Y_ALL,
    LF_UV_ALL
};

typedef struct {
    const char *name;
    size_t      slot;
    int         sig;
    int         horiz;
    int         before; /* rows above, or columns to the left */
    int         after; /* rows below, or columns from the edge rightwards */
    int         n; /* length of the edge */
    int         edges; /* full filters: left and top edge bits */
} LfWindow;

#define LF(field, sig, horiz, before, after, n) \
    {#field, offsetof(VP8DSPContext, field), sig, horiz, before, after, n, 0}

static const LfWindow lf_windows[] = {
    {"vp8_loop_filter16y",
     offsetof(VP8DSPContext, vp8_loop_filter16y),
     LF_Y_ALL,
     0,
     0,
     0,
     16,
     0},
    {"vp8_loop_filter8uv",
     offsetof(VP8DSPContext, vp8_loop_filter8uv),
     LF_UV_ALL,
     0,
     0,
     0,
     8,
     0},
    LF(vp8_v_loop_filter16y, LF_Y, 0, 4, 3, 16),
    LF(vp8_h_loop_filter16y, LF_Y, 1, 4, 4, 16),
    LF(vp8_v_loop_filter8uv, LF_UV, 0, 4, 3, 8),
    LF(vp8_h_loop_filter8uv, LF_UV, 1, 4, 4, 8),
    LF(vp8_v_loop_filter16y_inner, LF_Y, 0, 4, 3, 16),
    LF(vp8_h_loop_filter16y_inner, LF_Y, 1, 4, 4, 16),
    LF(vp8_v_loop_filter8uv_inner, LF_UV, 0, 4, 3, 8),
    LF(vp8_h_loop_filter8uv_inner, LF_UV, 1, 4, 4, 8),
    LF(vp8_v_loop_filter16y_mb, LF_Y_MB, 0, 4, 15, 16),
    LF(vp8_h_loop_filter16y_mb, LF_Y_MB, 1, 4, 16, 16),
    LF(vp8_v_loop_filter8uv_mb, LF_UV_MB, 0, 4, 7, 8),
    LF(vp8_h_loop_filter8uv_mb, LF_UV_MB, 1, 4, 8, 8),
    LF(vp8_v_loop_filter_simple, LF_SIMPLE, 0, 2, 1, 16),
    LF(vp8_h_loop_filter_simple, LF_SIMPLE, 1, 2, 2, 16),
    LF(vp8_v_loop_filter_simple_mb, LF_SIMPLE_MB, 0, 2, 13, 16),
    LF(vp8_h_loop_filter_simple_mb, LF_SIMPLE_MB, 1, 2, 14, 16),
};

#define LF_STRIDE 32

/* Returns the edge pointer of a window that has a guard page directly after
 * its last byte, or directly before its first one. */
static uint8_t *lf_window(const LfWindow *w, int at_front, uint8_t **map,
                          size_t *map_size) {
    const size_t page = (size_t)sysconf(_SC_PAGESIZE);
    const int    all  = w->sig == LF_Y_ALL || w->sig == LF_UV_ALL;
    const size_t lead = all
        ? (w->edges & 2 ? 4 * LF_STRIDE : 0) + (w->edges & 1 ? 8 : 0)
        : w->horiz ? (size_t)w->before
                   : (size_t)w->before * LF_STRIDE;
    const size_t size = lead +
        (all || w->horiz ? (size_t)(w->n - 1) * LF_STRIDE +
                 (all ? (size_t)w->n : (size_t)w->after)
                         : (size_t)w->after * LF_STRIDE + (size_t)w->n);
    const size_t body = (size + page - 1) / page * page;
    uint8_t     *start;

    *map_size = body + 2 * page;
    *map      = mmap(NULL,
                     *map_size,
                     PROT_READ | PROT_WRITE,
                     MAP_PRIVATE | MAP_ANONYMOUS,
                     -1,
                     0);
    if (*map == MAP_FAILED)
        return NULL;
    memset(*map + page, 0x5a, body);
    if (mprotect(*map, page, PROT_NONE) < 0 ||
        mprotect(*map + page + body, page, PROT_NONE) < 0) {
        munmap(*map, *map_size);
        return NULL;
    }
    start = at_front ? *map + page : *map + page + body - size;
    return start + lead;
}

static void lf_call(const VP8DSPContext *d, const LfWindow *w, uint8_t *u,
                    uint8_t *v) {
    const void *slot = (const char *)d + w->slot;

    switch (w->sig) {
    case LF_Y_ALL:
        (*(void (*const *)(uint8_t *, ptrdiff_t, int, int, int, int, int))slot)(
            u, LF_STRIDE, 40, 36, 20, 2, w->edges);
        break;
    case LF_UV_ALL:
        (*(void (*const *)(
            uint8_t *, uint8_t *, ptrdiff_t, int, int, int, int, int))slot)(
            u, v, LF_STRIDE, 40, 36, 20, 2, w->edges);
        break;
    case LF_Y:
        (*(void (*const *)(uint8_t *, ptrdiff_t, int, int, int))slot)(
            u, LF_STRIDE, 40, 20, 2);
        break;
    case LF_UV:
        (*(void (*const *)(
            uint8_t *, uint8_t *, ptrdiff_t, int, int, int))slot)(
            u, v, LF_STRIDE, 40, 20, 2);
        break;
    case LF_Y_MB:
        (*(void (*const *)(uint8_t *, ptrdiff_t, int, int, int, int))slot)(
            u, LF_STRIDE, 40, 36, 20, 2);
        break;
    case LF_UV_MB:
        (*(void (*const *)(
            uint8_t *, uint8_t *, ptrdiff_t, int, int, int, int))slot)(
            u, v, LF_STRIDE, 40, 36, 20, 2);
        break;
    case LF_SIMPLE:
        (*(void (*const *)(uint8_t *, ptrdiff_t, int))slot)(u, LF_STRIDE, 40);
        break;
    default:
        (*(void (*const *)(uint8_t *, ptrdiff_t, int, int))slot)(
            u, LF_STRIDE, 40, 36);
        break;
    }
}

static int probe_loopfilter(const VP8DSPContext *d, const LfWindow *w,
                            int at_front) {
    uint8_t *maps[2]  = {NULL, NULL};
    size_t   sizes[2] = {0, 0};
    uint8_t *u        = lf_window(w, at_front, &maps[0], &sizes[0]);
    uint8_t *v        = lf_window(w, at_front, &maps[1], &sizes[1]);
    int      status = 0, failed = 0;
    pid_t    pid;

    if (!u || !v) {
        fprintf(stderr, "mmap failed\n");
        return 1;
    }
    fflush(stdout);
    pid = fork();
    if (pid < 0) {
        fprintf(stderr, "fork failed\n");
        return 1;
    }
    if (pid == 0) {
        signal(SIGSEGV, SIG_DFL);
        signal(SIGBUS, SIG_DFL);
        alarm(5);
        lf_call(d, w, u, v);
        _exit(0);
    }
    while (waitpid(pid, &status, 0) < 0)
        if (errno != EINTR) {
            status = -1;
            break;
        }
    if (!WIFEXITED(status) || WEXITSTATUS(status) != 0) {
        printf("FAIL %s: stepped %s its checked window\n",
               w->name,
               at_front ? "in front of" : "past the end of");
        failed = 1;
    }
    for (size_t i = 0; i < 2; i++) munmap(maps[i], sizes[i]);
    return failed;
}

static int check_loopfilter(void) {
    VP8DSPContext d;
    int           failed = 0;

    ff_vp8dsp_init(&d);
    for (size_t i = 0; i < sizeof(lf_windows) / sizeof(*lf_windows); i++) {
        LfWindow w = lf_windows[i];
        if ((w.sig == LF_Y_ALL && !d.vp8_loop_filter16y) ||
            (w.sig == LF_UV_ALL && !d.vp8_loop_filter8uv))
            continue;
        const int all = w.sig == LF_Y_ALL || w.sig == LF_UV_ALL;
        for (int edges = 0; edges < (all ? 4 : 1); edges++) {
            w.edges = edges;
            for (int at_front = 0; at_front < 2; at_front++)
                failed |= probe_loopfilter(&d, &w, at_front);
        }
    }
    return failed;
}

#define ROW(fn, dst, src) {#fn, KIND_ROW, dst, src, 0, dsp->fn}
#define INPLACE(fn, dst) {#fn, KIND_INPLACE, dst, 0, 0, dsp->fn}
#define PREMUL(pos, first)   \
    {"premultiply_row_" pos, \
     KIND_ALPHA_FIRST,       \
     4,                      \
     0,                      \
     first,                  \
     dsp->premultiply_row}

static int check(const WPDYUVDSP *dsp) {
    const RowTest tests[] = {
        ROW(dispatch_alpha_first, 4, 1),
        ROW(dispatch_alpha_last, 4, 1),
        ROW(pack_rgba, 4, 4),
        ROW(pack_bgra, 4, 4),
        ROW(pack_rgb, 3, 4),
        ROW(pack_bgr, 3, 4),
        ROW(pack_rgb565, 2, 4),
        ROW(pack_rgba4444, 2, 4),
        ROW(pack_bgr565, 2, 4),
        ROW(pack_bgra4444, 2, 4),
        ROW(argb_to_y, 1, 4),
        INPLACE(premultiply_row_4444, 2),
        INPLACE(premultiply_row_4444_swap, 2),
        PREMUL("alpha_first", 1),
        PREMUL("alpha_last", 0),
    };
    int failed = 0;

    for (size_t i = 0; i < sizeof(tests) / sizeof(*tests); i++)
        for (int n = 1; n <= 96; n++) failed |= probe(&tests[i], n);
    for (int n = 1; n <= 96; n++)
        failed |= probe_yuv444(dsp->argb_to_yuv444, n);
    for (int blocks = 1; blocks <= 8; blocks++) {
        failed |= probe_chroma(dsp, blocks, 0);
        failed |= probe_chroma(dsp, blocks, 1);
    }
    return failed;
}

int main(void) {
    static const unsigned levels[] = {
#if WPD_ARCH_X86
        0,
        WPD_X86_CPU_FLAG_SSE,
        WPD_X86_CPU_FLAG_SSE2,
        WPD_X86_CPU_FLAG_SSSE3,
        WPD_X86_CPU_FLAG_SSE41,
        WPD_X86_CPU_FLAG_AVX2,
#elif WPD_ARCH_ARM || WPD_ARCH_AARCH64
        0,
        WPD_ARM_CPU_FLAG_ARMV6,
        WPD_ARM_CPU_FLAG_NEON,
        WPD_ARM_CPU_FLAG_DOTPROD,
        WPD_ARM_CPU_FLAG_I8MM,
#else
        0,
#endif
    };
    unsigned have;
    int      guards, failed = 0;

    wpd_init_cpu();
    have   = wpd_get_cpu_flags();
    guards = fault_delivery_works();
    if (!guards)
        printf(
            "rowbounds: SKIP guard pages: this host does not deliver "
            "synchronous fault signals\n");

    for (size_t i = 0; i < sizeof(levels) / sizeof(*levels); i++) {
        WPDYUVDSP     dsp;
        WPDRESCALEDSP rdsp;

        if (levels[i] & ~have)
            continue;
        wpd_set_cpu_flags_mask(levels[i] ? levels[i] | (levels[i] - 1) : 0);
        /* These fork, so they work whether or not faults are delivered. */
        failed |= check_loopfilter();
        if (!guards)
            continue;
        wpd_yuv_dsp_init(&dsp);
        failed |= check(&dsp);
        wpd_rescale_dsp_init(&rdsp);
        failed |= probe_rescale(&rdsp);
    }
    wpd_set_cpu_flags_mask(~0u);
    printf("rowbounds: %s\n",
           failed       ? "FAILED"
               : guards ? "all rows stayed in bounds"
                        : "loop filters and table bindings checked, rows "
                          "unprobed");
    return failed;
}
