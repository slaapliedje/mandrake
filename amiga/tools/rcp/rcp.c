/* rcp for AmigaOS: the remote end of BSD rcp, for Roadshow's rsh server ("shell" in
 * DEVS:Internet/servers), which runs commands with the connection as their input and output.
 * A PC's rcp runs "rcp -t [-r] [-p] [-d] TARGET" here to send files, or "rcp -f [-r] FILE..." to
 * fetch them. Paths are AmigaDOS paths (Games:dir/file). Install as C:rcp.
 *
 * Protocol: the receiving side writes one 0 byte to say it is ready. Each message from the
 * sender is one line: "C<mode> <size> <name>" (a file, followed by its bytes and a 0 byte),
 * "D<mode> 0 <name>" (enter a directory), "E" (leave it), "T<mtime> 0 <atime> 0" (times of the
 * next file, ignored here). Every message and every file is answered with a 0 byte, or with
 * 1 (warning) or 2 (fatal) followed by a message line.
 *
 * Build: m68k-amigaos-gcc -O2 -m68060 -noixemul -fbbb=- -Wall -o rcp rcp.c */
#include <proto/dos.h>
#include <proto/exec.h>
#include <dos/dos.h>
#include <exec/memory.h>
#include <string.h>

static BPTR in, out;
static UBYTE *buf;
#define BUFSZ (256 * 1024)
static char line[1024];
static int errors;

static LONG get(void *dst, LONG n) /* all n bytes, or fewer at end of input */
{
    LONG got = 0;
    while (got < n) {
        LONG r = Read(in, (UBYTE *)dst + got, n - got);
        if (r <= 0)
            break;
        got += r;
    }
    return got;
}

static void put(const void *src, LONG n) { Write(out, (APTR)src, n); }

static void ack(void) { put("", 1); }

static void complain(int fatal, const char *what, const char *name)
{
    char msg[600];
    int n = 0;
    msg[n++] = fatal ? 2 : 1;
    n += strlen(strcpy(msg + n, "rcp: "));
    n += strlen(strcpy(msg + n, what));
    if (name) {
        msg[n++] = ' ';
        strncpy(msg + n, name, 400);
        msg[n + 400] = 0;
        n += strlen(msg + n);
    }
    msg[n++] = '\n';
    put(msg, n);
    errors++;
}

/* The answer to something we sent: 0 fine, 1 warning (reported, go on), 2 fatal. */
static int response(void)
{
    UBYTE c;
    if (get(&c, 1) != 1)
        return -1;
    if (c == 0)
        return 0;
    /* skip the message line */
    for (;;) {
        UBYTE d;
        if (get(&d, 1) != 1 || d == '\n')
            break;
    }
    errors++;
    return c == 1 ? 0 : -1;
}

static int read_line(void)
{
    int n = 0;
    for (;;) {
        UBYTE c;
        if (get(&c, 1) != 1)
            return n ? n : -1;
        if (c == '\n')
            break;
        if (n < (int)sizeof line - 1)
            line[n++] = c;
    }
    line[n] = 0;
    return n;
}

/* dir + "/" + name, or dir + name after a ':' or '/', or name when dir is empty. */
static void join(char *dst, const char *dir, const char *name)
{
    int n = strlen(strcpy(dst, dir));
    if (n && dst[n - 1] != ':' && dst[n - 1] != '/')
        dst[n++] = '/';
    strcpy(dst + n, name);
}

static int is_dir(const char *path)
{
    int r = 0;
    BPTR l = Lock((STRPTR)path, ACCESS_READ);
    if (l) {
        struct FileInfoBlock *fib = AllocDosObject(DOS_FIB, NULL);
        if (fib && Examine(l, fib))
            r = fib->fib_DirEntryType > 0;
        if (fib)
            FreeDosObject(DOS_FIB, fib);
        UnLock(l);
    }
    return r;
}

static unsigned long long parse_num(char **p)
{
    unsigned long long v = 0;
    while (**p >= '0' && **p <= '9')
        v = v * 10 + (unsigned long long)(*(*p)++ - '0');
    return v;
}

/* Receive into target (a directory, or a file name when one file is sent). */
static void sink(const char *target, int target_is_dir)
{
    char path[1024];
    ack();
    for (;;) {
        int n = read_line();
        char *p;
        unsigned long long size;
        if (n < 0)
            return;
        switch (line[0]) {
        case 'T':
            ack();
            continue;
        case 'E':
            ack();
            return;
        case 1:
        case 2:
            errors++;
            if (line[0] == 2)
                return;
            continue;
        case 'C':
        case 'D':
            break;
        default:
            complain(1, "bad message", line);
            return;
        }
        p = line + 1;
        while (*p >= '0' && *p <= '7')
            p++;
        if (*p++ != ' ') {
            complain(1, "bad message", line);
            return;
        }
        size = parse_num(&p);
        if (*p++ != ' ' || strchr(p, '/') || !strcmp(p, "..")) {
            complain(1, "bad name", line);
            return;
        }
        if (target_is_dir)
            join(path, target, p);
        else
            strcpy(path, target);
        if (line[0] == 'D') {
            if (!is_dir(path)) {
                BPTR l = CreateDir((STRPTR)path);
                if (!l) {
                    complain(0, "cannot make directory", path);
                    continue;
                }
                UnLock(l);
            }
            sink(path, 1);
            continue;
        }
        {
            BPTR f = Open((STRPTR)path, MODE_NEWFILE);
            unsigned long long left = size;
            int bad = !f;
            ack();
            while (left) {
                LONG chunk = left > BUFSZ ? BUFSZ : (LONG)left;
                LONG got = get(buf, chunk);
                if (got <= 0)
                    break;
                if (!bad && Write(f, buf, got) != got)
                    bad = 1;
                left -= got;
            }
            if (f)
                Close(f);
            if (left)
                return; /* connection lost */
            response();  /* the sender's 0 after the data */
            if (bad)
                complain(0, "cannot write", path);
            else
                ack();
        }
    }
}

static void send_file(const char *path, const char *name, BPTR l, struct FileInfoBlock *fib);

static void send_path(const char *path, int recursive)
{
    struct FileInfoBlock *fib = AllocDosObject(DOS_FIB, NULL);
    BPTR l = Lock((STRPTR)path, ACCESS_READ);
    const char *name = (const char *)FilePart((STRPTR)path);
    if (!l || !fib || !Examine(l, fib)) {
        complain(0, "cannot open", path);
        goto done;
    }
    if (!*name)
        name = (const char *)fib->fib_FileName;
    if (fib->fib_DirEntryType > 0) {
        int n;
        char sub[1024];
        if (!recursive) {
            complain(0, "is a directory", path);
            goto done;
        }
        n = 0;
        strcpy(line, "D0755 0 ");
        strcat(line, name);
        strcat(line, "\n");
        n = strlen(line);
        put(line, n);
        if (response() < 0)
            goto done;
        while (ExNext(l, fib)) {
            join(sub, path, (const char *)fib->fib_FileName);
            send_path(sub, 1);
        }
        put("E\n", 2);
        response();
    } else {
        send_file(path, name, l, fib);
    }
done:
    if (l)
        UnLock(l);
    if (fib)
        FreeDosObject(DOS_FIB, fib);
}

static void send_file(const char *path, const char *name, BPTR l, struct FileInfoBlock *fib)
{
    BPTR f = Open((STRPTR)path, MODE_OLDFILE);
    ULONG size = (ULONG)fib->fib_Size, left;
    char num[16];
    int i = 15;
    (void)l;
    if (!f) {
        complain(0, "cannot open", path);
        return;
    }
    num[i] = 0;
    do {
        num[--i] = '0' + size % 10;
        size /= 10;
    } while (size);
    strcpy(line, "C0644 ");
    strcat(line, num + i);
    strcat(line, " ");
    strcat(line, name);
    strcat(line, "\n");
    put(line, strlen(line));
    if (response() < 0) {
        Close(f);
        return;
    }
    left = (ULONG)fib->fib_Size;
    while (left) {
        LONG chunk = left > BUFSZ ? BUFSZ : (LONG)left;
        LONG got = Read(f, buf, chunk);
        if (got <= 0) {
            /* keep the stream in step: pad with zeros, then report */
            memset(buf, 0, chunk);
            got = chunk;
            errors++;
        }
        put(buf, got);
        left -= got;
    }
    Close(f);
    put("", 1);
    response();
}

int main(int argc, char **argv)
{
    int to = 0, from = 0, recursive = 0, want_dir = 0, i = 1;
    in = Input();
    out = Output();
    buf = AllocVec(BUFSZ, MEMF_ANY);
    if (!buf)
        return 20;
    for (; i < argc && argv[i][0] == '-'; i++) {
        const char *o = argv[i] + 1;
        for (; *o; o++) {
            if (*o == 't')
                to = 1;
            else if (*o == 'f')
                from = 1;
            else if (*o == 'r')
                recursive = 1;
            else if (*o == 'd')
                want_dir = 1;
        }
    }
    if (to && i == argc - 1) {
        const char *t = argv[i];
        int d = is_dir(t);
        if (want_dir && !d)
            complain(1, "not a directory", t);
        else
            sink(t, d);
    } else if (from && i < argc) {
        if (response() == 0)
            for (; i < argc; i++)
                send_path(argv[i], recursive);
    } else {
        static const char usage[] = "usage: rcp -t [-r] [-d] target | rcp -f [-r] file...\n";
        put(usage, sizeof usage - 1);
        errors++;
    }
    FreeVec(buf);
    return errors ? 10 : 0;
}
