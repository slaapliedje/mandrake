/* amiga_net.c: TCP/UDP sockets for Rust's std::net on AmigaOS, through bsdsocket.library
 * (Roadshow, AmiTCP, Miami). The std side is library/std/src/sys/net/connection/amigaos.rs.
 *
 * IPv4 only. Addresses cross as a 32-bit number and a port in host order, which on the 68k is
 * also network order. Every call returns a value >= 0 on success and a negated BSD errno on
 * failure (the library's Errno(); 50, ENETDOWN, when no TCP/IP stack is running), which std maps
 * to an io::ErrorKind (sys/io/error/amigaos.rs).
 *
 * The library base belongs to the task that opened it: std::net is used from the main task only
 * (this runtime has no threads). It is opened on first use and closed at exit, which also closes
 * any socket still open. */

#include <proto/exec.h>
#include <proto/bsdsocket.h>
#include <sys/socket.h>
#include <sys/filio.h>
#include <netinet/in.h>
#include <netinet/tcp.h>
#include <netdb.h>
#include <stdlib.h>
#include <string.h>

#define RT_ENETDOWN 50
#define RT_EINVAL 22
#define RT_ETIMEDOUT 60
#define RT_ENOENT 2

struct Library *SocketBase;

static void net_close(void)
{
    if (SocketBase) {
        CloseLibrary(SocketBase);
        SocketBase = 0;
    }
}

static int net_open(void)
{
    if (!SocketBase) {
        SocketBase = OpenLibrary((CONST_STRPTR) "bsdsocket.library", 4);
        if (!SocketBase)
            return 0;
        atexit(net_close);
    }
    return 1;
}

static long fail(void) { return -(long)Errno(); }

static void to_sin(struct sockaddr_in *a, unsigned long ip, int port)
{
    memset(a, 0, sizeof *a);
    a->sin_len = sizeof *a;
    a->sin_family = AF_INET;
    a->sin_port = (unsigned short)port;
    a->sin_addr.s_addr = ip;
}

static void from_sin(const struct sockaddr_in *a, unsigned long *ip, int *port)
{
    if (ip)
        *ip = a->sin_addr.s_addr;
    if (port)
        *port = a->sin_port;
}

/* A new socket: udp 0 for TCP (stream), 1 for UDP (datagram). */
long __amiga_rt_sock_socket(int udp)
{
    long s;
    if (!net_open())
        return -RT_ENETDOWN;
    s = socket(AF_INET, udp ? SOCK_DGRAM : SOCK_STREAM, 0);
    return s < 0 ? fail() : s;
}

long __amiga_rt_sock_close(long s)
{
    if (!SocketBase)
        return 0;
    return CloseSocket(s) < 0 ? fail() : 0;
}

long __amiga_rt_sock_bind(long s, unsigned long ip, int port)
{
    struct sockaddr_in a;
    to_sin(&a, ip, port);
    return bind(s, (struct sockaddr *)&a, sizeof a) < 0 ? fail() : 0;
}

long __amiga_rt_sock_listen(long s, int backlog)
{
    return listen(s, backlog) < 0 ? fail() : 0;
}

/* connect; with ms > 0, give up after that many milliseconds (ETIMEDOUT). */
long __amiga_rt_sock_connect(long s, unsigned long ip, int port, unsigned long ms)
{
    struct sockaddr_in a;
    long on = 1, off = 0, err = 0;
    socklen_t len = sizeof err;
    fd_set w;
    struct timeval tv;
    to_sin(&a, ip, port);
    if (!ms)
        return connect(s, (struct sockaddr *)&a, sizeof a) < 0 ? fail() : 0;
    IoctlSocket(s, FIONBIO, (char *)&on);
    if (connect(s, (struct sockaddr *)&a, sizeof a) < 0) {
        long e = Errno();
        if (e != EINPROGRESS) {
            IoctlSocket(s, FIONBIO, (char *)&off);
            return -e;
        }
        FD_ZERO(&w);
        FD_SET(s, &w);
        tv.tv_sec = ms / 1000;
        tv.tv_usec = (ms % 1000) * 1000;
        e = WaitSelect(s + 1, 0, &w, 0, &tv, 0);
        if (e <= 0) {
            IoctlSocket(s, FIONBIO, (char *)&off);
            return e == 0 ? -RT_ETIMEDOUT : fail();
        }
        if (getsockopt(s, SOL_SOCKET, SO_ERROR, &err, &len) < 0)
            err = Errno();
    }
    IoctlSocket(s, FIONBIO, (char *)&off);
    return -err;
}

/* accept: the new socket, and the peer's address. */
long __amiga_rt_sock_accept(long s, unsigned long *ip, int *port)
{
    struct sockaddr_in a;
    socklen_t len = sizeof a;
    long n = accept(s, (struct sockaddr *)&a, &len);
    if (n < 0)
        return fail();
    from_sin(&a, ip, port);
    return n;
}

/* The socket's own address (peer 0) or its peer's (peer 1). */
long __amiga_rt_sock_name(long s, int peer, unsigned long *ip, int *port)
{
    struct sockaddr_in a;
    socklen_t len = sizeof a;
    long r = peer ? getpeername(s, (struct sockaddr *)&a, &len)
                  : getsockname(s, (struct sockaddr *)&a, &len);
    if (r < 0)
        return fail();
    from_sin(&a, ip, port);
    return 0;
}

/* recv, or recvfrom when ip is not null; peek leaves the data queued. */
long __amiga_rt_sock_recv(long s, void *buf, long len, int peek, unsigned long *ip, int *port)
{
    long n;
    if (ip) {
        struct sockaddr_in a;
        socklen_t al = sizeof a;
        n = recvfrom(s, buf, len, peek ? MSG_PEEK : 0, (struct sockaddr *)&a, &al);
        if (n >= 0)
            from_sin(&a, ip, port);
    } else {
        n = recv(s, buf, len, peek ? MSG_PEEK : 0);
    }
    return n < 0 ? fail() : n;
}

/* send, or sendto when to is non-zero. */
long __amiga_rt_sock_send(long s, const void *buf, long len, int to, unsigned long ip, int port)
{
    long n;
    if (to) {
        struct sockaddr_in a;
        to_sin(&a, ip, port);
        n = sendto(s, (APTR)buf, len, 0, (struct sockaddr *)&a, sizeof a);
    } else {
        n = send(s, (APTR)buf, len, 0);
    }
    return n < 0 ? fail() : n;
}

/* how: 0 read, 1 write, 2 both (as SHUT_RD, SHUT_WR, SHUT_RDWR). */
long __amiga_rt_sock_shutdown(long s, int how)
{
    return shutdown(s, how) < 0 ? fail() : 0;
}

/* Options as integers. which: 0 non-blocking (set only), 1 TCP_NODELAY, 2 SO_BROADCAST,
 * 3 IP_TTL, 4 SO_KEEPALIVE, 5 SO_ERROR (get only), 6 SO_REUSEADDR. */
static int opt(int which, long *level, long *name)
{
    switch (which) {
    case 1: *level = IPPROTO_TCP; *name = TCP_NODELAY; return 1;
    case 2: *level = SOL_SOCKET; *name = SO_BROADCAST; return 1;
    case 3: *level = IPPROTO_IP; *name = IP_TTL; return 1;
    case 4: *level = SOL_SOCKET; *name = SO_KEEPALIVE; return 1;
    case 5: *level = SOL_SOCKET; *name = SO_ERROR; return 1;
    case 6: *level = SOL_SOCKET; *name = SO_REUSEADDR; return 1;
    }
    return 0;
}

long __amiga_rt_sock_setopt(long s, int which, long value)
{
    long level, name;
    if (which == 0)
        return IoctlSocket(s, FIONBIO, (char *)&value) < 0 ? fail() : 0;
    if (!opt(which, &level, &name))
        return -RT_EINVAL;
    return setsockopt(s, level, name, &value, sizeof value) < 0 ? fail() : 0;
}

long __amiga_rt_sock_getopt(long s, int which, long *value)
{
    long level, name;
    socklen_t len = sizeof *value;
    if (!opt(which, &level, &name))
        return -RT_EINVAL;
    *value = 0;
    return getsockopt(s, level, name, value, &len) < 0 ? fail() : 0;
}

/* Receive (send 0) or send (send 1) timeout in milliseconds; 0 for none. */
long __amiga_rt_sock_set_timeout(long s, int send, unsigned long ms)
{
    struct timeval tv;
    tv.tv_sec = ms / 1000;
    tv.tv_usec = (ms % 1000) * 1000;
    return setsockopt(s, SOL_SOCKET, send ? SO_SNDTIMEO : SO_RCVTIMEO, &tv, sizeof tv) < 0
               ? fail()
               : 0;
}

long __amiga_rt_sock_get_timeout(long s, int send, unsigned long *ms)
{
    struct timeval tv;
    socklen_t len = sizeof tv;
    if (getsockopt(s, SOL_SOCKET, send ? SO_SNDTIMEO : SO_RCVTIMEO, &tv, &len) < 0)
        return fail();
    *ms = tv.tv_sec * 1000 + tv.tv_usec / 1000;
    return 0;
}

/* A second socket number for the same socket (try_clone). */
long __amiga_rt_sock_dup(long s)
{
    long n = Dup2Socket(s, -1);
    return n < 0 ? fail() : n;
}

/* The IPv4 addresses of a host name, up to max of them: their count. ENOENT when the name is
 * unknown (the resolver's h_errno is not an errno). */
long __amiga_rt_sock_lookup(const char *host, unsigned long *out, int max)
{
    struct hostent *h;
    int n = 0;
    if (!net_open())
        return -RT_ENETDOWN;
    h = gethostbyname((STRPTR)host);
    if (!h || h->h_addrtype != AF_INET)
        return -RT_ENOENT;
    while (n < max && h->h_addr_list[n]) {
        memcpy(&out[n], h->h_addr_list[n], 4);
        n++;
    }
    return n;
}
