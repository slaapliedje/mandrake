/*
 * amiga_rt.c: the C side of Rust's std on AmigaOS (target_os = "amigaos").
 *
 * Built with the AmigaPorts gcc16 toolchain (newlib). Rust's std calls these functions from
 * library/std/src/sys/{alloc,fs,stdio,time,env,...}/amigaos.rs. Every argument and result is an
 * int, a long or a pointer: no floats (gcc returns them in fp0, Rust in d0) and no newlib
 * structs (their layout stays on this side).
 *
 * Return convention: >= 0 success, -1 failure with the reason in __amiga_rt_errno().
 *
 * Pointers come back in d0 here (gcc), but LLVM's m68k ABI reads returned pointers from a0: the
 * Rust side declares every pointer-returning function below as returning usize.
 */
#include <errno.h>
#include <fcntl.h>
#include <stdlib.h>
#include <string.h>
#include <sys/stat.h>
#include <sys/time.h>
#include <dirent.h>
#include <unistd.h>
#include <stdio.h>

#include <proto/dos.h>
#include <proto/exec.h>

/* ---- stack ----
 * A CLI process gets the shell's stack size (128 KB over rsh on the V4), and libnix, unlike
 * newlib, ignores `__stack` unless its swapstack module is linked. Rust code needs far more:
 * m2view's sim map load alone used all 128 KB and overflowed into whatever lay below, which
 * crashed or hung the V4 a while later. So the link step renames Rust's main to
 * __amiga_rust_main, and this main runs it on a stack of its own. Everything used across a swap
 * is static: locals addressed from the stack pointer are gone once it moves. */
#include <exec/tasks.h>
#define RT_STACK (2UL * 1024 * 1024)
int __amiga_rust_main(int argc, char **argv);
static struct StackSwapStruct rt_stack;
/* What the swap saved, kept a second time past the top of our stack. On the V4 a stray write once
 * replaced rt_stack's saved pointer during a run (PLAN.md, "The exit crash"), and the swap back
 * jumped into nowhere: so the copy is what counts, and a difference is reported. */
static struct StackSwapStruct *rt_stack_copy;
static void *rt_stack_mem;
static int rt_argc, rt_ret;
static char **rt_argv;
static volatile int rt_on_own_stack;

static void __attribute__((noinline)) rt_run_main(void)
{
    rt_ret = __amiga_rust_main(rt_argc, rt_argv);
}

static void __attribute__((noinline)) rt_stack_check(void)
{
    ULONG *now = (ULONG *)&rt_stack, *was = (ULONG *)rt_stack_copy, *at;
    if (now[0] == was[0] && now[1] == was[1] && now[2] == was[2])
        return;
    printf("STRAY WRITE: the stack record at %08lx is %08lx %08lx %08lx, was %08lx %08lx %08lx; around it:",
           (unsigned long)now, (unsigned long)now[0], (unsigned long)now[1], (unsigned long)now[2],
           (unsigned long)was[0], (unsigned long)was[1], (unsigned long)was[2]);
    for (at = (ULONG *)((ULONG)now & ~15UL) - 8; at < now + 12; at++)
        printf(" %08lx", (unsigned long)*at);
    printf("\n");
    fflush(stdout);
    rt_stack = *rt_stack_copy;
}

/* Back onto the process's own stack (before exit, or when main returns) and free ours. A macro:
 * StackSwap returns with the stack pointer main had when it swapped, so the code after it must
 * not return through a frame of its own (exit never returns; main returns from its own). */
#define rt_stack_leave()                                                                       \
    do {                                                                                       \
        if (rt_on_own_stack) {                                                                 \
            rt_on_own_stack = 0;                                                               \
            rt_stack_check();                                                                  \
            StackSwap(&rt_stack);                                                              \
            FreeVec(rt_stack_mem);                                                             \
            rt_stack_mem = 0;                                                                  \
        }                                                                                      \
    } while (0)

extern unsigned char __amiga_rt_move16;

int main(int argc, char **argv)
{
    __amiga_rt_move16 = (SysBase->AttnFlags & (1 << 10)) != 0; /* AFF_68080 */
    rt_argc = argc;
    rt_argv = argv;
    rt_stack_mem = AllocVec(RT_STACK + sizeof rt_stack, MEMF_ANY);
    if (!rt_stack_mem)
        return __amiga_rust_main(argc, argv);
    rt_stack.stk_Lower = rt_stack_mem;
    rt_stack.stk_Upper = (ULONG)rt_stack_mem + RT_STACK;
    rt_stack.stk_Pointer = (APTR)rt_stack.stk_Upper;
    rt_stack_copy = (struct StackSwapStruct *)rt_stack.stk_Upper;
    StackSwap(&rt_stack);
    *rt_stack_copy = rt_stack;
    rt_on_own_stack = 1;
    rt_run_main();
    rt_stack_leave();
    return rt_ret;
}

int __amiga_rt_errno(void) { return errno; }

/* ---- Maggie's tail sink ---- */

/* Maggie keeps the last 8 bytes of a colour or depth span until a later span starts, and then
 * writes them where that span was going. A program's last spans must therefore end in memory that
 * outlives it: the next program's first span (this one again, or any other Maggie user) delivers
 * them. Memory from malloc is freed at exit, so the sink is an exec block that is never freed: 256
 * bytes per run. */
void *__amiga_rt_maggie_sink(void (*flush)(void))
{
    static void *sink;
    if (!sink) {
        sink = AllocMem(256, MEMF_ANY | MEMF_CLEAR);
        /* A program that ends without flushing (a test tool) still leaves no tail pointing into
         * its memory for the next Maggie user. */
        if (sink && flush)
            atexit(flush);
    }
    return sink;
}

/* exec's TypeOfMem for a block: its MEMF_ attributes (0 if exec does not manage it). */
unsigned long __amiga_rt_mem_type(void *p) { return TypeOfMem(p); }

/* ---- memory ---- */

#ifdef RT_ALLOCVEC
/* Debug allocator: every Rust allocation is its own exec AllocVec block, so a memory checker
 * (volamos --sanitize) sees each block's bounds. Slow; for diagnosis only. */
void *__amiga_rt_alloc(unsigned long size, unsigned long align)
{
    unsigned char *raw, *p;
    raw = AllocVec(size + align + sizeof(void *), MEMF_ANY);
    if (!raw)
        return 0;
    p = (unsigned char *)(((unsigned long)raw + sizeof(void *) + align - 1) & ~(align - 1));
    ((void **)p)[-1] = raw;
    return p;
}

void *__amiga_rt_alloc_zeroed(unsigned long size, unsigned long align)
{
    void *p = __amiga_rt_alloc(size, align);
    if (p)
        memset(p, 0, size);
    return p;
}

void __amiga_rt_free(void *p)
{
    if (p)
        FreeVec(((void **)p)[-1]);
}

void __amiga_rt_free_aligned(void *p) { __amiga_rt_free(p); }

void __amiga_rt_heap_stats(unsigned long *live, unsigned long *pools) { *live = *pools = 0; }

void *__amiga_rt_realloc(void *p, unsigned long new_size)
{
    /* AllocVec keeps the block size (including its own 4 bytes) just below the block. */
    unsigned char *raw = ((unsigned char **)p)[-1];
    unsigned long old = ((unsigned long *)raw)[-1] - 4 - (unsigned long)((unsigned char *)p - raw);
    void *q = __amiga_rt_alloc(new_size, 4);
    if (q) {
        memcpy(q, p, old < new_size ? old : new_size);
        __amiga_rt_free(p);
    }
    return q;
}
#else
/* Blocks of up to POOL_CLASSES * 8 bytes come from free lists per 8-byte size class, carved from
 * 16 KB chunks of newlib's malloc and never given back to it; larger ones from malloc. newlib's
 * malloc (a tree of free blocks) cost about 2.5% of m2view's run on the V4, mostly in the
 * small, short-lived allocations of the sim and the sprite list. Every block has an 8-byte
 * header holding its class (0: from malloc), so free needs no size, and keeps malloc's 8-byte
 * alignment. No threads use it (none exist on this target). */
#define POOL_CLASSES 32
#define POOL_CHUNK 16384
static void *pool_free[POOL_CLASSES + 1];
/* For diagnostics (m2view's --log): bytes the program holds, and bytes taken for pool chunks. */
static unsigned long rt_live_bytes, rt_pool_bytes;

static void *blk_alloc(unsigned long size)
{
    unsigned long c = (size + 7) >> 3;
    unsigned char *raw;
    if (!c)
        c = 1;
    if (c <= POOL_CLASSES) {
        raw = pool_free[c];
        if (!raw) {
            unsigned long slot = c * 8 + 8, n = POOL_CHUNK / slot, i;
            unsigned char *chunk = malloc(n * slot);
            if (!chunk)
                return 0;
            rt_pool_bytes += n * slot;
            for (i = n; i-- > 0;) {
                *(void **)(chunk + i * slot) = pool_free[c];
                pool_free[c] = chunk + i * slot;
            }
            raw = pool_free[c];
        }
        pool_free[c] = *(void **)raw;
        rt_live_bytes += c * 8;
    } else {
        raw = malloc(size + 8);
        if (!raw)
            return 0;
        c = 0;
        ((unsigned long *)raw)[1] = size;
        rt_live_bytes += size;
    }
    *(unsigned long *)raw = c;
    return raw + 8;
}

static void blk_free(void *p)
{
    unsigned char *raw = (unsigned char *)p - 8;
    unsigned long c = *(unsigned long *)raw;
    if (c) {
        *(void **)raw = pool_free[c];
        pool_free[c] = raw;
        rt_live_bytes -= c * 8;
    } else {
        rt_live_bytes -= ((unsigned long *)raw)[1];
        free(raw);
    }
}

void __amiga_rt_heap_stats(unsigned long *live, unsigned long *pools)
{
    *live = rt_live_bytes;
    *pools = rt_pool_bytes;
}

/* Larger alignments (rare in Rust) over-allocate and keep the block's own pointer just below
 * the aligned one; free those with __amiga_rt_free_aligned. */
void *__amiga_rt_alloc(unsigned long size, unsigned long align)
{
    unsigned char *raw, *p;
    if (align <= 8)
        return blk_alloc(size);
    raw = blk_alloc(size + align + sizeof(void *));
    if (!raw)
        return 0;
    p = (unsigned char *)(((unsigned long)raw + sizeof(void *) + align - 1) & ~(align - 1));
    ((void **)p)[-1] = raw;
    return p;
}

void __amiga_rt_free_aligned(void *p)
{
    if (p)
        blk_free(((void **)p)[-1]);
}

void *__amiga_rt_alloc_zeroed(unsigned long size, unsigned long align)
{
    void *p = __amiga_rt_alloc(size, align);
    if (p)
        memset(p, 0, size);
    return p;
}

void __amiga_rt_free(void *p)
{
    if (p)
        blk_free(p);
}

/* Only for align <= 8; Rust falls back to alloc + copy + free above that. */
void *__amiga_rt_realloc(void *p, unsigned long new_size)
{
    unsigned char *raw = (unsigned char *)p - 8;
    unsigned long c = *(unsigned long *)raw;
    if (c) {
        void *q;
        if (new_size <= c * 8)
            return p;
        q = blk_alloc(new_size);
        if (q) {
            memcpy(q, p, c * 8);
            blk_free(p);
        }
        return q;
    }
    raw = realloc(raw, new_size + 8);
    if (!raw)
        return 0;
    rt_live_bytes += new_size - ((unsigned long *)raw)[1];
    ((unsigned long *)raw)[1] = new_size;
    return raw + 8;
}

#endif

/* ---- paths ----
 * Rust code builds POSIX-style relative paths; AmigaDOS has no "." and writes the parent as an
 * empty component ("a//b" is a's parent's b, a leading "/" is the parent). newlib passes paths
 * through unchanged, so translate here: drop "." components, turn ".." into an empty component.
 * "Volume:dir/file" and plain names pass through unchanged. */
#define RT_PATH_MAX 1024

static const char *amiga_path(const char *in, char *out)
{
    const char *p = in;
    char *o = out, *end = out + RT_PATH_MAX - 1;
    int changed = 0;

    while (*p) {
        const char *c = p;
        unsigned long n;
        while (*p && *p != '/')
            p++;
        n = (unsigned long)(p - c);
        if (n == 1 && c[0] == '.') {
            changed = 1;                  /* "." : drop it and its slash */
            if (*p == '/')
                p++;
            continue;
        }
        if (n == 2 && c[0] == '.' && c[1] == '.') {
            changed = 1;                  /* ".." : an empty component means "parent" */
            if (o < end)
                *o++ = '/';
            if (*p == '/')
                p++;
            continue;
        }
        if (o + n >= end)
            return in;                    /* too long to translate: pass it through */
        memcpy(o, c, n);
        o += n;
        if (*p == '/') {
            if (o < end)
                *o++ = '/';
            p++;
        }
    }
    *o = 0;
    return changed ? out : in;
}

/* ---- files ---- */

enum {
    RT_READ = 1, RT_WRITE = 2, RT_APPEND = 4, RT_TRUNCATE = 8, RT_CREATE = 16, RT_CREATE_NEW = 32
};

int __amiga_rt_open(const char *path, int how)
{
    int flags;
    int rw = how & (RT_READ | RT_WRITE | RT_APPEND);
    if ((how & RT_READ) && (how & (RT_WRITE | RT_APPEND)))
        flags = O_RDWR;
    else if (how & (RT_WRITE | RT_APPEND))
        flags = O_WRONLY;
    else
        flags = O_RDONLY;
    (void)rw;
    if (how & RT_APPEND)
        flags |= O_APPEND;
    if (how & RT_TRUNCATE)
        flags |= O_TRUNC;
    if (how & RT_CREATE)
        flags |= O_CREAT;
    if (how & RT_CREATE_NEW)
        flags |= O_CREAT | O_EXCL;
    {
        char buf[RT_PATH_MAX];
        return open(amiga_path(path, buf), flags, 0666);
    }
}

long __amiga_rt_read(int fd, void *buf, unsigned long len) { return read(fd, buf, len); }
long __amiga_rt_write(int fd, const void *buf, unsigned long len) { return write(fd, buf, len); }
int __amiga_rt_close(int fd) { return close(fd); }

/* whence: 0 start, 1 current, 2 end. The new position goes to *out. */
int __amiga_rt_seek(int fd, long offset, int whence, long *out)
{
    off_t r = lseek(fd, offset, whence == 0 ? SEEK_SET : whence == 1 ? SEEK_CUR : SEEK_END);
    if (r == (off_t)-1)
        return -1;
    *out = (long)r;
    return 0;
}

/* What Rust needs from a stat, as plain longs. kind: 0 file, 1 directory, 2 other. */
struct amiga_rt_stat {
    long kind;
    long size;
    long mtime;   /* seconds since 1970 */
    long readonly;
};

static void fill_stat(const struct stat *st, struct amiga_rt_stat *out)
{
    out->kind = S_ISDIR(st->st_mode) ? 1 : S_ISREG(st->st_mode) ? 0 : 2;
    out->size = (long)st->st_size;
    out->mtime = (long)st->st_mtime;
    out->readonly = (st->st_mode & S_IWUSR) ? 0 : 1;
}

int __amiga_rt_fstat(int fd, struct amiga_rt_stat *out)
{
    struct stat st;
    if (fstat(fd, &st) != 0)
        return -1;
    fill_stat(&st, out);
    return 0;
}

int __amiga_rt_stat(const char *path, struct amiga_rt_stat *out)
{
    struct stat st;
    char buf[RT_PATH_MAX];
    if (stat(amiga_path(path, buf), &st) != 0)
        return -1;
    fill_stat(&st, out);
    return 0;
}


/* unlink and rmdir without libnix's: they test all 32 bits of DeleteFile's answer, and ApolloOS
 * R9.9.21-beta sets only the low word (a failure came back as $0B1E0000, so as success). */
static int delete_path(const char *p)
{
    struct stat st;
    if ((WORD)DeleteFile((CONST_STRPTR)p))
        return 0;
    if (stat(p, &st) == 0) /* otherwise stat has set errno (ENOENT) */
        errno = EACCES;
    return -1;
}

int __amiga_rt_unlink(const char *p) { char b[RT_PATH_MAX]; return delete_path(amiga_path(p, b)); }
int __amiga_rt_rename(const char *a, const char *b)
{
    char ba[RT_PATH_MAX], bb[RT_PATH_MAX];
    const char *pa = amiga_path(a, ba), *pb = amiga_path(b, bb);
    if (rename(pa, pb) == 0)
        return 0;
    /* AmigaDOS Rename() refuses an existing target; Rust's rename replaces it (as POSIX). Not
     * atomic: between the two calls only the source exists, so a write-then-rename save still
     * leaves one whole copy. */
    if (errno != EEXIST || delete_path(pb) != 0)
        return -1;
    return rename(pa, pb);
}
int __amiga_rt_mkdir(const char *p) { char b[RT_PATH_MAX]; return mkdir(amiga_path(p, b), 0777); }
int __amiga_rt_rmdir(const char *p) { char b[RT_PATH_MAX]; return delete_path(amiga_path(p, b)); }
/* newlib here has no ftruncate. */
int __amiga_rt_ftruncate(int fd, long size)
{
    (void)fd;
    (void)size;
    errno = ENOSYS;
    return -1;
}

void *__amiga_rt_opendir(const char *p)
{
    char b[RT_PATH_MAX];
    const char *q = amiga_path(p, b);
    return opendir(*q ? q : "");
}

/* 1: a name was copied into buf (NUL-terminated), 0: end of directory, -1: error. */
int __amiga_rt_readdir(void *dir, char *buf, unsigned long len)
{
    struct dirent *e;
    for (;;) {
        errno = 0;
        e = readdir((DIR *)dir);
        if (!e)
            return errno ? -1 : 0;
        if (strcmp(e->d_name, ".") && strcmp(e->d_name, ".."))
            break;
    }
    if (strlen(e->d_name) + 1 > len) {
        errno = ENAMETOOLONG;
        return -1;
    }
    strcpy(buf, e->d_name);
    return 1;
}

void __amiga_rt_closedir(void *dir) { closedir((DIR *)dir); }

/* Length of the current directory's name copied to buf, or -1. */
int __amiga_rt_getcwd(char *buf, unsigned long len)
{
    if (!getcwd(buf, len))
        return -1;
    return (int)strlen(buf);
}

int __amiga_rt_chdir(const char *p) { char b[RT_PATH_MAX]; return chdir(amiga_path(p, b)); }

/* ---- environment: AmigaDOS variables (newlib's getenv doesn't see them) ---- */

/* Length of the value copied to buf, or -1 if the variable doesn't exist. Values longer than the
 * buffer are cut off; the length returned is then len - 1. */
int __amiga_rt_getenv(const char *name, char *buf, unsigned long len)
{
    LONG n = GetVar((STRPTR)name, (STRPTR)buf, (LONG)len, GVF_BINARY_VAR);
    return n < 0 ? -1 : (int)n;
}

/* ---- time ---- */

/* Monotonic time from timer.device's EClock (ReadEClock: a 64-bit count and its rate), which
 * resolves well under a microsecond; gettimeofday's base only ticks at 50 Hz here. Falls back to
 * gettimeofday if the device can't be opened. */
#include <devices/timer.h>
#include <proto/timer.h>
struct Device *TimerBase;
static struct timerequest rt_timer_req;
static int rt_timer_state; /* 0 untried, 1 open, -1 failed */

static void rt_timer_close(void)
{
    if (rt_timer_state == 1) {
        CloseDevice((struct IORequest *)&rt_timer_req);
        rt_timer_state = 0;
    }
}

/* EClock time in nanoseconds. Three 64-bit divisions per call were measurable (software divide),
 * so keep the EClock value at the start of the current second: the remainder is then below the
 * frequency (32 bits), and nanoseconds come from a 20.12 fixed-point multiply. */
static unsigned long long rt_eclock_ns(void)
{
    static unsigned long long base_t;
    static unsigned long base_s, base_freq, mult;
    struct EClockVal ev;
    unsigned long freq = ReadEClock(&ev);
    unsigned long long t = ((unsigned long long)ev.ev_hi << 32) | ev.ev_lo;
    if (freq != base_freq) {
        base_freq = freq;
        base_s = (unsigned long)(t / freq);
        base_t = (unsigned long long)base_s * freq;
        mult = (unsigned long)((1000000000ULL << 12) / freq);
    }
    unsigned long long d = t - base_t;
    while (d >= freq) {
        d -= freq;
        base_t += freq;
        base_s++;
    }
    return (unsigned long long)base_s * 1000000000ULL + (((unsigned long long)(unsigned long)d * mult) >> 12);
}

static unsigned long rt_ccc(void)
{
    unsigned long c;
    __asm__ volatile(".short 0x4e7a,0x0809\n\tmove.l %%d0,%0" : "=d"(c) : : "d0");
    return c;
}

/* ReadEClock costs about 1450 cycles (measured on the V4), and m2view reads the clock a few dozen
 * times a frame. On the 68080 the CCC register counts CPU cycles (2 cycles to read, still counting
 * while the CPU idles, 99.3 MHz on a V4SA), so between EClock reads the time is extrapolated from
 * it. EClock is read again once a quarter second of cycles has passed, and the cycle rate is
 * recalibrated from each such interval. CCC wraps after about 43 s: if the clock is not read for
 * that long, one reading comes out short; the next resync corrects it, and the result never goes
 * backwards. */
#define RT_SYNC_CYCLES 25000000UL
static unsigned long long rt_now_ns(void)
{
    static int use_ccc = -1;
    static unsigned long long sync_ns, last_ns;
    static unsigned long sync_ccc, ns_per_cycle = 659936; /* 16.16: 1e9 / 99.3e6 */
    static int synced;
    unsigned long long t;
    if (use_ccc < 0)
        use_ccc = (SysBase->AttnFlags & (1 << 10)) != 0; /* AFF_68080 */
    if (!use_ccc)
        return rt_eclock_ns();
    unsigned long d = rt_ccc() - sync_ccc;
    if (!synced || d >= RT_SYNC_CYCLES) {
        unsigned long long e = rt_eclock_ns();
        unsigned long c = rt_ccc();
        if (synced) {
            unsigned long dc = c - sync_ccc;
            if (dc >= RT_SYNC_CYCLES && e > sync_ns) {
                unsigned long m = (unsigned long)(((e - sync_ns) << 16) / dc);
                if (m > 400000 && m < 1000000) /* 65-160 MHz: otherwise a wrapped or odd interval */
                    ns_per_cycle = m;
            }
        }
        sync_ns = e;
        sync_ccc = c;
        synced = 1;
        t = e;
    } else {
        t = sync_ns + (((unsigned long long)d * ns_per_cycle) >> 16);
    }
    if (t < last_ns)
        t = last_ns;
    last_ns = t;
    return t;
}

void __amiga_rt_monotonic(unsigned long *secs, unsigned long *nanos)
{
    if (rt_timer_state == 0) {
        memset(&rt_timer_req, 0, sizeof rt_timer_req);
        if (OpenDevice((CONST_STRPTR)TIMERNAME, UNIT_ECLOCK, (struct IORequest *)&rt_timer_req, 0) == 0) {
            TimerBase = rt_timer_req.tr_node.io_Device;
            rt_timer_state = 1;
            atexit(rt_timer_close);
        } else {
            rt_timer_state = -1;
        }
    }
    if (rt_timer_state == 1) {
        /* Split into seconds without a 64-bit divide per call (software on the 68k): the time only
         * moves forward, so step the current second, dividing only after a jump. */
        static unsigned long long sec_ns;
        static unsigned long sec;
        unsigned long long t = rt_now_ns();
        if (t - sec_ns >= 2000000000ULL) {
            sec = (unsigned long)(t / 1000000000ULL);
            sec_ns = (unsigned long long)sec * 1000000000ULL;
        }
        while (t - sec_ns >= 1000000000ULL) {
            sec_ns += 1000000000ULL;
            sec++;
        }
        *secs = sec;
        *nanos = (unsigned long)(t - sec_ns);
        return;
    }
    struct timeval tv;
    gettimeofday(&tv, 0);
    *secs = (unsigned long)tv.tv_sec;
    *nanos = (unsigned long)tv.tv_usec * 1000UL;
}

/* Wall clock: seconds and nanoseconds since 1970-01-01 UTC. */
void __amiga_rt_wallclock(long *secs, unsigned long *nanos)
{
    struct timeval tv;
    gettimeofday(&tv, 0);
    *secs = (long)tv.tv_sec;
    *nanos = (unsigned long)tv.tv_usec * 1000UL;
}

void __amiga_rt_sleep_ms(unsigned long ms)
{
    /* Delay() counts 1/50 s ticks. */
    unsigned long ticks = (ms + 19) / 20;
    if (ticks)
        Delay(ticks);
}

/* ---- process ---- */

static int rt_exit_code;

void __amiga_rt_exit(int code)
{
    rt_exit_code = code;
    fflush(0);
    rt_stack_leave();
    exit(rt_exit_code);
}

void __amiga_rt_abort(void)
{
    fflush(0);
    rt_stack_leave();
    _exit(20); /* RETURN_FAIL */
}

/* Entropy for HashMap keys: no hardware RNG is assumed; mix the clock and an address. */
void __amiga_rt_random(unsigned char *buf, unsigned long len)
{
    struct timeval tv;
    unsigned long x;
    gettimeofday(&tv, 0);
    x = (unsigned long)tv.tv_usec * 2654435761UL ^ (unsigned long)tv.tv_sec ^ (unsigned long)buf;
    while (len--) {
        x ^= x << 13;
        x ^= x >> 17;
        x ^= x << 5;
        *buf++ = (unsigned char)x;
    }
}

/* Message for an errno value copied to buf (NUL-terminated); returns its length. */
int __amiga_rt_strerror(int code, char *buf, unsigned long len)
{
    const char *s = strerror(code);
    unsigned long n = s ? strlen(s) : 0;
    if (!len)
        return 0;
    if (n >= len)
        n = len - 1;
    memcpy(buf, s, n);
    buf[n] = 0;
    return (int)n;
}

/* ---- 64-bit atomics ----
 * The 68k has no 64-bit compare-and-swap, so GCC calls these. A Rust program here is one task
 * (the target is singlethread), so Forbid()/Permit() is enough to keep them indivisible even if
 * an interrupt-driven helper ever touches the same value. */
#include <proto/exec.h>
typedef unsigned long long u64_t;
#define AT_BEGIN Forbid()
#define AT_END Permit()
u64_t __atomic_load_8(const volatile void *p, int m) { u64_t v; (void)m; AT_BEGIN; v = *(const volatile u64_t *)p; AT_END; return v; }
void __atomic_store_8(volatile void *p, u64_t v, int m) { (void)m; AT_BEGIN; *(volatile u64_t *)p = v; AT_END; }
u64_t __atomic_exchange_8(volatile void *p, u64_t v, int m) { u64_t o; (void)m; AT_BEGIN; o = *(volatile u64_t *)p; *(volatile u64_t *)p = v; AT_END; return o; }
_Bool __atomic_compare_exchange_8(volatile void *p, void *exp, u64_t des, _Bool weak, int s, int f) {
    _Bool ok; (void)weak; (void)s; (void)f; AT_BEGIN;
    if (*(volatile u64_t *)p == *(u64_t *)exp) { *(volatile u64_t *)p = des; ok = 1; }
    else { *(u64_t *)exp = *(volatile u64_t *)p; ok = 0; }
    AT_END; return ok;
}
#define AT_FETCH(name, op) \
    u64_t __atomic_fetch_##name##_8(volatile void *p, u64_t v, int m) { u64_t o; (void)m; AT_BEGIN; o = *(volatile u64_t *)p; *(volatile u64_t *)p = op; AT_END; return o; }
AT_FETCH(add, o + v)
AT_FETCH(sub, o - v)
AT_FETCH(and, o & v)
AT_FETCH(or, o | v)
AT_FETCH(xor, o ^ v)
AT_FETCH(nand, ~(o & v))

/* ---- maths ----
 * GCC merges a sin() and cos() of the same value into sincos(), which this newlib lacks. */
#include <math.h>
/* The volatile copy keeps gcc from pairing these two calls back into sincos (or cexp). */
void sincos(double x, double *s, double *c) { volatile double y = x; *s = sin(x); *c = cos(y); }
void sincosf(float x, float *s, float *c) { volatile float y = x; *s = sinf(x); *c = cosf(y); }

/* ---- 64-bit multiply ----
 * The target is the 68060 for GCC, which lacks the 32x32->64 MULU.L, so every i64 multiply (the
 * sim's fixed-point maths) calls __muldi3, and compiler_builtins' generic one costs ~10% of a
 * battle tick. The 68080 (and 68020-68040) execute MULU.L Dh:Dl at full speed (the knowledge base's
 * instruction-efficiency page: 33 on the 080, 0.4 on the 060), so this one uses it. Not for a real
 * 68060. The linker wrapper weakens compiler_builtins' copy so this one is linked.
 * Stack after the push: d2, return, a_hi, a_lo, b_hi, b_lo. Result in d0 (high) : d1 (low). */
__asm__(
    "    .text\n"
    "    .even\n"
    "    .globl ___muldi3\n"
    "___muldi3:\n"
    "    move.l d2,-(sp)\n"
    "    move.l 12(sp),d1\n"            /* a_lo */
    "    .short 0x4c2f,0x1402,20\n"     /* mulu.l 20(sp),d2:d1   a_lo * b_lo, 64-bit */
    "    move.l 8(sp),d0\n"             /* a_hi */
    "    mulu.l 20(sp),d0\n"            /* a_hi * b_lo, low 32 */
    "    add.l d0,d2\n"
    "    move.l 16(sp),d0\n"            /* b_hi */
    "    mulu.l 12(sp),d0\n"            /* b_hi * a_lo, low 32 */
    "    add.l d2,d0\n"
    "    move.l (sp)+,d2\n"
    "    rts\n");

/* compiler_builtins' __ctzdi2 is a generic loop, and hashbrown calls it on every probe of a table
 * (its 64-bit group bitmask). The 68080 finds a bit with BFFFO: overrides the weak Rust one. */
int __ctzdi2(unsigned long long x)
{
    unsigned long lo = (unsigned long)x;
    if (lo)
        return __builtin_ctz(lo);
    return 32 + __builtin_ctz((unsigned long)(x >> 32));
}

/* ---- floor, ceil, round, trunc with the FPU (see amiga_math.h); the link weakens
 * compiler_builtins' versions so these win ---- */
#include "amiga_math.h"
/* Declared with the arguments' bits (same stack layout as the double or float the caller passes;
 * the result comes back in fp0 either way) so no denormal is loaded into the FPU. */
double am_floor(am_u64 b) __asm__("_floor");
double am_floor(am_u64 b) { return am_round_d(AM_FLOOR, b); }
double am_ceil(am_u64 b) __asm__("_ceil");
double am_ceil(am_u64 b) { return am_round_d(AM_CEIL, b); }
double am_round(am_u64 b) __asm__("_round");
double am_round(am_u64 b) { return am_round_d(AM_ROUND, b); }
double am_trunc(am_u64 b) __asm__("_trunc");
double am_trunc(am_u64 b) { return am_round_d(AM_TRUNC, b); }
float am_floorf(unsigned b) __asm__("_floorf");
float am_floorf(unsigned b) { return am_round_f(AM_FLOOR, b); }
float am_ceilf(unsigned b) __asm__("_ceilf");
float am_ceilf(unsigned b) { return am_round_f(AM_CEIL, b); }
float am_roundf(unsigned b) __asm__("_roundf");
float am_roundf(unsigned b) { return am_round_f(AM_ROUND, b); }
float am_truncf(unsigned b) __asm__("_truncf");
float am_truncf(unsigned b) { return am_round_f(AM_TRUNC, b); }

#ifdef AMIGA_RT_PROFILE_MEMCPY
unsigned char __amiga_rt_move16;
/* ---- memcpy profiling (build with AMIGA_RT_CFLAGS=-DAMIGA_RT_PROFILE_MEMCPY) ----
 * Replaces libc's memcpy with one that totals calls and bytes per return address and prints the
 * heaviest callers to stderr at exit, for finding which code moves large values around. */
#include <stdio.h>
#define MP_SLOTS 4096
static struct { unsigned long pc, calls, bytes; } mp_tab[MP_SLOTS];
static int mp_registered;

static void mp_report(void)
{
    fprintf(stderr, "memcpy-self %08lx\n", (unsigned long)&memcpy);
    /* Ranked by an estimate of cycles: a call's overhead (~40) plus about two bytes a cycle. */
#define MP_COST(e) ((e).calls * 40 + (e).bytes / 2)
    for (int k = 0; k < 60; k++) {
        int best = -1;
        for (int i = 0; i < MP_SLOTS; i++)
            if (mp_tab[i].pc && (best < 0 || MP_COST(mp_tab[i]) > MP_COST(mp_tab[best]))) best = i;
        if (best < 0) break;
        fprintf(stderr, "memcpy-caller %08lx calls %lu bytes %lu\n", mp_tab[best].pc,
                mp_tab[best].calls, mp_tab[best].bytes);
        mp_tab[best].pc = 0;
    }
}

void *memcpy(void *dst, const void *src, size_t n)
{
    unsigned long pc = (unsigned long)__builtin_return_address(0);
    unsigned i = (pc >> 1) & (MP_SLOTS - 1);
    while (mp_tab[i].pc && mp_tab[i].pc != pc) i = (i + 1) & (MP_SLOTS - 1);
    mp_tab[i].pc = pc;
    mp_tab[i].calls++;
    mp_tab[i].bytes += n;
    if (!mp_registered) {
        mp_registered = 1;
        atexit(mp_report);
    }
    unsigned char *d = dst;
    const unsigned char *s = src;
    while (n >= 4) {
        *(unsigned long *)d = *(const unsigned long *)s;
        d += 4; s += 4; n -= 4;
    }
    while (n--) *d++ = *s++;
    return dst;
}
#else
#include "amiga_memcpy.h"
#endif

/* Free memory for diagnostics (m2view's --log): all of it, or the largest block. */
unsigned long __amiga_rt_avail(int largest)
{
    return AvailMem(MEMF_ANY | (largest ? MEMF_LARGEST : 0));
}

/* Stack watermark for diagnostics: fill the unused stack with a pattern, later count how much of
 * it is still untouched (0: the stack overflowed or came within a word of it). */
#define STACK_MARK 0x5ca1ab1eUL
void __amiga_rt_stack_fill(unsigned long *size)
{
    struct Task *t = FindTask(0);
    volatile unsigned long here;
    unsigned long *p = (unsigned long *)(((unsigned long)t->tc_SPLower + 3) & ~3UL);
    unsigned long *end = (unsigned long *)((unsigned long)&here - 1024);
    *size = (unsigned long)t->tc_SPUpper - (unsigned long)t->tc_SPLower;
    while (p < end)
        *p++ = STACK_MARK;
}

unsigned long __amiga_rt_stack_untouched(void)
{
    struct Task *t = FindTask(0);
    unsigned long *p = (unsigned long *)(((unsigned long)t->tc_SPLower + 3) & ~3UL);
    unsigned long *q = p;
    while (*q == STACK_MARK)
        q++;
    return (unsigned long)q - (unsigned long)p;
}
