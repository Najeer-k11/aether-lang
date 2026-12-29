// The part of every AETHER program that is always the same. `aetherc build`
// puts it in front of the C code that it generates.
#define _GNU_SOURCE
#ifdef _WIN32
#define _CRT_RAND_S
#undef _WIN32_WINNT // the C compiler may ask for an older one
#define _WIN32_WINNT 0x0A00
#define WIN32_LEAN_AND_MEAN
#define NOMINMAX
#include <winsock2.h>
#include <ws2tcpip.h>
#include <windows.h>
#include <io.h>
#include <shellapi.h>
#else
#include <arpa/inet.h>
#include <netinet/tcp.h>
#include <poll.h>
#include <pthread.h>
#include <sys/epoll.h>
#include <sys/eventfd.h>
#include <sys/mman.h>
#include <sys/random.h>
#include <sys/socket.h>
#include <sys/uio.h>
#include <ucontext.h>
#endif
#include <errno.h>
#include <fcntl.h>
#include <math.h>
#include <signal.h>
#include <stdarg.h>
#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <strings.h>
#include <sys/stat.h>
#include <time.h>
#include <unistd.h>

#ifdef _WIN32
// ---- Windows --------------------------------------------------------------

// Windows has other names for what the rest of this file asks of the system.
// This part gives it the names of Linux, so that the rest is the same
// everywhere. It needs the C compiler of MinGW-w64, as gcc or as clang.

// Words that its headers take away
#undef near
#undef far
#undef small

// What the functions below keep for the next time, for each thread
static _Thread_local char* ae_w32_value;
static _Thread_local HANDLE ae_w32_timer;

// Names of files are UTF-8 here and UTF-16 there.
static wchar_t* ae_w32_wide(const char* text) {
    int n = MultiByteToWideChar(CP_UTF8, 0, text, -1, 0, 0);
    wchar_t* wide = calloc((size_t)(n > 0 ? n : 1), sizeof *wide);
    if (wide && n > 0) MultiByteToWideChar(CP_UTF8, 0, text, -1, wide, n);
    return wide;
}

static char* ae_w32_narrow(const wchar_t* wide) {
    int n = WideCharToMultiByte(CP_UTF8, 0, wide, -1, 0, 0, 0, 0);
    char* text = calloc((size_t)(n > 0 ? n : 1), 1);
    if (text && n > 0) WideCharToMultiByte(CP_UTF8, 0, wide, -1, text, n, 0, 0);
    return text;
}

// The kinds of mistakes that `io.Error` tells apart; all others are alike.
static int ae_w32_fail(void) {
    switch (GetLastError()) {
        case ERROR_FILE_NOT_FOUND: case ERROR_PATH_NOT_FOUND: case ERROR_INVALID_DRIVE:
        case ERROR_BAD_NETPATH: case ERROR_BAD_NET_NAME: errno = ENOENT; break;
        case ERROR_ACCESS_DENIED: errno = EACCES; break;
        case ERROR_ALREADY_EXISTS: case ERROR_FILE_EXISTS: errno = EEXIST; break;
        default: errno = EIO;
    }
    return -1;
}

// Others may read, change and remove a file while it is open, as on Linux.
static int ae_w32_open(const char* path, int flags, ...) {
    wchar_t* wide = ae_w32_wide(path);
    bool both = flags & O_RDWR, writes = flags & O_WRONLY;
    DWORD access = both ? GENERIC_READ | GENERIC_WRITE : !writes ? GENERIC_READ : flags & O_APPEND ? FILE_APPEND_DATA : GENERIC_WRITE;
    DWORD how = flags & O_CREAT ? (flags & O_TRUNC ? CREATE_ALWAYS : OPEN_ALWAYS) : flags & O_TRUNC ? TRUNCATE_EXISTING : OPEN_EXISTING;
    HANDLE file = CreateFileW(wide, access, FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE, 0, how, FILE_ATTRIBUTE_NORMAL, 0);
    free(wide);
    if (file == INVALID_HANDLE_VALUE) return ae_w32_fail();
    int fd = _open_osfhandle((intptr_t)file, (flags & O_APPEND ? _O_APPEND : 0) | (both || writes ? 0 : _O_RDONLY));
    if (fd < 0) CloseHandle(file);
    else _setmode(fd, _O_BINARY); // or every `\n` would become `\r\n`
    return fd;
}

static int ae_w32_stat(const char* path, struct stat* info) {
    wchar_t* wide = ae_w32_wide(path);
    WIN32_FILE_ATTRIBUTE_DATA data;
    bool found = GetFileAttributesExW(wide, GetFileExInfoStandard, &data);
    free(wide);
    if (!found) return ae_w32_fail();
    memset(info, 0, sizeof *info);
    info->st_mode = data.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY ? S_IFDIR : S_IFREG;
    info->st_size = (int64_t)(((uint64_t)data.nFileSizeHigh << 32) | data.nFileSizeLow);
    return 0;
}

// The name is free at once, also while someone has the file open, as on
// Linux. Windows before 10 only removes it when the last one has closed it.
static int ae_w32_unlink(const char* path) {
    wchar_t* wide = ae_w32_wide(path);
    HANDLE file = CreateFileW(wide, DELETE, FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE, 0, OPEN_EXISTING, FILE_FLAG_OPEN_REPARSE_POINT, 0);
    DWORD how = 3; // remove it, and don't wait for the others
    bool gone = file != INVALID_HANDLE_VALUE && SetFileInformationByHandle(file, 21 /* FileDispositionInfoEx */, &how, sizeof how);
    if (file != INVALID_HANDLE_VALUE) CloseHandle(file);
    if (!gone) gone = DeleteFileW(wide);
    DWORD e = GetLastError();
    free(wide);
    SetLastError(e);
    return gone ? 0 : ae_w32_fail();
}

// Takes the place of a file that is there, also while someone has it open, as
// on Linux. Windows before 10 can only do the first.
static int ae_w32_rename(const char* from, const char* to) {
    wchar_t *a = ae_w32_wide(from), *b = ae_w32_wide(to);
    DWORD n = GetFullPathNameW(b, 0, 0, 0);
    FILE_RENAME_INFO* how = calloc(1, sizeof *how + n * sizeof *b);
    HANDLE file = CreateFileW(a, DELETE | SYNCHRONIZE, FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE, 0, OPEN_EXISTING, FILE_FLAG_BACKUP_SEMANTICS, 0);
    bool moved = false;
    if (how && n && file != INVALID_HANDLE_VALUE) {
        *(DWORD*)how = 3; // the new name is taken away from the old file at once
        how->FileNameLength = GetFullPathNameW(b, n, how->FileName, 0) * sizeof *b;
        moved = SetFileInformationByHandle(file, 22 /* FileRenameInfoEx */, how, (DWORD)(sizeof *how + n * sizeof *b));
    }
    if (file != INVALID_HANDLE_VALUE) CloseHandle(file);
    if (!moved) moved = MoveFileExW(a, b, MOVEFILE_REPLACE_EXISTING);
    DWORD e = GetLastError();
    free(how);
    free(a);
    free(b);
    SetLastError(e);
    return moved ? 0 : ae_w32_fail();
}

static ssize_t ae_w32_read(int fd, void* to, size_t n) {
    return _read(fd, to, n > (1u << 30) ? 1u << 30 : (unsigned)n);
}

static ssize_t ae_w32_write(int fd, const void* from, size_t n) {
    if (n > (1u << 30)) n = 1u << 30;
    DWORD mode;
    HANDLE to = (HANDLE)_get_osfhandle(fd);
    if ((fd != 1 && fd != 2) || !n || !GetConsoleMode(to, &mode)) return _write(fd, from, (unsigned)n);
    // A window shows UTF-16. A character that would be cut waits for the next time.
    wchar_t wide[4096];
    size_t k = n > 4096 ? 4096 : n;
    while (k < n && k > 1 && ((unsigned char)((const char*)from)[k] & 0xC0) == 0x80) k--;
    int m = MultiByteToWideChar(CP_UTF8, 0, from, (int)k, wide, 4096);
    DWORD done;
    if (m > 0 && WriteConsoleW(to, wide, (DWORD)m, &done, 0)) return (ssize_t)k;
    errno = EIO;
    return -1;
}

// The value of a variable, until the next call
static char* ae_w32_getenv(const char* name) {
    wchar_t* wide = ae_w32_wide(name);
    const wchar_t* value = wide ? _wgetenv(wide) : 0;
    free(wide);
    free(ae_w32_value);
    ae_w32_value = value ? ae_w32_narrow(value) : 0;
    return ae_w32_value;
}

static char* ae_w32_strndup(const char* s, size_t n) {
    char* copy = malloc(n + 1);
    if (!copy) return 0;
    memcpy(copy, s, n);
    copy[n] = 0;
    return copy;
}

static void* ae_w32_memmem(const void* all, size_t n, const void* part, size_t m) {
    if (!m) return (void*)all;
    for (const char* p = all; n >= m; p++, n--) {
        const char* first = memchr(p, *(const char*)part, n - m + 1);
        if (!first) return 0;
        n -= (size_t)(first - p);
        p = first;
        if (!memcmp(p, part, m)) return (void*)p;
    }
    return 0;
}

// Time that only goes forward
static int ae_w32_clock(struct timespec* out) {
    static LARGE_INTEGER rate;
    LARGE_INTEGER now;
    if (!rate.QuadPart) QueryPerformanceFrequency(&rate);
    QueryPerformanceCounter(&now);
    out->tv_sec = now.QuadPart / rate.QuadPart;
    out->tv_nsec = (long)(now.QuadPart % rate.QuadPart * 1000000000 / rate.QuadPart);
    return 0;
}

// The usual way to wait there is 16 milliseconds late.
static int ae_w32_sleep(const struct timespec* t) {
    if (!ae_w32_timer) ae_w32_timer = CreateWaitableTimerExW(0, 0, 2 /* high resolution */, TIMER_ALL_ACCESS);
    LARGE_INTEGER due = {.QuadPart = -((int64_t)t->tv_sec * 10000000 + t->tv_nsec / 100 + 1)};
    if (ae_w32_timer && SetWaitableTimer(ae_w32_timer, &due, 0, 0, 0, false)) WaitForSingleObject(ae_w32_timer, INFINITE);
    else Sleep((DWORD)(t->tv_sec * 1000 + t->tv_nsec / 1000000 + 1));
    return 0;
}

// A socket isn't a file there, so its number gets a mark. `close` looks for it.
#define AE_W32_SOCKET 0x40000000
#define AE_W32_S(fd) ((SOCKET)((fd) & ~AE_W32_SOCKET))

static void ae_w32_net(void) {
    static bool started;
    WSADATA data;
    if (!started) WSAStartup(MAKEWORD(2, 2), &data);
    started = true;
}

// The mistakes that `net.Error` tells apart, and those that the rest looks for
static int ae_w32_net_errno(int e) {
    switch (e) {
        case WSAEWOULDBLOCK: return EWOULDBLOCK;
        case WSAEINTR: return EINTR;
        case WSAECONNREFUSED: return ECONNREFUSED;
        case WSAECONNRESET: return ECONNRESET;
        case WSAETIMEDOUT: return ETIMEDOUT;
        case WSAENOTCONN: return ENOTCONN;
        case WSAECONNABORTED: return ECONNABORTED;
        default: return e;
    }
}

static int ae_w32_net_fail(void) {
    errno = ae_w32_net_errno(WSAGetLastError());
    return -1;
}

// What `eventfd` is on Linux: a file that is only there to wake someone who
// waits for it. Its number has a mark, as that of a socket.
#define AE_W32_BELL 0x20000000
#define AE_W32_BELLS 4096
#define EFD_CLOEXEC 0
#define EFD_NONBLOCK 0
typedef uint64_t eventfd_t;
typedef struct { HANDLE event; uint64_t count; bool used; } ae_w32_bell;
static ae_w32_bell ae_w32_bells[AE_W32_BELLS];
static SRWLOCK ae_w32_bells_lock; // for all of them

// Programs reach this and the next one through `extern "c"`, too.
__attribute__((used)) static int32_t eventfd(uint32_t count, int32_t flags) {
    (void)flags;
    AcquireSRWLockExclusive(&ae_w32_bells_lock);
    int i = 0;
    while (i < AE_W32_BELLS && ae_w32_bells[i].used) i++;
    ae_w32_bell* b = i < AE_W32_BELLS ? &ae_w32_bells[i] : 0;
    if (b && !b->event) b->event = CreateEventW(0, true, false, 0);
    bool good = b && b->event;
    if (good) {
        b->used = true;
        b->count = count;
        if (count) SetEvent(b->event);
        else ResetEvent(b->event);
    }
    ReleaseSRWLockExclusive(&ae_w32_bells_lock);
    if (!good) errno = EMFILE;
    return good ? i | AE_W32_BELL : -1;
}

__attribute__((used)) static int32_t eventfd_write(int32_t fd, uint64_t n) {
    if (fd < 0 || !(fd & AE_W32_BELL)) return -1;
    ae_w32_bell* b = &ae_w32_bells[fd & ~AE_W32_BELL];
    AcquireSRWLockExclusive(&ae_w32_bells_lock);
    b->count += n;
    SetEvent(b->event);
    ReleaseSRWLockExclusive(&ae_w32_bells_lock);
    return 0;
}

static int eventfd_read(int fd, eventfd_t* count) {
    ae_w32_bell* b = &ae_w32_bells[fd & ~AE_W32_BELL];
    AcquireSRWLockExclusive(&ae_w32_bells_lock);
    *count = b->count;
    b->count = 0;
    ResetEvent(b->event);
    ReleaseSRWLockExclusive(&ae_w32_bells_lock);
    return *count ? 0 : -1;
}

// Stands for what the system has to say to the windows of a thread: keys, the
// mouse and so on. It can be waited for like a file, but not read.
#define AE_W32_MESSAGES 0x10000000

// Those that wait for a socket, a bell or messages. Linux keeps this list itself.
typedef union { void* ptr; } epoll_data_t;
struct epoll_event { uint32_t events; epoll_data_t data; };
#define EPOLLIN 1u
#define EPOLLOUT 4u
#define EPOLLONESHOT (1u << 30)
#define EPOLL_CLOEXEC 0
#define EPOLL_CTL_ADD 1
#define EPOLL_CTL_DEL 2
#define EPOLL_CTL_MOD 3
typedef struct { int fd; uint32_t events; void* who; } ae_w32_waiting;
static _Thread_local struct { ae_w32_waiting* items; WSAPOLLFD* asked; size_t len, cap; } ae_w32_waits;
static _Thread_local WSAEVENT ae_w32_network; // rings when one of the sockets is ready

static int epoll_create1(int flags) {
    (void)flags;
    ae_w32_net();
    return 0;
}

static int epoll_ctl(int list, int what, int fd, struct epoll_event* e) {
    (void)list;
    size_t i = 0;
    while (i < ae_w32_waits.len && ae_w32_waits.items[i].fd != fd) i++;
    bool found = i < ae_w32_waits.len;
    if (what == EPOLL_CTL_DEL) {
        if (found) ae_w32_waits.items[i] = ae_w32_waits.items[--ae_w32_waits.len];
        return 0;
    }
    if (found != (what == EPOLL_CTL_MOD)) {
        errno = found ? EEXIST : ENOENT;
        return -1;
    }
    int type, size = sizeof type;
    bool can = fd >= 0 && (fd & (AE_W32_BELL | AE_W32_MESSAGES) || (fd & AE_W32_SOCKET && !getsockopt(AE_W32_S(fd), SOL_SOCKET, SO_TYPE, (char*)&type, &size)));
    if (!found && !can) {
        errno = EPERM; // nothing waits for a file there
        return -1;
    }
    if (!found && ae_w32_waits.len == ae_w32_waits.cap) {
        size_t cap = ae_w32_waits.cap ? ae_w32_waits.cap * 2 : 64;
        ae_w32_waiting* items = realloc(ae_w32_waits.items, cap * sizeof *items);
        WSAPOLLFD* asked = items ? realloc(ae_w32_waits.asked, cap * sizeof *asked) : 0;
        if (items) ae_w32_waits.items = items;
        if (!asked) {
            errno = ENOMEM;
            return -1;
        }
        ae_w32_waits.asked = asked;
        ae_w32_waits.cap = cap;
    }
    if (!found) ae_w32_waits.len++;
    ae_w32_waits.items[i] = (ae_w32_waiting){fd, e->events, e->data.ptr};
    return 0;
}

// Whether a bell rings, or whether there are messages for a window
static bool ae_w32_rings(int fd) {
    if (fd & AE_W32_MESSAGES) return MsgWaitForMultipleObjectsEx(0, 0, 0, QS_ALLINPUT, MWMO_INPUTAVAILABLE) == WAIT_OBJECT_0;
    return WaitForSingleObject(ae_w32_bells[fd & ~AE_W32_BELL].event, 0) == WAIT_OBJECT_0;
}

// Those with EPOLLONESHOT are told once, and then have to ask again. May also
// return early, with nothing.
static int epoll_wait(int list, struct epoll_event* out, int most, int milliseconds) {
    (void)list;
    WSAPOLLFD* asked = ae_w32_waits.asked;
    HANDLE bells[MAXIMUM_WAIT_OBJECTS];
    ULONG n = 0;
    DWORD k = 0;
    bool messages = false, rings = false;
    for (size_t i = 0; i < ae_w32_waits.len; i++) {
        ae_w32_waiting* w = &ae_w32_waits.items[i];
        if (!(w->events & (EPOLLIN | EPOLLOUT))) continue;
        if (!(w->fd & AE_W32_SOCKET)) {
            if (w->fd & AE_W32_MESSAGES) messages = true;
            // One place is for the sockets, and one for the messages.
            else if (k < MAXIMUM_WAIT_OBJECTS - 2) bells[k++] = ae_w32_bells[w->fd & ~AE_W32_BELL].event;
            rings |= ae_w32_rings(w->fd);
            continue;
        }
        // Sockets that wait are at the front, in the same order as the questions.
        ae_w32_waiting other = ae_w32_waits.items[n];
        ae_w32_waits.items[n] = *w;
        *w = other;
        w = &ae_w32_waits.items[n];
        asked[n++] = (WSAPOLLFD){AE_W32_S(w->fd), (w->events & EPOLLIN ? POLLRDNORM : 0) | (w->events & EPOLLOUT ? POLLWRNORM : 0), 0};
    }
    DWORD time = rings ? 0 : milliseconds < 0 ? INFINITE : (DWORD)milliseconds;
    int sockets = 0;
    if (!k && !messages) {
        if (n) sockets = WSAPoll(asked, n, milliseconds);
        else Sleep(time);
    } else {
        // `WSAPoll` can't wait for a bell. So the sockets ring one, too.
        if (n && !ae_w32_network) ae_w32_network = WSACreateEvent();
        if (n) WSAResetEvent(ae_w32_network);
        for (ULONG i = 0; i < n; i++) WSAEventSelect(asked[i].fd, ae_w32_network, FD_READ | FD_WRITE | FD_ACCEPT | FD_CONNECT | FD_CLOSE);
        if (n) bells[k++] = ae_w32_network;
        // What is ready already may not ring any more.
        if (n && WSAPoll(asked, n, 0) > 0) time = 0;
        if (messages) MsgWaitForMultipleObjectsEx(k, bells, time, QS_ALLINPUT, MWMO_INPUTAVAILABLE);
        else WaitForMultipleObjects(k, bells, false, time);
        if (n) sockets = WSAPoll(asked, n, 0);
    }
    int ready = 0;
    for (ULONG i = 0; sockets > 0 && i < n && ready < most; i++) {
        if (!asked[i].revents) continue;
        ae_w32_waits.items[i].events = EPOLLONESHOT;
        out[ready++].data.ptr = ae_w32_waits.items[i].who;
    }
    for (size_t i = n; i < ae_w32_waits.len && ready < most; i++) {
        ae_w32_waiting* w = &ae_w32_waits.items[i];
        if (w->fd & AE_W32_SOCKET || !(w->events & EPOLLIN) || !ae_w32_rings(w->fd)) continue;
        if (w->events & EPOLLONESHOT) w->events = EPOLLONESHOT;
        out[ready++].data.ptr = w->who;
    }
    return ready;
}

// Only asks: nothing waits for a file here.
static int ae_w32_poll(struct pollfd* files, unsigned long n, int milliseconds) {
    (void)milliseconds;
    int ready = 0;
    for (unsigned long i = 0; i < n; i++) {
        int fd = (int)files[i].fd;
        WSAPOLLFD one = {AE_W32_S(fd), POLLRDNORM, 0};
        if (fd & AE_W32_SOCKET ? WSAPoll(&one, 1, 0) > 0 && !(one.revents & POLLNVAL) : ae_w32_rings(fd)) ready++;
    }
    return ready;
}

// A socket that never blocks, and that programs started from here don't get
static int ae_w32_socket(int family, int type, int protocol) {
    ae_w32_net();
    SOCKET s = WSASocketW(family, type, protocol, 0, 0, WSA_FLAG_OVERLAPPED | WSA_FLAG_NO_HANDLE_INHERIT);
    u_long on = 1;
    if (s == INVALID_SOCKET) return ae_w32_net_fail();
    ioctlsocket(s, FIONBIO, &on);
    return (int)s | AE_W32_SOCKET;
}

static int ae_w32_accept4(int fd, struct sockaddr* from, int* size, int flags) {
    (void)flags;
    SOCKET s = accept(AE_W32_S(fd), from, size);
    u_long on = 1;
    if (s == INVALID_SOCKET) return ae_w32_net_fail();
    ioctlsocket(s, FIONBIO, &on);
    return (int)s | AE_W32_SOCKET;
}

static int ae_w32_connect(int fd, const struct sockaddr* to, int size) {
    if (!connect(AE_W32_S(fd), to, size)) return 0;
    if (WSAGetLastError() != WSAEWOULDBLOCK) return ae_w32_net_fail();
    errno = EINPROGRESS;
    return -1;
}

static int ae_w32_bind(int fd, const struct sockaddr* to, int size) {
    return bind(AE_W32_S(fd), to, size) ? ae_w32_net_fail() : 0;
}

static int ae_w32_listen(int fd, int waiting) {
    return listen(AE_W32_S(fd), waiting) ? ae_w32_net_fail() : 0;
}

static int ae_w32_shutdown(int fd, int how) {
    return shutdown(AE_W32_S(fd), how) ? ae_w32_net_fail() : 0;
}

static ssize_t ae_w32_recv(int fd, void* to, size_t n, int flags) {
    int k = recv(AE_W32_S(fd), to, n > (1u << 30) ? 1 << 30 : (int)n, flags);
    return k < 0 ? ae_w32_net_fail() : k;
}

static ssize_t ae_w32_send(int fd, const void* from, size_t n, int flags) {
    int k = send(AE_W32_S(fd), from, n > (1u << 30) ? 1 << 30 : (int)n, flags);
    return k < 0 ? ae_w32_net_fail() : k;
}

struct ae_w32_iovec { void* iov_base; size_t iov_len; };
struct ae_w32_msghdr { struct ae_w32_iovec* msg_iov; size_t msg_iovlen; };

static ssize_t ae_w32_sendmsg(int fd, const struct ae_w32_msghdr* m, int flags) {
    WSABUF parts[16];
    DWORD k = m->msg_iovlen < 16 ? (DWORD)m->msg_iovlen : 16, sent;
    for (DWORD i = 0; i < k; i++) {
        size_t n = m->msg_iov[i].iov_len;
        parts[i] = (WSABUF){n > (1u << 30) ? 1u << 30 : (ULONG)n, m->msg_iov[i].iov_base};
    }
    return WSASend(AE_W32_S(fd), parts, k, &sent, (DWORD)flags, 0, 0) ? ae_w32_net_fail() : (ssize_t)sent;
}

// There a new program can always listen where an old one has just stopped,
// and `SO_REUSEADDR` lets several listen at once, as `SO_REUSEPORT` does here.
#define SO_REUSEPORT 0x7f01

static int ae_w32_setsockopt(int fd, int level, int name, const void* value, int size) {
    if (level == SOL_SOCKET && name == SO_REUSEADDR) return 0;
    if (level == SOL_SOCKET && name == SO_REUSEPORT) name = SO_REUSEADDR;
    return setsockopt(AE_W32_S(fd), level, name, value, size) ? ae_w32_net_fail() : 0;
}

static int ae_w32_getsockopt(int fd, int level, int name, void* value, int* size) {
    if (getsockopt(AE_W32_S(fd), level, name, value, size)) return ae_w32_net_fail();
    if (level == SOL_SOCKET && name == SO_ERROR) *(int*)value = ae_w32_net_errno(*(int*)value);
    return 0;
}

static int ae_w32_close(int fd) {
    if (fd < 0 || !(fd & (AE_W32_SOCKET | AE_W32_BELL))) return _close(fd);
    epoll_ctl(0, EPOLL_CTL_DEL, fd, 0);
    if (fd & AE_W32_BELL) {
        // Its event stays for the next one.
        AcquireSRWLockExclusive(&ae_w32_bells_lock);
        ae_w32_bells[fd & ~AE_W32_BELL].used = false;
        ReleaseSRWLockExclusive(&ae_w32_bells_lock);
        return 0;
    }
    return closesocket(AE_W32_S(fd)) ? ae_w32_net_fail() : 0;
}

// `mmap` for memory that no file stands behind, which is all that is asked for
#define PROT_NONE 0
#define PROT_READ 1
#define PROT_WRITE 2
#define PROT_EXEC 4
#define MAP_SHARED 1
#define MAP_PRIVATE 2
#define MAP_FIXED 16
#define MAP_ANONYMOUS 32
#define MAP_NORESERVE 16384
#define MAP_FAILED ((void*)-1)

// Memory counts there when it is taken, not when it is used. So memory that
// is mostly unused is only set aside, and its pages are taken one by one.
#define AE_TAKE(p, n) VirtualAlloc(p, n, MEM_COMMIT, PAGE_READWRITE)

static void* ae_w32_mmap(void* at, size_t n, int protection, int flags, int fd, int64_t from) {
    (void)fd, (void)from;
    static const DWORD how[] = {PAGE_NOACCESS, PAGE_READONLY, PAGE_READWRITE, PAGE_READWRITE, PAGE_EXECUTE, PAGE_EXECUTE_READ, PAGE_EXECUTE_READWRITE, PAGE_EXECUTE_READWRITE};
    DWORD taken = flags & MAP_NORESERVE ? MEM_RESERVE : MEM_RESERVE | MEM_COMMIT;
    void* p = flags & MAP_ANONYMOUS ? VirtualAlloc(at, n, taken, how[protection & 7]) : 0;
    errno = flags & MAP_ANONYMOUS ? ENOMEM : ENOSYS;
    return p ? p : MAP_FAILED;
}

static int ae_w32_munmap(void* p, size_t n) {
    (void)n;
    errno = EINVAL;
    return VirtualFree(p, 0, MEM_RELEASE) ? 0 : -1;
}

// A fiber: a stack that Windows makes, and switches to when it is asked.
typedef void* ucontext_t;

static void swapcontext(ucontext_t* from, ucontext_t* to) {
    (void)from; // Windows keeps the place of the one that leaves
    SwitchToFiber(*to);
}

static void setcontext(ucontext_t* to) { SwitchToFiber(*to); }

// A program with a window has no console, and then nobody sees what it prints.
// If it was started from one, it writes there. Otherwise its last words come
// in a box.
static bool ae_w32_unseen;

static void ae_w32_find_console(void) {
    if (GetFileType((HANDLE)_get_osfhandle(_fileno(stderr))) != FILE_TYPE_UNKNOWN) return;
    bool console = AttachConsole(ATTACH_PARENT_PROCESS);
    // A program that is made for a console may just have nobody who listens.
    const char* start = (const char*)GetModuleHandleW(0);
    const IMAGE_NT_HEADERS* head = (const void*)(start + ((const IMAGE_DOS_HEADER*)start)->e_lfanew);
    ae_w32_unseen = !console && head->OptionalHeader.Subsystem == IMAGE_SUBSYSTEM_WINDOWS_GUI;
    int in = _open("NUL", O_RDONLY), out = _open(console ? "CONOUT$" : "NUL", O_RDWR);
    for (int fd = 0; fd < 3; fd++) {
        HANDLE there = GetStdHandle(fd == 0 ? STD_INPUT_HANDLE : fd == 1 ? STD_OUTPUT_HANDLE : STD_ERROR_HANDLE);
        // The output may go to a file although there is no console.
        if (_get_osfhandle(fd) >= 0 && there && there != INVALID_HANDLE_VALUE && GetFileType(there) != FILE_TYPE_UNKNOWN) continue;
        _dup2(fd ? out : in, fd);
    }
    freopen(console ? "CONOUT$" : "NUL", "w", stderr);
    setvbuf(stderr, 0, _IONBF, 0);
}

static void ae_w32_last_words(const char* text) {
    if (!ae_w32_unseen) return;
    wchar_t name[MAX_PATH] = L"";
    GetModuleFileNameW(0, name, MAX_PATH);
    wchar_t *wide = ae_w32_wide(text), *start = wcsrchr(name, L'\\');
    MessageBoxW(0, wide, start ? start + 1 : name, MB_OK | MB_ICONERROR | MB_SETFOREGROUND);
    free(wide);
}

#define O_CLOEXEC 0
#define MSG_NOSIGNAL 0
#define SOCK_NONBLOCK 0
#define SOCK_CLOEXEC 0
#define iovec ae_w32_iovec
#define msghdr ae_w32_msghdr
#define open(path, ...) ae_w32_open(path, __VA_ARGS__)
#define stat(path, info) ae_w32_stat(path, info)
#define unlink(path) ae_w32_unlink(path)
#define rename(from, to) ae_w32_rename(from, to)
#define read(fd, to, n) ae_w32_read(fd, to, n)
#define write(fd, from, n) ae_w32_write(fd, from, n)
#define close(fd) ae_w32_close(fd)
#define getenv(name) ae_w32_getenv(name)
#define strndup(s, n) ae_w32_strndup(s, n)
#define memmem(all, n, part, m) ae_w32_memmem(all, n, part, m)
#define mmap(at, n, protection, flags, fd, from) ae_w32_mmap(at, n, protection, flags, fd, from)
#define munmap(p, n) ae_w32_munmap(p, n)
#define clock_gettime(clock, out) ae_w32_clock(out)
#define nanosleep(t, left) ae_w32_sleep(t)
#define poll(files, n, milliseconds) ae_w32_poll(files, n, milliseconds)
#define socket(family, type, protocol) ae_w32_socket(family, type, protocol)
#define accept4(fd, from, size, flags) ae_w32_accept4(fd, from, size, flags)
#define connect(fd, to, size) ae_w32_connect(fd, to, size)
#define bind(fd, to, size) ae_w32_bind(fd, to, size)
#define listen(fd, waiting) ae_w32_listen(fd, waiting)
#define shutdown(fd, how) ae_w32_shutdown(fd, how)
#define recv(fd, to, n, flags) ae_w32_recv(fd, to, n, flags)
#define send(fd, from, n, flags) ae_w32_send(fd, from, n, flags)
#define sendmsg(fd, m, flags) ae_w32_sendmsg(fd, m, flags)
#define setsockopt(fd, level, name, value, size) ae_w32_setsockopt(fd, level, name, value, size)
#define getsockopt(fd, level, name, value, size) ae_w32_getsockopt(fd, level, name, value, size)
#define inet_pton(family, text, out) (ae_w32_net(), inet_pton(family, text, out))
#endif

#define AE_COLD __attribute__((cold, noinline))
#define AE_LIKELY(x) __builtin_expect(!!(x), 1)
#define AE_UNLIKELY(x) __builtin_expect(!!(x), 0)

typedef __int128 i128;
typedef unsigned __int128 u128;
typedef struct {} ae_unit;
typedef struct { void* ptr; size_t len; } ae_slice;
// `Vec`, `String` and `Format`. Without a capacity, the data belongs to
// someone else.
typedef struct { size_t len; void* data; size_t cap; } ae_vec;
typedef struct { void* ptr; uint32_t type; } ae_any;
// From `lo` up to, but not including, `hi`
typedef struct { i128 lo, hi; bool has_lo, has_hi; } ae_range;
typedef struct { uint32_t index, generation; } ae_handle;

// ---- Threads --------------------------------------------------------------

// `AE_LOCAL`: each thread has its own. All other variables are only read once
// the program has started, or are atomic, or belong to a lock.
#ifdef _WIN32
typedef SRWLOCK ae_lock; // all zeros: nobody has it
static inline void ae_take_lock(ae_lock* l) { AcquireSRWLockExclusive(l); }
static inline bool ae_try_lock(ae_lock* l) { return TryAcquireSRWLockExclusive(l); }
static inline void ae_give_lock(ae_lock* l) { ReleaseSRWLockExclusive(l); }
typedef CONDITION_VARIABLE ae_signal; // all zeros: nobody waits
static inline void ae_wait_signal(ae_signal* s, ae_lock* l) { SleepConditionVariableSRW(s, l, INFINITE, 0); }
static inline void ae_send_signal(ae_signal* s) { WakeConditionVariable(s); }
#else
typedef pthread_mutex_t ae_lock; // all zeros: nobody has it
static inline void ae_take_lock(ae_lock* l) { pthread_mutex_lock(l); }
static inline bool ae_try_lock(ae_lock* l) { return !pthread_mutex_trylock(l); }
static inline void ae_give_lock(ae_lock* l) { pthread_mutex_unlock(l); }
typedef pthread_cond_t ae_signal; // all zeros: nobody waits
static inline void ae_wait_signal(ae_signal* s, ae_lock* l) { pthread_cond_wait(s, l); }
static inline void ae_send_signal(ae_signal* s) { pthread_cond_signal(s); }
#endif
#define AE_LOCAL _Thread_local
static int ae_other_threads; // how many there are besides the first one
#define ae_others __atomic_load_n(&ae_other_threads, __ATOMIC_ACQUIRE)
// Jobs that aren't done, and threads that aren't there for jobs. When there
// are none, no other thread can wake a task of this one.
static int ae_busy;
#define ae_busy_others __atomic_load_n(&ae_busy, __ATOMIC_ACQUIRE)

// A constant or `static` is computed when it is first used, by one thread. It
// can need others, so the thread that has the lock may come again.
static ae_lock ae_values;
static AE_LOCAL int ae_values_depth;

static inline bool ae_is_made(const bool* done) { return __atomic_load_n(done, __ATOMIC_ACQUIRE); }

static void ae_end_make(void) {
    if (!--ae_values_depth) ae_give_lock(&ae_values);
}

// Whether the caller has to compute it, and then to call `ae_made`
__attribute__((cold, noinline)) static bool ae_make(const bool* done) {
    if (!ae_values_depth++) ae_take_lock(&ae_values);
    if (!ae_is_made(done)) return true;
    ae_end_make();
    return false;
}

static void ae_made(bool* done) {
    __atomic_store_n(done, true, __ATOMIC_RELEASE);
    ae_end_make();
}

// ---- Output and stopping --------------------------------------------------

static struct { ae_lock lock; char* data; size_t len, cap; bool lines; } ae_out;
// `out` parameters of the next call that have no old value to clean up
static AE_LOCAL uint64_t ae_without;

static void ae_write_all(int fd, const char* p, size_t n) {
    while (n > 0) {
        ssize_t k = write(fd, p, n);
        if (k < 0 && errno == EINTR) continue;
        if (k <= 0) return; // a closed pipe isn't the program's fault
        p += k;
        n -= (size_t)k;
    }
}

// Only for those who have the lock
static void ae_flush_now(void) {
    ae_write_all(1, ae_out.data, ae_out.len);
    ae_out.len = 0;
}

static void ae_flush(void) {
    ae_take_lock(&ae_out.lock);
    ae_flush_now();
    ae_give_lock(&ae_out.lock);
}

// Before the program stops halfway. Whoever has the lock may never give it
// back, for example if it is this thread.
static void ae_flush_last(void) {
    for (int i = 0; i < 100; i++) {
        if (ae_try_lock(&ae_out.lock)) {
            ae_flush_now();
            ae_give_lock(&ae_out.lock);
            return;
        }
        struct timespec t = {0, 1000000};
        nanosleep(&t, 0);
    }
}

AE_COLD __attribute__((noreturn, format(printf, 2, 3))) static void ae_trap(const char* at, const char* message, ...) {
    ae_flush_last();
    fputs("stopped: ", stderr);
    va_list list;
    va_start(list, message);
    vfprintf(stderr, message, list);
    va_end(list);
    fprintf(stderr, "\n  at %s\n", at);
    fflush(stderr);
#ifdef _WIN32
    char text[2048];
    va_start(list, message);
    int n = vsnprintf(text, sizeof text, message, list);
    va_end(list);
    if (n >= 0 && n < (int)sizeof text) snprintf(text + n, sizeof text - (size_t)n, "\n\nat %s", at);
    ae_w32_last_words(text);
#endif
    _exit(101);
}

// ---- Memory ---------------------------------------------------------------

// Blocks of up to 512 bytes come from pages that hold only one size. All pages
// are in one range of addresses, so freeing a block needs no size. A freed
// block is used again for the same size. Larger blocks come from `malloc`.
//
// Each thread has its own pages and its own freed blocks, so there are no
// locks. A block may be freed by another thread than the one whose page it is
// in. Those are collected, and given back many at a time, for everybody.
#define AE_SMALL 512
#define AE_PAGE ((size_t)1 << 16)
#define AE_PAGES ((size_t)1 << 20)
#ifndef AE_TAKE
#define AE_TAKE(p, n) true // Linux takes memory when it is used
#endif

#if defined(__SANITIZE_ADDRESS__)
#define AE_ONLY_MALLOC
#elif defined(__has_feature)
#if __has_feature(address_sanitizer)
#define AE_ONLY_MALLOC // so that it can watch every block
#endif
#endif

typedef struct { void* free; char *next, *end; } ae_blocks; // up to `end`, the newest page was never used
static AE_LOCAL ae_blocks ae_sizes[AE_SMALL / 16 + 1];
// Freed here, but from the pages of others
static AE_LOCAL struct { void* first; size_t count; } ae_away[AE_SMALL / 16 + 1];
static AE_LOCAL uint32_t ae_me; // the number of this thread, times 256
// Blocks for whoever needs some, in chains of up to `AE_AWAY`. The first block
// of each also has the place of the next chain.
static void* ae_given[AE_SMALL / 16 + 1]; // atomic, but only changed with the lock
static ae_lock ae_given_lock;
static char* ae_small;
static size_t ae_small_used; // atomic
static uint32_t ae_pages[AE_PAGES]; // the size in units of 16 bytes, and from bit 8 on whose it is

#define AE_AWAY 256

// Puts a chain of blocks where everybody can take it.
static void ae_give(size_t c, void* chain) {
    ae_take_lock(&ae_given_lock);
    ((void**)chain)[1] = ae_given[c];
    __atomic_store_n(&ae_given[c], chain, __ATOMIC_RELAXED);
    ae_give_lock(&ae_given_lock);
}

static void* ae_take_given(size_t c) {
    if (!__atomic_load_n(&ae_given[c], __ATOMIC_RELAXED)) return 0;
    ae_take_lock(&ae_given_lock);
    void* chain = ae_given[c];
    if (chain) __atomic_store_n(&ae_given[c], ((void**)chain)[1], __ATOMIC_RELAXED);
    ae_give_lock(&ae_given_lock);
    return chain;
}

__attribute__((noinline)) static void ae_free_away(void* p, size_t c) {
    *(void**)p = ae_away[c].first;
    ae_away[c].first = p;
    if (++ae_away[c].count < AE_AWAY) return;
    ae_give(c, p);
    ae_away[c].first = 0;
    ae_away[c].count = 0;
}

// The place of a new page, or `SIZE_MAX`
static size_t ae_new_page(void) {
    size_t at = __atomic_load_n(&ae_small_used, __ATOMIC_RELAXED);
    do if (at >= AE_PAGE * AE_PAGES) return SIZE_MAX;
    while (!__atomic_compare_exchange_n(&ae_small_used, &at, at + AE_PAGE, true, __ATOMIC_RELAXED, __ATOMIC_RELAXED));
    return AE_TAKE(ae_small + at, AE_PAGE) ? at : SIZE_MAX;
}

__attribute__((noinline, malloc)) static void* ae_alloc_more(size_t n) {
#ifndef AE_ONLY_MALLOC
    if (n <= AE_SMALL) {
        // The first thread comes here before it starts others.
        if (!ae_small) {
            char* m = mmap(0, AE_PAGE * AE_PAGES, PROT_READ | PROT_WRITE, MAP_PRIVATE | MAP_ANONYMOUS | MAP_NORESERVE, -1, 0);
            ae_small = m == MAP_FAILED ? (char*)1 : m;
        }
        size_t c = (n + 15) / 16 + !n, size = c * 16;
        ae_blocks* b = &ae_sizes[c];
        void* p = ae_away[c].first;
        if (p) {
            ae_away[c].first = 0;
            ae_away[c].count = 0;
        } else {
            p = ae_take_given(c);
        }
        if (p) {
            b->free = *(void**)p;
            return p;
        }
        size_t at = ae_small == (char*)1 ? SIZE_MAX : ae_new_page();
        if (at != SIZE_MAX) {
            char* page = ae_small + at;
            ae_pages[at / AE_PAGE] = (uint32_t)c | ae_me;
            b->next = page + size;
            b->end = page + AE_PAGE / size * size;
            return page;
        }
    }
#endif
    void* p = malloc(n ? n : 1);
    if (AE_UNLIKELY(!p)) ae_trap("memory", "there is no memory for %zu bytes", n);
    return p;
}

static inline void* ae_alloc(size_t n) {
#ifndef AE_ONLY_MALLOC
    if (AE_LIKELY(n <= AE_SMALL)) {
        size_t c = (n + 15) / 16 + !n;
        ae_blocks* b = &ae_sizes[c];
        void* p = b->free;
        if (AE_LIKELY(p != 0)) {
            b->free = *(void**)p;
            return p;
        }
        if (AE_LIKELY(b->next != b->end)) {
            p = b->next;
            b->next += c * 16;
            return p;
        }
    }
#endif
    return ae_alloc_more(n);
}

// Also takes blocks that `malloc` gave.
static inline void ae_free(void* p) {
#ifndef AE_ONLY_MALLOC
    size_t at = (size_t)((uintptr_t)p - (uintptr_t)ae_small);
    if (AE_LIKELY(at < __atomic_load_n(&ae_small_used, __ATOMIC_RELAXED))) {
        // Only the size is left if the page belongs to this thread.
        uint32_t c = ae_pages[at / AE_PAGE] ^ ae_me;
        if (AE_UNLIKELY(c > 255)) {
            ae_free_away(p, c & 255);
            return;
        }
        ae_blocks* b = &ae_sizes[c];
        *(void**)p = b->free;
        b->free = p;
        return;
    }
#endif
    free(p);
}

// A thread ends: others can use its blocks.
static void ae_leave_memory(void) {
    for (size_t c = 1; c <= AE_SMALL / 16; c++) {
        ae_blocks* b = &ae_sizes[c];
        for (; b->next != b->end; b->next += c * 16) {
            *(void**)b->next = b->free;
            b->free = b->next;
        }
        if (ae_away[c].first) ae_give(c, ae_away[c].first);
        ae_away[c].first = 0;
        ae_away[c].count = 0;
        for (void* first; (first = b->free);) {
            void* last = first;
            for (int i = 1; i < AE_AWAY && *(void**)last; i++) last = *(void**)last;
            b->free = *(void**)last;
            *(void**)last = 0;
            ae_give(c, first);
        }
        *b = (ae_blocks){0};
    }
}

// The result is 0 if there is no memory.
static void* ae_resize(void* p, size_t n) {
#ifndef AE_ONLY_MALLOC
    size_t at = (size_t)((uintptr_t)p - (uintptr_t)ae_small);
    if (at < __atomic_load_n(&ae_small_used, __ATOMIC_RELAXED)) {
        size_t size = (size_t)(ae_pages[at / AE_PAGE] & 255) * 16;
        if (n <= size && n > size / 2) return p;
        void* to = ae_alloc(n);
        memcpy(to, p, n < size ? n : size);
        ae_free(p);
        return to;
    }
#endif
    return realloc(p, n ? n : 1);
}

static void* ae_zeroed(size_t n) {
    if (n <= AE_SMALL) return memset(ae_alloc(n), 0, n);
    void* p = calloc(1, n);
    if (AE_UNLIKELY(!p)) ae_trap("memory", "there is no memory for %zu bytes", n);
    return p;
}

static void* ae_box(const void* value, size_t n) {
    void* p = ae_alloc(n);
    memcpy(p, value, n);
    return p;
}

// ---- Atomics --------------------------------------------------------------

// The value of an `Atomic` has a block of its own, so it is aligned. The order
// that the program asks for is the least that it needs; this is always the
// strongest one. What doesn't fit into 8 bytes shares one lock.
static ae_lock ae_large_cells;

static inline void ae_load(void* cell, void* to, size_t n) {
#define AE_CELL(T) { T x = __atomic_load_n((T*)cell, __ATOMIC_SEQ_CST); memcpy(to, &x, sizeof x); return; }
    switch (n) {
        case 0: return;
        case 1: AE_CELL(uint8_t)
        case 2: AE_CELL(uint16_t)
        case 4: AE_CELL(uint32_t)
        case 8: AE_CELL(uint64_t)
    }
#undef AE_CELL
    ae_take_lock(&ae_large_cells);
    memcpy(to, cell, n);
    ae_give_lock(&ae_large_cells);
}

// Stores `new` if the cell still has `old`. Otherwise `old` gets what it has.
static inline bool ae_replace(void* cell, void* old, const void* new, size_t n) {
#define AE_CELL(T) { \
        T x, y; memcpy(&x, old, sizeof x); memcpy(&y, new, sizeof y); \
        bool same = __atomic_compare_exchange_n((T*)cell, &x, y, false, __ATOMIC_SEQ_CST, __ATOMIC_SEQ_CST); \
        memcpy(old, &x, sizeof x); return same; \
    }
    switch (n) {
        case 0: return true;
        case 1: AE_CELL(uint8_t)
        case 2: AE_CELL(uint16_t)
        case 4: AE_CELL(uint32_t)
        case 8: AE_CELL(uint64_t)
    }
#undef AE_CELL
    ae_take_lock(&ae_large_cells);
    bool same = !memcmp(cell, old, n);
    memcpy(same ? cell : old, same ? new : cell, n);
    ae_give_lock(&ae_large_cells);
    return same;
}

static inline void ae_swap(void* cell, const void* new, void* old, size_t n) {
    ae_load(cell, old, n);
    while (!ae_replace(cell, old, new, n)) {}
}

static void* ae_box_cell(void* cell, size_t n) {
    void* p = ae_alloc(n);
    ae_load(cell, p, n);
    return p;
}

// ---- Vectors and text -----------------------------------------------------

__attribute__((noinline)) static void ae_grow(ae_vec* v, size_t more, size_t size) {
    size_t need = v->len + more, cap = v->cap * 2 < 4 ? 4 : v->cap * 2;
    if (size == 1 && cap < 16) cap = 16;
    if (cap < need) cap = need;
    size_t bytes;
    if (need < more || __builtin_mul_overflow(cap, size, &bytes)) ae_trap("memory", "there is no memory for %zu elements", need);
    void* data = !v->cap ? bytes <= AE_SMALL ? ae_alloc(bytes) : malloc(bytes) : ae_resize(v->data, bytes);
    if (!data) ae_trap("memory", "there is no memory for %zu elements", cap);
    if (!v->cap && v->len) memcpy(data, v->data, v->len * size);
    v->data = data;
    v->cap = cap;
}

static inline void ae_reserve(ae_vec* v, size_t more, size_t size) {
    if (AE_UNLIKELY(v->cap - v->len < more || v->cap == 0)) {
        if (more) ae_grow(v, more, size);
    }
}

static inline void ae_free_vec(ae_vec* v) {
    if (v->cap) ae_free(v->data);
}

static inline void ae_put(ae_vec* b, const void* p, size_t n) {
    ae_reserve(b, n, 1);
    if (n) memcpy((char*)b->data + b->len, p, n);
    b->len += n;
}

static inline void ae_put_byte(ae_vec* b, char c) {
    ae_reserve(b, 1, 1);
    ((char*)b->data)[b->len++] = c;
}

static inline ae_slice ae_text(const ae_vec* v) { return (ae_slice){v->data, v->len}; }

static ae_vec ae_owned_text(ae_slice s) {
    ae_vec v = {0};
    ae_put(&v, s.ptr, s.len);
    return v;
}

static void ae_print(ae_slice s) {
    ae_take_lock(&ae_out.lock);
    if (ae_out.len + s.len + 1 > ae_out.cap) {
        ae_flush_now();
        if (s.len + 1 > ae_out.cap) {
            ae_out.cap = s.len + 1 < 1 << 16 ? 1 << 16 : s.len + 1;
            ae_free(ae_out.data);
            ae_out.data = ae_alloc(ae_out.cap);
        }
    }
    if (s.len) memcpy(ae_out.data + ae_out.len, s.ptr, s.len);
    ae_out.len += s.len;
    ae_out.data[ae_out.len++] = '\n';
    if (ae_out.lines) ae_flush_now();
    ae_give_lock(&ae_out.lock);
}

static void ae_print_error(ae_slice s) {
    ae_vec b = {0};
    ae_put(&b, s.ptr, s.len);
    ae_put_byte(&b, '\n');
    ae_flush();
    ae_write_all(2, b.data, b.len);
    ae_free_vec(&b);
}

static inline uint64_t ae_load_8(const char* p) {
    uint64_t x;
    memcpy(&x, p, 8);
    return x;
}

static inline uint32_t ae_load_4(const char* p) {
    uint32_t x;
    memcpy(&x, p, 4);
    return x;
}

// 1 to 8 bytes as one number. Texts of the same length give the same number
// only if they are the same.
static inline uint64_t ae_load_few(const char* p, size_t n) {
    if (n >= 4) return ae_load_4(p) | (uint64_t)ae_load_4(p + n - 4) << 32;
    return (uint8_t)p[0] | (uint64_t)(uint8_t)p[n / 2] << 8 | (uint64_t)(uint8_t)p[n - 1] << 16;
}

static inline bool ae_same(ae_slice a, ae_slice b) {
    const char *p = a.ptr, *q = b.ptr;
    size_t n = a.len;
    if (n != b.len) return false;
    if (n > 16) return memcmp(p, q, n) == 0;
    if (n > 8) return ae_load_8(p) == ae_load_8(q) && ae_load_8(p + n - 8) == ae_load_8(q + n - 8);
    return n == 0 || ae_load_few(p, n) == ae_load_few(q, n);
}

static inline int ae_order(ae_slice a, ae_slice b) {
    size_t n = a.len < b.len ? a.len : b.len;
    int o = n ? memcmp(a.ptr, b.ptr, n) : 0;
    return o ? (o < 0 ? -1 : 1) : (a.len > b.len) - (a.len < b.len);
}

// ---- Positions ------------------------------------------------------------

AE_COLD __attribute__((noreturn)) static void ae_bad_index(int64_t i, size_t len, const char* at) {
    ae_trap(at, "index %lld is out of bounds: the length is %zu", (long long)i, len);
}

AE_COLD __attribute__((noreturn)) static void ae_bad_position(uint64_t i, size_t len, const char* at) {
    if ((int64_t)i < 0) ae_trap(at, "index %llu is out of bounds: the length is %zu", (unsigned long long)i, len);
    ae_bad_index((int64_t)i, len, at);
}

// Not a function: the C compiler combines the address of an element with the
// field that is read before it looks into functions, and then it doesn't see
// that `xs[i].a` and `xs[i].b` are in the same element.
#define ae_at(i, len, at) ({                                             \
    uint64_t index_ = (i);                                               \
    size_t len_ = (len);                                                 \
    if (AE_UNLIKELY(index_ >= len_)) ae_bad_position(index_, len_, at);  \
    (size_t)index_;                                                      \
})

static inline size_t ae_at_wide(i128 i, size_t len, const char* at) {
    if (AE_UNLIKELY(i < 0 || i >= (i128)len)) ae_bad_index((int64_t)i, len, at);
    return (size_t)i;
}

static inline size_t ae_at_signed(int64_t i, size_t len, const char* at) {
    if (AE_UNLIKELY(i < 0 || (size_t)i >= len)) ae_bad_index(i, len, at);
    return (size_t)i;
}

// Elements from `from` up to `to`, which are positions that are checked here.
static inline ae_slice ae_cut(ae_slice s, i128 from, i128 to, size_t size, const char* at) {
    if (AE_UNLIKELY(from < 0 || to > (i128)s.len))
        ae_trap(at, "position %lld is out of bounds: the length is %zu", (long long)(from < 0 ? from : to), s.len);
    if (AE_UNLIKELY(from > to)) ae_trap(at, "the range starts at %lld but ends at %lld", (long long)from, (long long)to);
    return (ae_slice){(char*)s.ptr + (size_t)from * size, (size_t)(to - from)};
}

// Text can only be cut between characters.
static inline ae_slice ae_cut_text(ae_slice s, i128 from, i128 to, const char* at) {
    ae_slice part = ae_cut(s, from, to, 1, at);
    const unsigned char* p = s.ptr;
    size_t ends[2] = {(size_t)from, (size_t)to};
    for (int i = 0; i < 2; i++)
        if (AE_UNLIKELY(ends[i] < s.len && (p[ends[i]] & 0xC0) == 0x80))
            ae_trap(at, "position %zu is inside a character", ends[i]);
    return part;
}

static inline void* ae_not_null(void* p, const char* at) {
    if (AE_UNLIKELY(!p)) ae_trap(at, "this pointer is `null`");
    return p;
}

// ---- Numbers --------------------------------------------------------------

static char* ae_number(char* end, u128 n, bool negative) {
    *--end = 0;
    do {
        *--end = (char)('0' + (int)(n % 10));
        n /= 10;
    } while (n);
    if (negative) *--end = '-';
    return end;
}

typedef struct { char text[48]; } ae_digits;
static const char* ae_signed(ae_digits* d, i128 n) { return ae_number(d->text + 48, n < 0 ? -(u128)n : (u128)n, n < 0); }
static const char* ae_unsigned(ae_digits* d, u128 n) { return ae_number(d->text + 48, n, false); }
#define AE_SHOW(n, is_signed) ((is_signed) ? ae_signed(&(ae_digits){}, (i128)(n)) : ae_unsigned(&(ae_digits){}, (u128)(n)))

AE_COLD __attribute__((noreturn)) static void ae_overflow(
    i128 x, const char* op, i128 y, bool is_signed, const char* type, const char* at) {
    ae_trap(at, "%s %s %s doesn't fit in `%s`", AE_SHOW(x, is_signed), op, AE_SHOW(y, is_signed), type);
}

AE_COLD __attribute__((noreturn)) static void ae_by_zero(i128 x, const char* op, bool is_signed, const char* at) {
    ae_trap(at, "%s %s 0 divides by zero", AE_SHOW(x, is_signed), op);
}

AE_COLD __attribute__((noreturn)) static void ae_far_shift(
    i128 x, const char* op, i128 y, bool is_signed, int width, const char* type, const char* at) {
    ae_trap(at, "%s %s %s shifts by more than the %d bits of `%s`", AE_SHOW(x, is_signed), op, AE_SHOW(y, true), width, type);
}

static void ae_put_int(ae_vec* b, i128 n) {
    ae_digits d;
    const char* s;
    if (n >= INT64_MIN && n <= INT64_MAX) {
        // The common case, without 128-bit divisions
        char* end = d.text + 48;
        uint64_t left = n < 0 ? -(uint64_t)(int64_t)n : (uint64_t)n;
        do {
            *--end = (char)('0' + left % 10);
            left /= 10;
        } while (left);
        if (n < 0) *--end = '-';
        ae_put(b, end, (size_t)(d.text + 48 - end));
        return;
    }
    s = ae_signed(&d, n);
    ae_put(b, s, strlen(s));
}

static void ae_put_big(ae_vec* b, u128 n) {
    ae_digits d;
    const char* s = ae_unsigned(&d, n);
    ae_put(b, s, strlen(s));
}

static void ae_put_base(ae_vec* b, u128 n, unsigned base, bool upper) {
    char text[129], *end = text + 129;
    do {
        unsigned d = (unsigned)(n % base);
        *--end = (char)(d < 10 ? '0' + d : (upper ? 'A' : 'a') + d - 10);
        n /= base;
    } while (n);
    ae_put(b, end, (size_t)(text + 129 - end));
}

static double ae_strtod(const char* s, char** end, bool narrow) {
    if (narrow) return strtof(s, end);
    double x = strtod(s, end);
#ifdef _WIN32
    // The one of MinGW gives a power of two for some texts that are nearer to
    // the number below it.
    int e;
    if (fabs(frexp(x, &e)) == 0.5) x = (double)strtold(s, end);
#endif
    return x;
}

// These are exact as `double`, so dividing by one of them rounds only once.
static const double ae_tens[] = {1e0, 1e1, 1e2, 1e3, 1e4, 1e5, 1e6, 1e7, 1e8, 1e9, 1e10, 1e11,
                                 1e12, 1e13, 1e14, 1e15, 1e16, 1e17, 1e18, 1e19, 1e20, 1e21, 1e22};

// The fewest digits that read back as the same number: `0.d1d2d3... * 10^e`
static int ae_shortest(double x, bool narrow, char* digits, int* e) {
    char s[40];
    // Most numbers in programs have few digits. If `m / 10^k` is the number,
    // and `m` has 15 digits at most, no other number that short is.
    for (int k = 0; !narrow && x >= 1e-5 && k <= 20 && x * ae_tens[k] < 1e15; k++) {
        uint64_t m = (uint64_t)(x * ae_tens[k] + 0.5);
        if ((double)m / ae_tens[k] != x) continue;
        int n = 0;
        for (uint64_t left = m; left; left /= 10) n++;
        *e = n - k;
        for (; m % 10 == 0; m /= 10) n--;
        for (int i = n; i; m /= 10) digits[--i] = (char)('0' + m % 10);
        return n;
    }
    int least = narrow ? 6 : 15, most = narrow ? 9 : 17;
    if (x < (narrow ? 0x1p-126 : 0x1p-1022)) least = 1; // the smallest numbers have fewer digits
    for (int p = least; p <= most; p++) {
        snprintf(s, sizeof s, "%.*e", p - 1, x);
        if (p == most || ae_strtod(s, 0, narrow) == x) break;
        // Below a power of two, numbers are closer together than above it. The
        // next larger text can be the number when the nearest one isn't.
        int half;
        if (frexp(x, &half) != 0.5) continue;
        for (char* c = p > 1 ? s + p : s; ; c--) {
            if (*c == '.') continue;
            if (*c != '9') { ++*c; break; }
            *c = '0';
            if (c == s) break;
        }
        if (s[0] != '0' && ae_strtod(s, 0, narrow) == x) break;
    }
    int n = 0;
    char* c = s;
    for (; *c && *c != 'e'; c++)
        if (*c >= '0' && *c <= '9') digits[n++] = *c;
    *e = atoi(c + 1) + 1;
    while (n > 1 && digits[n - 1] == '0') n--;
    return n;
}

// `mode` is 0 for `{x}`, 1 for `{x:?}` and 2 for `{x:e}`.
static void ae_put_float(ae_vec* b, double x, bool narrow, int mode) {
    if (isnan(x)) { ae_put(b, "NaN", 3); return; }
    if (signbit(x)) { ae_put_byte(b, '-'); x = -x; }
    if (isinf(x)) { ae_put(b, "inf", 3); return; }
    char digits[40] = "0";
    int e = 1, n = 1;
    if (x != 0) n = ae_shortest(x, narrow, digits, &e);
    if (mode == 2 || (mode == 1 && x != 0 && (x >= 1e16 || x < 1e-4))) {
        ae_put_byte(b, digits[0]);
        if (n > 1) { ae_put_byte(b, '.'); ae_put(b, digits + 1, (size_t)n - 1); }
        ae_put_byte(b, 'e');
        ae_put_int(b, e - 1);
        return;
    }
    if (e <= 0) {
        ae_put(b, "0.", 2);
        for (int i = e; i < 0; i++) ae_put_byte(b, '0');
        ae_put(b, digits, (size_t)n);
        return;
    }
    for (int i = 0; i < e; i++) ae_put_byte(b, i < n ? digits[i] : '0');
    if (n > e) { ae_put_byte(b, '.'); ae_put(b, digits + e, (size_t)(n - e)); }
    else if (mode == 1) ae_put(b, ".0", 2);
}

static void ae_put_fixed(ae_vec* b, double x, int precision) {
    if (isnan(x)) { ae_put(b, "NaN", 3); return; }
    if (isinf(x)) { ae_put(b, x < 0 ? "-inf" : "inf", x < 0 ? 4 : 3); return; }
    uint64_t bits, by = 1;
    memcpy(&bits, &x, 8);
    // The number is `m * 2^-shift`. Usually `m * 10^precision` fits into 128
    // bits, so it can be rounded without losing anything.
    int shift = 1075 - (int)(bits >> 52 & 2047);
    if (precision <= 18 && shift >= 1 && shift <= 127 && shift != 1075) {
        for (int i = 0; i < precision; i++) by *= 10;
        u128 all = (u128)((bits & (((uint64_t)1 << 52) - 1)) | (uint64_t)1 << 52) * by;
        u128 whole = all >> shift, rest = all - (whole << shift), half = (u128)1 << (shift - 1);
        whole += rest > half || (rest == half && (whole & 1));
        if (whole <= UINT64_MAX) {
            char text[32], *end = text + 32, *s = end;
            uint64_t left = (uint64_t)whole;
            for (int i = 0; i < precision; i++, left /= 10) *--s = (char)('0' + left % 10);
            if (precision) *--s = '.';
            do *--s = (char)('0' + left % 10); while (left /= 10);
            if (bits >> 63) *--s = '-';
            ae_put(b, s, (size_t)(end - s));
            return;
        }
    }
    int n = snprintf(0, 0, "%.*f", precision, x);
    ae_reserve(b, (size_t)n + 1, 1);
    snprintf((char*)b->data + b->len, (size_t)n + 1, "%.*f", precision, x);
    b->len += (size_t)n;
}

static void ae_put_duration(ae_vec* b, int64_t n) {
    uint64_t size = n < 0 ? -(uint64_t)n : (uint64_t)n;
    const char* unit = size >= 1000000000 ? "s" : size >= 1000000 ? "ms" : size >= 1000 ? "us" : "ns";
    double by = size >= 1000000000 ? 1e9 : size >= 1000000 ? 1e6 : size >= 1000 ? 1e3 : 1;
    ae_put_float(b, (double)n / by, false, 0);
    ae_put(b, unit, strlen(unit));
}

// ---- Characters -----------------------------------------------------------

static inline int ae_encode(uint32_t c, char* out) {
    if (c < 0x80) { out[0] = (char)c; return 1; }
    if (c < 0x800) { out[0] = (char)(0xC0 | c >> 6); out[1] = (char)(0x80 | (c & 63)); return 2; }
    if (c < 0x10000) {
        out[0] = (char)(0xE0 | c >> 12); out[1] = (char)(0x80 | (c >> 6 & 63)); out[2] = (char)(0x80 | (c & 63));
        return 3;
    }
    out[0] = (char)(0xF0 | c >> 18); out[1] = (char)(0x80 | (c >> 12 & 63));
    out[2] = (char)(0x80 | (c >> 6 & 63)); out[3] = (char)(0x80 | (c & 63));
    return 4;
}

// Text is always valid, so this only has to tell the lengths apart.
static inline uint32_t ae_decode(const unsigned char* p, size_t* i) {
    uint32_t c = p[*i];
    if (c < 0x80) { *i += 1; return c; }
    if (c < 0xE0) { c = (c & 31) << 6 | (p[*i + 1] & 63); *i += 2; return c; }
    if (c < 0xF0) { c = (c & 15) << 12 | (uint32_t)(p[*i + 1] & 63) << 6 | (p[*i + 2] & 63); *i += 3; return c; }
    c = (c & 7) << 18 | (uint32_t)(p[*i + 1] & 63) << 12 | (uint32_t)(p[*i + 2] & 63) << 6 | (p[*i + 3] & 63);
    *i += 4;
    return c;
}

static inline void ae_put_char(ae_vec* b, uint32_t c) {
    char s[4];
    if (AE_LIKELY(c < 0x80)) { ae_put_byte(b, (char)c); return; }
    ae_put(b, s, (size_t)ae_encode(c, s));
}

static size_t ae_count_chars(ae_slice s) {
    size_t n = 0;
    for (size_t i = 0; i < s.len; i++) n += (((const char*)s.ptr)[i] & 0xC0) != 0x80;
    return n;
}

// The length of the longest valid start of some bytes. `*skip` is how many
// bytes after it form one broken character.
static size_t ae_valid(const unsigned char* p, size_t n, size_t* skip) {
    size_t i = 0;
    while (i < n) {
        unsigned c = p[i];
        if (c < 0x80) { i++; continue; }
        int more = c >= 0xC2 && c < 0xE0 ? 1 : c >= 0xE0 && c < 0xF0 ? 2 : c >= 0xF0 && c < 0xF5 ? 3 : 0;
        unsigned lo = c == 0xE0 ? 0xA0 : c == 0xF0 ? 0x90 : 0x80, hi = c == 0xED ? 0x9F : c == 0xF4 ? 0x8F : 0xBF;
        int k = 0;
        for (; k < more && i + 1 + (size_t)k < n; k++) {
            unsigned d = p[i + 1 + (size_t)k];
            if (d < lo || d > hi) break;
            lo = 0x80;
            hi = 0xBF;
        }
        if (more == 0 || k < more) { *skip = (size_t)k + 1; return i; }
        i += (size_t)more + 1;
    }
    *skip = 0;
    return n;
}

static bool ae_is_text(ae_slice s) {
    size_t skip;
    ae_valid(s.ptr, s.len, &skip);
    return skip == 0;
}

/* Text for a C function, which ends with a zero */
static char* ae_c_text(ae_slice s, char* small, size_t room, const char* at) {
    if (s.len && memchr(s.ptr, 0, s.len)) ae_trap(at, "text for a C function can't contain a zero byte");
    char* p = s.len < room ? small : ae_alloc(s.len + 1);
    if (s.len) memcpy(p, s.ptr, s.len);
    p[s.len] = 0;
    return p;
}

static ae_vec ae_lossy(ae_slice s) {
    ae_vec out = {0};
    const unsigned char* p = s.ptr;
    size_t n = s.len;
    while (n > 0) {
        size_t skip, good = ae_valid(p, n, &skip);
        ae_put(&out, p, good);
        if (skip) ae_put(&out, "\xEF\xBF\xBD", 3);
        p += good + skip;
        n -= good + skip;
    }
    return out;
}

static inline bool ae_is_space(uint32_t c) {
    return (c >= 9 && c <= 13) || c == ' ' || c == 0x85 || c == 0xA0 || c == 0x1680 || (c >= 0x2000 && c <= 0x200A)
        || c == 0x2028 || c == 0x2029 || c == 0x202F || c == 0x205F || c == 0x3000;
}

// Whether a character is in one of some ranges, which are in order
static bool ae_in_ranges(uint32_t c, const uint32_t (*ranges)[2], size_t n) {
    size_t lo = 0, hi = n;
    while (lo < hi) {
        size_t mid = (lo + hi) / 2;
        if (c < ranges[mid][0]) hi = mid;
        else if (c > ranges[mid][1]) lo = mid + 1;
        else return true;
    }
    return false;
}

// Upper or lower case: `table` has the characters that change, in order,
// each with up to three new ones.
static ae_vec ae_change_case(ae_slice s, const uint32_t (*table)[4], size_t n) {
    ae_vec out = {0};
    // The table begins with `A` or `a`. Up to the first character that isn't
    // ASCII, only one bit of the 26 letters changes.
    const unsigned char* p = s.ptr;
    size_t start = 0;
    while (s.len - start >= 8 && !(ae_load_8((const char*)p + start) & 0x8080808080808080u)) start += 8;
    while (start < s.len && p[start] < 0x80) start++;
    ae_reserve(&out, s.len, 1);
    unsigned char first = (unsigned char)table[0][0], *to = out.data;
    for (size_t i = 0; i < start; i++) to[i] = (unsigned char)(p[i] ^ ((unsigned char)(p[i] - first) < 26 ? 32 : 0));
    out.len = start;
    for (size_t i = start; i < s.len;) {
        uint32_t c = ae_decode(s.ptr, &i);
        size_t lo = 0, hi = n;
        while (lo < hi) {
            size_t mid = (lo + hi) / 2;
            if (table[mid][0] < c) lo = mid + 1;
            else hi = mid;
        }
        if (lo < n && table[lo][0] == c) {
            for (int k = 1; k < 4 && table[lo][k]; k++) ae_put_char(&out, table[lo][k]);
        } else {
            ae_put_char(&out, c);
        }
    }
    return out;
}

static void ae_put_escaped(ae_vec* b, uint32_t c, uint32_t quote, bool (*hidden)(uint32_t)) {
    char s[16];
    if (c == '\n') ae_put(b, "\\n", 2);
    else if (c == '\t') ae_put(b, "\\t", 2);
    else if (c == '\r') ae_put(b, "\\r", 2);
    else if (c == 0) ae_put(b, "\\0", 2);
    else if (c == '\\' || c == quote) { ae_put_byte(b, '\\'); ae_put_byte(b, (char)c); }
    else if (c < 32 || (c >= 127 && hidden(c))) ae_put(b, s, (size_t)snprintf(s, sizeof s, "\\u{%x}", c));
    else ae_put_char(b, c);
}

static void ae_put_quoted(ae_vec* b, ae_slice s, bool (*hidden)(uint32_t)) {
    ae_put_byte(b, '"');
    for (size_t i = 0; i < s.len;) ae_put_escaped(b, ae_decode(s.ptr, &i), '"', hidden);
    ae_put_byte(b, '"');
}

// What `{x:...}` adds to the text from `start` on
static void ae_pad(ae_vec* b, size_t start, uint32_t fill, char align, size_t width, bool plus, bool zero, bool number) {
    char* text = (char*)b->data + start;
    size_t len = b->len - start;
    if (plus && number && (len == 0 || text[0] != '-')) {
        ae_reserve(b, 1, 1);
        text = (char*)b->data + start;
        memmove(text + 1, text, len);
        text[0] = '+';
        b->len++;
        len++;
    }
    size_t chars = ae_count_chars((ae_slice){text, len});
    if (chars >= width) return;
    size_t missing = width - chars, before = 0, at = 0;
    if (zero && number) {
        fill = '0';
        before = missing;
        at = len && (text[0] == '-' || text[0] == '+');
    } else {
        before = align == '<' ? 0 : align == '>' ? missing : missing / 2;
    }
    char one[4];
    size_t size = (size_t)ae_encode(fill, one);
    ae_reserve(b, missing * size, 1);
    text = (char*)b->data + start;
    memmove(text + at + before * size, text + at, len - at);
    for (size_t i = 0; i < before; i++) memcpy(text + at + i * size, one, size);
    char* end = text + len + before * size;
    for (size_t i = 0; i < missing - before; i++) memcpy(end + i * size, one, size);
    b->len += missing * size;
}

static void ae_shorten(ae_vec* b, size_t start, size_t chars) {
    for (size_t i = start; i < b->len;) {
        if (chars-- == 0) { b->len = i; return; }
        ae_decode(b->data, &i);
    }
}

// ---- Searching in text ----------------------------------------------------

#define AE_NONE ((size_t)-1)

static size_t ae_find(ae_slice s, ae_slice part, size_t from) {
    if (part.len == 0) return from <= s.len ? from : AE_NONE;
    if (from >= s.len) return AE_NONE;
    char* found = memmem((char*)s.ptr + from, s.len - from, part.ptr, part.len);
    return found ? (size_t)(found - (char*)s.ptr) : AE_NONE;
}

static inline ae_slice ae_part(ae_slice s, size_t from, size_t to) { return (ae_slice){(char*)s.ptr + from, to - from}; }

static bool ae_starts(ae_slice s, ae_slice part) { return s.len >= part.len && ae_same(ae_part(s, 0, part.len), part); }
static bool ae_ends(ae_slice s, ae_slice part) { return s.len >= part.len && ae_same(ae_part(s, s.len - part.len, s.len), part); }

static ae_slice ae_trim(ae_slice s, bool start, bool end) {
    const unsigned char* p = s.ptr;
    size_t from = 0, to = s.len;
    while (start && from < to) {
        size_t next = from;
        if (!ae_is_space(ae_decode(p, &next))) break;
        from = next;
    }
    while (end && from < to) {
        size_t last = to - 1;
        while (last > from && (p[last] & 0xC0) == 0x80) last--;
        size_t next = last;
        if (!ae_is_space(ae_decode(p, &next))) break;
        to = last;
    }
    return ae_part(s, from, to);
}

static bool ae_same_ignoring_case(ae_slice a, ae_slice b) {
    if (a.len != b.len) return false;
    for (size_t i = 0; i < a.len; i++) {
        char x = ((char*)a.ptr)[i], y = ((char*)b.ptr)[i];
        if (x >= 'A' && x <= 'Z') x += 32;
        if (y >= 'A' && y <= 'Z') y += 32;
        if (x != y) return false;
    }
    return true;
}

static bool ae_parse_int(ae_slice s, bool is_signed, u128 most, u128 least, i128* out) {
    const char* p = s.ptr;
    size_t i = 0;
    bool negative = is_signed && s.len > 0 && p[0] == '-';
    if (!is_signed && s.len > 0 && p[0] == '-') {
        // Only zero is the same with a sign.
        for (i = 1; i < s.len; i++) if (p[i] != '0') return false;
        *out = 0;
        return s.len > 1;
    }
    i = negative;
    if (i >= s.len) return false;
    u128 n = 0, limit = negative ? least : most;
    if (s.len - i <= 18) {
        // Nothing overflows here, so one comparison at the end is enough.
        uint64_t few = 0;
        for (; i < s.len; i++) {
            if (p[i] < '0' || p[i] > '9') return false;
            few = few * 10 + (uint64_t)(p[i] - '0');
        }
        if (few > limit) return false;
        *out = negative ? -(i128)few : (i128)few;
        return true;
    }
    for (; i < s.len; i++) {
        if (p[i] < '0' || p[i] > '9') return false;
        unsigned d = (unsigned)(p[i] - '0');
        if (n > (limit - d) / 10 || limit < d) return false;
        n = n * 10 + d;
    }
    *out = negative ? (i128)-n : (i128)n;
    return true;
}

static bool ae_parse_float(ae_slice s, double* out, bool narrow) {
    if (s.len == 0) return false;
    // Few digits, and maybe a point: the digits and the power of ten are
    // exact, so one division gives the nearest number.
    const char* p = s.ptr;
    size_t i = p[0] == '-', count = 0, behind = 0;
    uint64_t m = 0;
    bool point = false;
    for (; !narrow && i < s.len && m < (uint64_t)1 << 49; i++) {
        if (p[i] == '.' && !point) { point = true; continue; }
        if (p[i] < '0' || p[i] > '9') break;
        m = m * 10 + (uint64_t)(p[i] - '0');
        count++;
        behind += point;
    }
    if (count && i == s.len && m <= (uint64_t)1 << 53 && behind <= 22) {
        *out = (double)m / ae_tens[behind];
        if (p[0] == '-') *out = -*out;
        return true;
    }
    char small[64], *text = s.len < 64 ? small : ae_alloc(s.len + 1), *end;
    memcpy(text, s.ptr, s.len);
    text[s.len] = 0;
    // Only what the language itself would accept, not all that `strtod` does
    bool ok = text[0] != '+', digits = false;
    char* word = text + (text[0] == '-');
    if (!strcasecmp(word, "inf") || !strcasecmp(word, "infinity") || !strcasecmp(word, "nan")) digits = true;
    else for (char* c = word; *c; c++) {
        if (*c >= '0' && *c <= '9') digits = true;
        else if (!(*c == '.' || *c == 'e' || *c == 'E' || ((*c == '-' || *c == '+') && c > word && (c[-1] == 'e' || c[-1] == 'E')))) ok = false;
    }
    *out = ae_strtod(text, &end, narrow);
    ok = ok && digits && *end == 0 && end != text;
    if (s.len >= 64) ae_free(text);
    return ok;
}

// ---- Regions --------------------------------------------------------------

typedef struct ae_chunk { struct ae_chunk* next; size_t used, size; } ae_chunk;
typedef struct ae_late { struct ae_late* next; void (*drop)(void*); } ae_late;
typedef struct ae_region { ae_chunk* chunks; ae_late* late; } ae_region;

AE_COLD static void ae_more_region(ae_region* r, size_t n) {
    size_t size = r->chunks ? r->chunks->size * 2 : 4096;
    if (size > 1 << 20) size = 1 << 20;
    if (size < n + 64) size = n + 64;
    ae_chunk* c = ae_alloc(size);
    *c = (ae_chunk){r->chunks, (sizeof(ae_chunk) + 15) & ~(size_t)15, size};
    r->chunks = c;
}

// Without a region, the memory stays for as long as the program runs.
static inline void* ae_region_alloc(ae_region* r, size_t n) {
    if (!r) return ae_alloc(n);
    n = (n + 15) & ~(size_t)15;
    if (AE_UNLIKELY(!r->chunks || r->chunks->size - r->chunks->used < n)) ae_more_region(r, n);
    void* p = (char*)r->chunks + r->chunks->used;
    r->chunks->used += n;
    return p;
}

// Like `ae_region_alloc`, for a value that has to be cleaned up
static void* ae_region_alloc_late(ae_region* r, size_t n, void (*drop)(void*)) {
    if (!r) return ae_alloc(n);
    ae_late* late = ae_region_alloc(r, 16 + n);
    late->next = r->late;
    late->drop = drop;
    r->late = late;
    return (char*)late + 16;
}

static void ae_region_end(ae_region* r) {
    // The last value goes first.
    while (r->late) {
        ae_late* late = r->late;
        r->late = late->next;
        late->drop((char*)late + 16);
    }
    while (r->chunks) {
        ae_chunk* next = r->chunks->next;
        ae_free(r->chunks);
        r->chunks = next;
    }
}

// ---- Function values and generators ---------------------------------------

// `views`: what the function returns still belongs to someone else.
typedef struct ae_env { size_t count; void (*drop)(struct ae_env*); bool views; } ae_env;
typedef struct { void* code; ae_env* env; } ae_fn;

// For functions that return views but keep nothing. It is never freed.
static ae_env ae_only_views = {SIZE_MAX / 2, 0, true};

// Constants can have function values, so several threads may count them.
static inline size_t ae_count(size_t* count, size_t by) {
    return ae_others ? __atomic_add_fetch(count, by, __ATOMIC_ACQ_REL) : (*count += by);
}

static inline bool ae_views(ae_fn f) { return f.env && f.env->views; }

static inline ae_fn ae_keep_fn(ae_fn f) {
    if (f.env) ae_count(&f.env->count, 1);
    return f;
}

static inline void ae_drop_fn(ae_fn* f) {
    if (f->env && !ae_count(&f->env->count, (size_t)-1)) {
        if (f->env->drop) f->env->drop(f->env);
        ae_free(f->env);
    }
}

// `next` stores the next item, or returns false when there is none.
// If a generator passes on the elements of a sequence, `kind` tells where
// they come from.
enum { AE_NEW, AE_SAME, AE_SECOND, AE_ZIP };
typedef struct ae_gen {
    size_t count;
    bool (*next)(struct ae_gen*, void*);
    void (*end)(struct ae_gen*);
    struct ae_gen* from;
    uint8_t kind;
    uint8_t edits; // which sides of `zip` can be changed
    bool done, owned;
} ae_gen;

static void* ae_new_gen(size_t size, bool (*next)(ae_gen*, void*), void (*end)(ae_gen*), bool owned) {
    ae_gen* g = ae_zeroed(size);
    *g = (ae_gen){.count = 1, .next = next, .end = end, .owned = owned};
    return g;
}

static inline bool ae_next(ae_gen* g, void* out) {
    if (g->done) return false;
    if (g->next(g, out)) return true;
    g->done = true;
    return false;
}

static inline ae_gen* ae_keep_gen(ae_gen* g) {
    if (g) g->count++;
    return g;
}

static inline void ae_drop_gen(ae_gen** at) {
    ae_gen* g = *at;
    if (g && --g->count == 0) {
        if (g->end) g->end(g);
        ae_free(g);
    }
}

typedef struct { ae_gen head; ae_slice part[2]; size_t size[2], i; } ae_zip;

static ae_gen* ae_new_zip(ae_slice a, ae_slice b, size_t m, size_t n, bool (*next)(ae_gen*, void*)) {
    ae_zip* g = ae_new_gen(sizeof *g, next, 0, false);
    g->head.kind = AE_ZIP;
    g->part[0] = a;
    g->part[1] = b;
    g->size[0] = m;
    g->size[1] = n;
    return (ae_gen*)g;
}

// The element that a part of the last item is a copy of, if it can be
// changed. `path` leads to the part, and `used` steps of it to the element.
static void* ae_where(ae_gen* g, const uint8_t* path, int n, int* used) {
    int i = 0;
    while (g->kind == AE_SAME || g->kind == AE_SECOND) {
        if (g->kind == AE_SECOND && (i >= n || path[i++] != 1)) return 0;
        g = g->from;
    }
    if (g->kind != AE_ZIP || i >= n || !(g->edits >> path[i] & 1)) return 0;
    ae_zip* z = (void*)g;
    int side = path[i];
    *used = i + 1;
    return (char*)z->part[side].ptr + (z->i - 1) * z->size[side];
}

static bool ae_can_edit(ae_gen* g) {
    while (g->kind == AE_SAME || g->kind == AE_SECOND) g = g->from;
    return g->edits != 0;
}

// The numbers of a range
typedef struct { ae_gen head; i128 next, last; int size; bool down, endless; } ae_counter;

static bool ae_next_number(ae_gen* head, void* out) {
    ae_counter* g = (void*)head;
    if (g->next > g->last) return false;
    i128 n = g->down ? g->last-- : g->next++;
    memcpy(out, &n, (size_t)g->size);
    return true;
}

// A range without an end stops after `most`, the last number of the type.
static ae_gen* ae_count_up(ae_range r, int size, i128 most, const char* at) {
    if (!r.has_lo) ae_trap(at, "this range has no start");
    ae_counter* g = ae_new_gen(sizeof *g, ae_next_number, 0, false);
    g->next = r.lo;
    g->last = r.has_hi ? r.hi - 1 : most;
    g->size = size;
    g->endless = !r.has_hi;
    return (ae_gen*)g;
}

// Turns the numbers of a range around. Returns whether it was one.
static bool ae_turn(ae_gen* head, const char* at) {
    ae_counter* g = (void*)head;
    if (head->next != ae_next_number || head->count > 1) return false;
    if (g->endless) ae_trap(at, "a range without an end can't be reversed");
    g->down = !g->down;
    return true;
}

// ---- Sorting --------------------------------------------------------------

// Sorts numbers by one byte after another, starting with the lowest. That
// takes the same few steps for each number, however many there are. `flip` is
// the sign bit, or 0.
#define AE_SORT(name, T)                                                                       \
    static void name(T* x, size_t n, T flip) {                                                 \
        size_t up = 1, down = 1;                                                               \
        while (up < n && (T)(x[up - 1] ^ flip) <= (T)(x[up] ^ flip)) up++;                     \
        if (up == n) return;                                                                   \
        while (down < n && (T)(x[down - 1] ^ flip) >= (T)(x[down] ^ flip)) down++;             \
        if (down == n) {                                                                       \
            for (size_t i = 0; i < n / 2; i++) { T t = x[i]; x[i] = x[n - 1 - i]; x[n - 1 - i] = t; } \
            return;                                                                            \
        }                                                                                      \
        if (n < 128) {                                                                         \
            for (size_t i = 1; i < n; i++) {                                                   \
                T v = x[i];                                                                    \
                size_t j = i;                                                                  \
                for (; j && (T)(x[j - 1] ^ flip) > (T)(v ^ flip); j--) x[j] = x[j - 1];        \
                x[j] = v;                                                                      \
            }                                                                                  \
            return;                                                                            \
        }                                                                                      \
        size_t count[sizeof(T)][256] = {{0}};                                                  \
        for (size_t i = 0; i < n; i++)                                                         \
            for (size_t k = 0; k < sizeof(T); k++) count[k][(T)(x[i] ^ flip) >> (k * 8) & 255]++; \
        T *from = x, *other = ae_alloc(n * sizeof *x), *to = other;                            \
        for (size_t k = 0; k < sizeof(T); k++) {                                               \
            size_t* c = count[k];                                                              \
            if (c[(T)(from[0] ^ flip) >> (k * 8) & 255] == n) continue;                        \
            size_t at = 0;                                                                     \
            for (int b = 0; b < 256; b++) { size_t m = c[b]; c[b] = at; at += m; }             \
            for (size_t i = 0; i < n; i++) to[c[(T)(from[i] ^ flip) >> (k * 8) & 255]++] = from[i]; \
            T* t = from; from = to; to = t;                                                    \
        }                                                                                      \
        if (from != x) memcpy(x, from, n * sizeof *x);                                         \
        ae_free(other);                                                                        \
    }
AE_SORT(ae_sort_8, uint8_t)
AE_SORT(ae_sort_16, uint16_t)
AE_SORT(ae_sort_32, uint32_t)
AE_SORT(ae_sort_64, uint64_t)

// ---- Hashing --------------------------------------------------------------

// Different in each process, so that nobody can prepare keys that all lead to
// the same place of a map. The first is where every hash starts.
static uint64_t ae_seed[2];

static void ae_make_seed(void) {
#ifdef _WIN32
    unsigned parts[4];
    for (int i = 0; i < 4; i++) if (rand_s(&parts[i])) ae_trap("start", "the system gives no random numbers");
    memcpy(ae_seed, parts, sizeof ae_seed);
#else
    size_t got = 0;
    while (got < sizeof ae_seed) {
        ssize_t n = getrandom((char*)ae_seed + got, sizeof ae_seed - got, 0);
        if (n < 0 && errno != EINTR) ae_trap("start", "the system gives no random numbers");
        if (n > 0) got += (size_t)n;
    }
#endif
    ae_seed[1] |= 1;
}

// Every bit of the product counts, the upper half too. Without the seed,
// nobody can tell which numbers give the same result.
static inline uint64_t ae_mix(uint64_t h, uint64_t x) {
    u128 product = (u128)(h ^ x) * ae_seed[1];
    return (uint64_t)product ^ (uint64_t)(product >> 64);
}

static inline uint64_t ae_mix_bytes(uint64_t h, ae_slice s) {
    const char* p = s.ptr;
    size_t n = s.len;
    h = ae_mix(h, n);
    if (n > 8) {
        const char* last = p + n - 8;
        for (; p < last; p += 8) h = ae_mix(h, ae_load_8(p));
        return ae_mix(h, ae_load_8(last));
    }
    return n ? ae_mix(h, ae_load_few(p, n)) : h;
}

// ---- Maps and pools -------------------------------------------------------

// Entries are in the order in which they were added. They begin with their
// hash, except if the key is a plain number: hashing that again is faster than
// reading more memory. `index` has the number of an entry plus one, at the
// place that its hash leads to. The bits above are from the hash, so that most
// wrong entries needn't be looked at. `gone` has a bit for each entry that was
// removed, and is null until the first one is. `last` is the entry that `get`
// has found last, or null: programs often change what they have just looked at.
typedef struct { size_t used, cap, mask; uint32_t* index; char* entries; uint64_t* gone; void* last; } ae_table;
// Gives the hash of an entry that doesn't have it, or is null if all have it.
typedef uint64_t (*ae_rehash)(const void*);
typedef struct { size_t len; ae_table* table; } ae_map;
typedef struct { size_t len; ae_vec slots, free; } ae_pool;

static inline bool ae_gone(const ae_table* t, size_t i) {
    return AE_UNLIKELY(t->gone != 0) && t->gone[i / 64] >> (i % 64) & 1;
}

#define AE_ENTRIES(E, m, e) \
    for (size_t i_ = 0; (m)->table && i_ < (m)->table->used; i_++) \
        for (struct E* e = ae_gone((m)->table, i_) ? 0 : (struct E*)(m)->table->entries + i_; e; e = 0)

static void ae_free_table(ae_table* t) {
    if (!t) return;
    ae_free(t->index);
    ae_free(t->entries);
    ae_free(t->gone);
    ae_free(t);
}

// Makes room for one more, and leaves out what was removed.
AE_COLD static void ae_grow_table(ae_map* m, size_t size, ae_rehash rehash) {
    ae_table* old = m->table;
    size_t cap = 8;
    while (cap < m->len * 2 || cap == m->len) cap *= 2;
    if (cap > UINT32_MAX / 4) ae_trap("memory", "there is no memory for %zu entries", cap);
    ae_table* t = ae_alloc(sizeof *t);
    *t = (ae_table){0, cap, cap * 2 - 1, ae_zeroed(cap * 2 * sizeof(uint32_t)), ae_alloc(cap * size), 0, 0};
    for (size_t i = 0; old && i < old->used; i++) {
        if (ae_gone(old, i)) continue;
        char* e = old->entries + i * size;
        uint64_t hash;
        if (rehash) hash = rehash(e);
        else memcpy(&hash, e, 8);
        memcpy(t->entries + t->used * size, e, size);
        size_t at = (hash >> 7) & t->mask;
        while (t->index[at]) at = (at + 1) & t->mask;
        t->index[at] = (uint32_t)++t->used | ((uint32_t)(hash >> 32) & ~(uint32_t)t->mask);
    }
    ae_free_table(old);
    m->table = t;
}

// The caller fills in the entry that this gives.
static void* ae_add_entry(ae_map* m, uint64_t hash, size_t size, ae_rehash rehash) {
    if (!m->table || m->table->used == m->table->cap) ae_grow_table(m, size, rehash);
    ae_table* t = m->table;
    char* e = t->entries + t->used * size;
    if (!rehash) memcpy(e, &hash, 8);
    size_t at = (hash >> 7) & t->mask;
    while (t->index[at]) at = (at + 1) & t->mask;
    t->index[at] = (uint32_t)++t->used | ((uint32_t)(hash >> 32) & ~(uint32_t)t->mask);
    m->len++;
    return e;
}

// The entry keeps its place in the index, so that others are still found.
static void ae_remove_entry(ae_map* m, void* e, size_t size) {
    ae_table* t = m->table;
    size_t i = (size_t)((char*)e - t->entries) / size;
    if (!t->gone) t->gone = ae_zeroed((t->cap + 63) / 64 * sizeof *t->gone);
    t->gone[i / 64] |= (uint64_t)1 << (i % 64);
    t->last = 0;
    m->len--;
}

// ---- Bits and numbers -----------------------------------------------------

static inline uint32_t ae_ones(u128 x) {
    return (uint32_t)(__builtin_popcountll((uint64_t)x) + __builtin_popcountll((uint64_t)(x >> 64)));
}
static inline uint32_t ae_leading(u128 x) {
    uint64_t hi = (uint64_t)(x >> 64), lo = (uint64_t)x;
    return hi ? (uint32_t)__builtin_clzll(hi) : lo ? 64 + (uint32_t)__builtin_clzll(lo) : 128;
}
static inline uint32_t ae_trailing(u128 x) {
    uint64_t hi = (uint64_t)(x >> 64), lo = (uint64_t)x;
    return lo ? (uint32_t)__builtin_ctzll(lo) : hi ? 64 + (uint32_t)__builtin_ctzll(hi) : 128;
}

static bool ae_power(i128 x, uint32_t n, i128* out) {
    i128 r = 1;
    while (true) {
        if (n & 1 && __builtin_mul_overflow(r, x, &r)) return false;
        n >>= 1;
        if (!n) break;
        if (__builtin_mul_overflow(x, x, &x)) return false;
    }
    *out = r;
    return true;
}

static inline void ae_pause(void) {
#if defined(__x86_64__)
    __builtin_ia32_pause();
#elif defined(__aarch64__)
    __asm__ volatile("yield");
#endif
}

// One flag, or several of them behind the upper bit
static inline uint8_t ae_flags(uint8_t tag) { return tag & 128 ? tag & 127 : (uint8_t)(1 << tag); }

static inline int ae_map_flags(uint8_t f) {
    return (f & 1 ? MAP_SHARED : 0) | (f & 2 ? MAP_PRIVATE : 0) | (f & 4 ? MAP_ANONYMOUS : 0) | (f & 8 ? MAP_FIXED : 0);
}

// ---- Files ----------------------------------------------------------------

// The number of the variant of `io.Error`. The last one keeps the code.
static uint8_t ae_io_kind(int e) {
    switch (e) {
        case ENOENT: return 0;
        case EACCES: case EPERM: return 1;
        case EEXIST: return 2;
        case EINTR: return 3;
        default: return 5;
    }
}

// A path as C wants it. One with a zero byte in it can't exist.
static char* ae_path(ae_slice s) {
    errno = 0;
    return s.len && memchr(s.ptr, 0, s.len) ? 0 : strndup(s.len ? s.ptr : "", s.len);
}

static int ae_open(ae_slice path, int flags) {
    char* p = ae_path(path);
    if (!p) return -1;
    int fd;
    do fd = open(p, flags | O_CLOEXEC, 0666);
    while (fd < 0 && errno == EINTR);
    int e = errno;
    ae_free(p);
    errno = e;
    return fd;
}

// What `File.open` does for `Read`, `Write`, `Append` and `ReadWrite`
static const int ae_modes[] = {O_RDONLY, O_WRONLY | O_CREAT | O_TRUNC, O_WRONLY | O_CREAT | O_APPEND, O_RDWR};

static bool ae_write_file(int fd, ae_slice s) {
    const char* p = s.ptr;
    for (size_t n = s.len; n > 0;) {
        ssize_t k = write(fd, p, n);
        if (k < 0 && errno == EINTR) continue;
        if (k == 0) errno = 0;
        if (k <= 0) return false;
        p += k;
        n -= (size_t)k;
    }
    return true;
}

static bool ae_write_path(ae_slice path, ae_slice s) {
    int fd = ae_open(path, ae_modes[1]);
    if (fd < 0) return false;
    bool good = ae_write_file(fd, s);
    int e = errno;
    close(fd);
    errno = e;
    return good;
}

// The new content is there at once or not at all.
static bool ae_write_atomic(ae_slice path, ae_slice s) {
    char* to = ae_path(path);
    if (!to) return false;
    char* part;
    if (asprintf(&part, "%s.%d.part", to, (int)getpid()) < 0) ae_trap("memory", "there is no memory for a path");
    bool good = ae_write_path((ae_slice){part, strlen(part)}, s) && rename(part, to) == 0;
    int e = errno;
    ae_free(part);
    ae_free(to);
    errno = e;
    return good;
}

static bool ae_read_path(ae_slice path, ae_vec* out) {
    int fd = ae_open(path, O_RDONLY);
    if (fd < 0) return false;
    struct stat info;
    size_t size = fstat(fd, &info) == 0 && info.st_size > 0 ? (size_t)info.st_size + 1 : 1 << 12;
    while (true) {
        ae_reserve(out, out->cap ? 1 << 12 : size, 1);
        ssize_t k = read(fd, (char*)out->data + out->len, out->cap - out->len);
        if (k < 0 && errno == EINTR) continue;
        int e = errno;
        if (k <= 0) close(fd);
        if (k < 0) ae_free_vec(out);
        errno = e;
        if (k <= 0) return k == 0;
        out->len += (size_t)k;
    }
}

static bool ae_exists(ae_slice path) {
    char* p = ae_path(path);
    struct stat info;
    bool found = p && stat(p, &info) == 0;
    ae_free(p);
    return found;
}

static bool ae_unlink(ae_slice path) {
    char* p = ae_path(path);
    if (!p) return false;
    bool good = unlink(p) == 0;
    int e = errno;
    ae_free(p);
    errno = e;
    return good;
}

// ---- Tasks ----------------------------------------------------------------

// The tasks of a thread take turns, and never move to another one. Each has a
// stack of its own, and goes on until it has to wait. Whoever is ready runs in
// the order of the numbers, round after round.

typedef struct ae_task ae_task;

// How other threads reach the tasks of this one
typedef struct {
    ae_lock lock;
    ae_task* mail; // tasks that others want to wake
    int bell;      // rings when there is mail and the thread sleeps
    int news;      // rings when a job of this thread is done, or -1; belongs to `ae_news_lock`
    bool sleeps;
} ae_thread;

// Someone who waits for something. The list is in the thing itself.
typedef struct ae_waiter {
    ae_task* task;
    struct ae_waiter *before, *after;
    struct ae_queue* queue;
    bool later;   // only wants to know about failures
    bool* failed; // is set if the task that it waits for has failed
} ae_waiter;
typedef struct ae_queue { ae_waiter* first; } ae_queue;

// The tasks of a `scope`
typedef struct ae_scope { ae_task *first, *last; struct ae_scope* outer; } ae_scope;

// A call of `with_timeout`
typedef struct ae_limit { int64_t end; struct ae_limit* outer; ae_scope* scopes; } ae_limit;

typedef struct {
    size_t size; // of the result
    void (*run)(ae_task*);
    void (*drop)(void*);
    void (*show)(const void*, ae_vec*); // the error, if the result can be one
    bool fallible;
} ae_task_kind;

typedef struct ae_stack { ucontext_t context; struct ae_stack* next; char* memory; void* fiber; } ae_stack;

// The tool that looks for races has to know about stacks.
#if defined(__SANITIZE_THREAD__)
#define AE_WATCHED
#elif defined(__has_feature)
#if __has_feature(thread_sanitizer)
#define AE_WATCHED
#endif
#endif
#ifdef AE_WATCHED
void* __tsan_get_current_fiber(void);
void* __tsan_create_fiber(unsigned);
void __tsan_destroy_fiber(void*);
void __tsan_switch_to_fiber(void*, unsigned);
#define AE_GO_TO(s) (((s)->fiber ? 0 : ((s)->fiber = __tsan_create_fiber(0))), __tsan_switch_to_fiber((s)->fiber, 0))
#else
#define AE_GO_TO(s) ((void)0)
#endif

struct ae_task {
    size_t count;
    const ae_task_kind* kind;
    const char* at;       // where it was started
    const char* waits_at; // where it is now, if it waits
    ae_fn f;
    int64_t id;
    ae_stack* stack;
    ae_task* next;   // in its scope, or in `ae_loose`
    ae_task* before; // in `ae_loose`
    ae_queue finished;
    ae_scope* scopes; // from the innermost one on
    ae_limit* limits;
    ae_limit* stop_at; // the time limit that stops it, or null
    int64_t wake;
    size_t timer; // its place in the list of timers, plus one
    int shield;   // while this isn't 0, nothing can stop it
    ae_thread* thread;
    ae_task* mail; // the next one in the mail of its thread
    bool mailed;
    bool done, cancelled, queued, has;
    _Alignas(16) char result[];
};

static ae_thread ae_first_thread = {.bell = -1, .news = -1};
// The job that this thread works on. Its flag is atomic.
static AE_LOCAL const bool* ae_job_cancelled;
static AE_LOCAL ae_thread* ae_here;
static AE_LOCAL ae_task ae_first_task;
static AE_LOCAL ae_task* ae_current;
// The current task takes down its calls: every function cleans up and returns.
static AE_LOCAL bool ae_unwinding;
static AE_LOCAL int64_t ae_position = 0, ae_task_count = 0;
static AE_LOCAL ae_stack *ae_spare_stacks, *ae_left_stack;
static AE_LOCAL int ae_events = -1, ae_socket_waits = 0;

#define AE_NEVER INT64_MAX
#define AE_TASK_STACK ((size_t)16 << 20)

static int64_t ae_now(void);

// Tasks that are ready: those that come later in this round, and the others.
// The smallest number is at the front.
typedef struct { ae_task** items; size_t len, cap; } ae_heap;
static AE_LOCAL ae_heap ae_round, ae_next_round, ae_timers;

static ae_task** ae_heap_room(ae_heap* h) {
    if (h->len == h->cap) {
        h->cap = h->cap ? h->cap * 2 : 64;
        h->items = ae_resize(h->items, h->cap * sizeof *h->items);
        if (!h->items) ae_trap("memory", "there is no memory for %zu tasks", h->cap);
    }
    return &h->items[h->len++];
}

static void ae_heap_push(ae_heap* h, ae_task* t) {
    ae_heap_room(h);
    size_t i = h->len - 1;
    for (; i && h->items[(i - 1) / 2]->id > t->id; i = (i - 1) / 2) h->items[i] = h->items[(i - 1) / 2];
    h->items[i] = t;
}

static ae_task* ae_heap_pop(ae_heap* h) {
    ae_task *top = h->items[0], *t = h->items[--h->len];
    size_t i = 0;
    for (size_t c; (c = i * 2 + 1) < h->len; i = c) {
        if (c + 1 < h->len && h->items[c + 1]->id < h->items[c]->id) c++;
        if (h->items[c]->id >= t->id) break;
        h->items[i] = h->items[c];
    }
    h->items[i] = t;
    return top;
}

static void ae_timer_put(size_t i, ae_task* t) {
    ae_timers.items[i] = t;
    t->timer = i + 1;
}

// Moves a timer to its place, up or down.
static void ae_timer_settle(size_t i, ae_task* t) {
    for (; i && ae_timers.items[(i - 1) / 2]->wake > t->wake; i = (i - 1) / 2) ae_timer_put(i, ae_timers.items[(i - 1) / 2]);
    for (size_t c; (c = i * 2 + 1) < ae_timers.len; i = c) {
        if (c + 1 < ae_timers.len && ae_timers.items[c + 1]->wake < ae_timers.items[c]->wake) c++;
        if (ae_timers.items[c]->wake >= t->wake) break;
        ae_timer_put(i, ae_timers.items[c]);
    }
    ae_timer_put(i, t);
}

static void ae_timer_remove(ae_task* t) {
    if (!t->timer) return;
    size_t i = t->timer - 1;
    t->timer = 0;
    ae_task* last = ae_timers.items[--ae_timers.len];
    if (last != t) ae_timer_settle(i, last);
}

static void ae_wake(ae_task* t) {
    if (t->queued || t->done) return;
    t->queued = true;
    ae_heap_push(t->id > ae_position ? &ae_round : &ae_next_round, t);
}

static void ae_wake_all(ae_queue* q) {
    for (ae_waiter* w = q->first; w; w = w->after) ae_wake(w->task);
}

static void ae_enqueue(ae_queue* q, ae_waiter* w) {
    w->queue = q;
    w->after = q->first;
    if (q->first) q->first->before = w;
    q->first = w;
}

static void ae_dequeue(ae_waiter* w) {
    if (!w->queue) return;
    if (w->before) w->before->after = w->after;
    else w->queue->first = w->after;
    if (w->after) w->after->before = w->before;
    w->queue = 0;
}

// The list of what this thread waits for
static void ae_need_events(void) {
    if (ae_events < 0) ae_events = epoll_create1(EPOLL_CLOEXEC);
}

// Sockets that became ready wake their tasks.
static void ae_poll(int milliseconds) {
    struct epoll_event events[64];
    int n = epoll_wait(ae_events, events, 64, milliseconds);
    for (int i = 0; i < n; i++) {
        if (events[i].data.ptr == ae_here) {
            eventfd_t count;
            eventfd_read(ae_here->bell, &count);
            continue;
        }
        if (events[i].data.ptr) ae_wake(events[i].data.ptr);
    }
}

static inline bool ae_job_is_cancelled(void) {
    return AE_UNLIKELY(ae_job_cancelled != 0) && __atomic_load_n(ae_job_cancelled, __ATOMIC_RELAXED);
}

static inline bool ae_has_mail(void) { return __atomic_load_n(&ae_here->mail, __ATOMIC_RELAXED) != 0; }

// Wakes the tasks that other threads want to wake. A task that has finished
// must not be in there any more: call this before one is freed.
static void ae_read_mail(void) {
    ae_take_lock(&ae_here->lock);
    if (ae_job_is_cancelled()) ae_first_task.cancelled = true;
    for (ae_task* t = ae_here->mail; t; t = t->mail) {
        t->mailed = false;
        ae_wake(t);
    }
    __atomic_store_n(&ae_here->mail, 0, __ATOMIC_RELAXED);
    ae_give_lock(&ae_here->lock);
}

// Only for those who have the lock of that thread
static void ae_ring(ae_thread* there) {
    if (there->sleeps) eventfd_write(there->bell, 1);
    there->sleeps = false;
}

// Wakes a task of any thread. It has to be sure that the task doesn't end
// meanwhile.
static void ae_wake_there(ae_task* t) {
    ae_thread* there = t->thread;
    if (there == ae_here) {
        ae_wake(t);
        return;
    }
    ae_take_lock(&there->lock);
    if (!t->mailed) {
        t->mailed = true;
        t->mail = there->mail;
        __atomic_store_n(&there->mail, t, __ATOMIC_RELAXED);
    }
    ae_ring(there);
    ae_give_lock(&there->lock);
}

// Whether the thread can wait for its bell. If there is mail, it can't.
static bool ae_fall_asleep(void) {
    ae_take_lock(&ae_here->lock);
    bool can = ae_here->sleeps = !ae_here->mail;
    ae_give_lock(&ae_here->lock);
    return can;
}

static void ae_expire(void) {
    int64_t now = ae_now();
    while (ae_timers.len && ae_timers.items[0]->wake <= now) {
        ae_task* t = ae_timers.items[0];
        ae_timer_remove(t);
        ae_wake(t);
    }
}

// The next task that is ready
static ae_task* ae_choose(void) {
    static AE_LOCAL unsigned turns;
    while (true) {
        if (AE_UNLIKELY(ae_has_mail())) ae_read_mail();
        if (ae_timers.len) ae_expire();
        if (ae_socket_waits && ++turns % 64 == 0) ae_poll(0);
        if (!ae_round.len) {
            ae_heap h = ae_round;
            ae_round = ae_next_round;
            ae_next_round = h;
        }
        if (ae_round.len) {
            ae_task* t = ae_heap_pop(&ae_round);
            t->queued = false;
            ae_position = t->id;
            return t;
        }
        // Nobody can go on: wait for time to pass or for the network.
        ae_flush();
        ae_position = -1;
        int64_t left = ae_timers.len ? ae_timers.items[0]->wake - ae_now() : AE_NEVER;
        if (left <= 0) continue;
        bool others = ae_busy_others;
        // The last of the others may have left some mail.
        if (others ? !ae_fall_asleep() : ae_has_mail()) continue;
        if (ae_socket_waits || others) {
            ae_poll(left == AE_NEVER ? -1 : left > (int64_t)1000000000000 ? 1000000 : (int)((left + 999999) / 1000000));
        } else if (left != AE_NEVER) {
            struct timespec t = {left / 1000000000, left % 1000000000};
            nanosleep(&t, 0);
        } else {
            ae_trap(ae_first_task.waits_at, "every task is waiting for another one, so none can go on");
        }
    }
}

static void ae_task_main(void);

#ifdef _WIN32
static void CALLBACK ae_w32_task(void* nothing) {
    (void)nothing;
    ULONG room = 1 << 16; // for the message that the stack is full
    SetThreadStackGuarantee(&room);
    ae_task_main();
}

// A fiber that has finished can't start again, so each task gets a new one.
static ae_stack* ae_new_stack(void) {
    ae_stack* s = ae_spare_stacks;
    if (s) {
        ae_spare_stacks = s->next;
        DeleteFiber(s->context);
    } else {
        s = ae_zeroed(sizeof *s);
    }
    // Only the memory that is used counts.
    s->context = CreateFiberEx(0, AE_TASK_STACK, FIBER_FLAG_FLOAT_SWITCH, ae_w32_task, 0);
    if (!s->context) ae_trap("memory", "there is no memory for one more task");
    return s;
}
#else
static ae_stack* ae_new_stack(void) {
    ae_stack* s = ae_spare_stacks;
    if (s) {
        ae_spare_stacks = s->next;
    } else {
        // Only the memory that is used counts.
        char* m = mmap(0, AE_TASK_STACK, PROT_READ | PROT_WRITE, MAP_PRIVATE | MAP_ANONYMOUS | MAP_NORESERVE, -1, 0);
        if (m == MAP_FAILED || mprotect(m, 1 << 12, PROT_NONE)) ae_trap("memory", "there is no memory for one more task");
        s = (ae_stack*)(m + AE_TASK_STACK - ((sizeof *s + 63) & ~(size_t)63));
        s->memory = m;
    }
    getcontext(&s->context);
    s->context.uc_stack.ss_sp = s->memory;
    s->context.uc_stack.ss_size = (size_t)((char*)s - s->memory);
    s->context.uc_link = 0;
    makecontext(&s->context, ae_task_main, 0);
    return s;
}
#endif

// A finished task is still on its stack until the next one runs.
static void ae_arrive(void) {
    if (ae_left_stack) {
        ae_left_stack->next = ae_spare_stacks;
        ae_spare_stacks = ae_left_stack;
        ae_left_stack = 0;
    }
}

// Lets others run until someone wakes the current task.
static void ae_switch(void) {
    ae_task *me = ae_current, *next = ae_choose();
    if (next == me) return;
    if (!next->stack) next->stack = ae_new_stack();
    ae_current = next;
    AE_GO_TO(next->stack);
    swapcontext(&me->stack->context, &next->stack->context);
    ae_arrive();
}

static void ae_cancel(ae_task* t) {
    if (t->done || t->cancelled) return;
    t->cancelled = true;
    ae_wake(t);
}

static bool ae_wait(ae_queue* q, int64_t until, const char* at);

// Stops the tasks that the current one has started since `until`.
static void ae_stop_children(ae_scope* until, const char* at) {
    for (ae_scope* s = ae_current->scopes; s != until; s = s->outer)
        for (ae_task* t = s->first; t; t = t->next) ae_cancel(t);
    for (ae_scope* s = ae_current->scopes; s != until; s = s->outer)
        for (ae_task* t = s->first; t; t = t->next)
            while (!t->done) ae_wait(&t->finished, AE_NEVER, at);
}

// Whether the current task was cancelled or ran out of time. If so, all
// calls up to the one that set the limit have to return.
static bool ae_must_stop(const char* at) {
    ae_task* t = ae_current;
    if (t == &ae_first_task && ae_job_is_cancelled()) t->cancelled = true;
    if (t->shield || !(t->cancelled || t->limits)) return false;
    ae_limit* outermost = 0;
    if (!t->cancelled) {
        int64_t now = ae_now();
        for (ae_limit* l = t->limits; l; l = l->outer) if (l->end <= now) outermost = l;
        if (!outermost) return false;
    }
    t->shield++;
    ae_stop_children(outermost ? outermost->scopes : 0, at);
    if (t->cancelled && outermost) {
        outermost = 0;
        ae_stop_children(0, at);
    }
    t->shield--;
    t->stop_at = outermost;
    ae_unwinding = true;
    return true;
}

// Waits until someone calls `ae_wake_all` for the queue, or until a time.
// The caller has to check then whether it can go on. Returns false if the
// task has to stop.
static bool ae_wait(ae_queue* q, int64_t until, const char* at) {
    ae_task* t = ae_current;
    if (ae_must_stop(at)) return false;
    ae_waiter w = {.task = t};
    if (q) ae_enqueue(q, &w);
    if (!t->shield) for (ae_limit* l = t->limits; l; l = l->outer) if (l->end < until) until = l->end;
    if (until != AE_NEVER) {
        t->wake = until;
        ae_heap_room(&ae_timers);
        ae_timer_settle(ae_timers.len - 1, t);
    }
    t->waits_at = at;
    ae_switch();
    ae_dequeue(&w);
    ae_timer_remove(t);
    return !(t->cancelled && !t->shield && ae_must_stop(at));
}

// Lets the others go first, for loops that wait for a change.
static void ae_yield(const char* at) {
    ae_pause();
    if (ae_must_stop(at) || (!ae_round.len && !ae_next_round.len && !ae_timers.len && !ae_socket_waits && !ae_has_mail())) return;
    ae_wake(ae_current);
    ae_current->waits_at = at;
    ae_switch();
    if (ae_current->cancelled) ae_must_stop(at);
}

static bool ae_failed(ae_task* t) { return t->has && t->kind->fallible && *(bool*)t->result; }

// `quiet`: it doesn't matter if the task has failed.
static void ae_release(ae_task* t, const char* at, bool quiet) {
    if (!t || --t->count) return;
    if (!quiet && !ae_current->shield && ae_failed(t)) {
        ae_vec text = {0};
        if (t->kind->show) t->kind->show(t->result, &text);
        ae_trap(at, "a task failed, but nobody joined it: %.*s", (int)text.len, (char*)text.data);
    }
    if (t->has && t->kind->drop) t->kind->drop(t->result);
    ae_free(t);
}

// Tasks outside of a `scope` that the job of this thread has started
static AE_LOCAL ae_task* ae_loose;

static void ae_task_main(void) {
    ae_arrive();
    ae_task* t = ae_current;
    if (!t->cancelled) t->kind->run(t);
    ae_unwinding = false;
    t->shield++;
    ae_drop_fn(&t->f);
    t->done = true;
    if (AE_UNLIKELY(ae_loose != 0) && (t == ae_loose || t->before)) {
        if (t->before) t->before->next = t->next;
        else ae_loose = t->next;
        if (t->next) t->next->before = t->before;
    }
    bool failed = ae_failed(t);
    for (ae_waiter* w = t->finished.first; w; w = w->after) {
        if (failed && w->failed) *w->failed = true;
        if (failed || !w->later) ae_wake(w->task);
    }
    t->shield--;
    ae_stack* mine = t->stack;
    if (AE_UNLIKELY(ae_has_mail())) ae_read_mail();
    ae_release(t, t->at, false);
    ae_task* next = ae_choose();
    if (!next->stack) next->stack = ae_new_stack();
    ae_left_stack = mine;
    ae_current = next;
    AE_GO_TO(next->stack);
    setcontext(&next->stack->context);
}

static ae_task* ae_spawn(const ae_task_kind* kind, ae_fn f, ae_scope* scope, const char* at) {
    ae_task* t = ae_zeroed(sizeof *t + kind->size);
    t->count = 2 + (scope != 0);
    t->kind = kind;
    t->at = at;
    t->f = ae_keep_fn(f);
    t->id = ++ae_task_count;
    t->thread = ae_here;
    if (scope) {
        if (scope->last) scope->last->next = t;
        else scope->first = t;
        scope->last = t;
    }
    if (!scope && ae_job_cancelled) {
        t->next = ae_loose;
        if (ae_loose) ae_loose->before = t;
        ae_loose = t;
    }
    ae_wake(t);
    return t;
}

// The tasks that a job has started end with it.
static void ae_end_loose(void) {
    for (ae_task* t = ae_loose; t; t = t->next) ae_cancel(t);
    for (ae_task* t; (t = ae_loose);) {
        t->count++;
        while (!t->done) ae_wait(&t->finished, AE_NEVER, t->at);
        ae_release(t, t->at, false);
    }
}

static void ae_open_scope(ae_scope* s) {
    *s = (ae_scope){0, 0, ae_current->scopes};
    ae_current->scopes = s;
}

static void ae_let_go(ae_scope* s, const char* at, bool quiet) {
    ae_current->scopes = s->outer;
    for (ae_task* t = s->first; t;) {
        ae_task* next = t->next;
        ae_release(t, at, quiet);
        t = next;
    }
    s->first = s->last = 0;
}

// The end of a `scope` waits for its tasks.
static bool ae_close_scope(ae_scope* s, const char* at) {
    for (ae_task* t = s->first; t; t = t->next)
        while (!t->done) if (!ae_wait(&t->finished, AE_NEVER, at)) return false;
    ae_let_go(s, at, false);
    return true;
}

// An error leaves the scope: that is the one which counts.
static void ae_cancel_scope(ae_scope* s) {
    for (ae_task* t = s->first; t; t = t->next) {
        ae_cancel(t);
        if (!ae_failed(t)) continue;
        if (t->kind->drop) t->kind->drop(t->result);
        t->has = false;
    }
}

// Waits for some tasks. After the first failure the others are cancelled.
static bool ae_wait_for(ae_task** tasks, size_t n, bool* failed, const char* at) {
    ae_waiter* w = ae_zeroed(n * sizeof *w);
    *failed = false;
    for (size_t i = 0; i < n; i++) {
        *failed |= ae_failed(tasks[i]);
        if (tasks[i]->done) continue;
        w[i] = (ae_waiter){.task = ae_current, .later = true, .failed = failed};
        ae_enqueue(&tasks[i]->finished, &w[i]);
    }
    bool told = false, stopped = false;
    for (size_t i = 0; i < n && !stopped;) {
        if (*failed && !told) {
            told = true;
            for (size_t j = i; j < n; j++) ae_cancel(tasks[j]);
        }
        if (tasks[i]->done) { i++; continue; }
        w[i].later = false;
        stopped = !ae_wait(0, AE_NEVER, at);
    }
    for (size_t i = 0; i < n; i++) ae_dequeue(&w[i]);
    ae_free(w);
    return !stopped;
}

// ---- Mutexes --------------------------------------------------------------

// `held` is 0 if a mutex is free, 1 if someone has it, and 2 if others may
// wait for that. The lists of those who wait share one lock.
static ae_lock ae_mutex_waits;

// Returns false if the task has to stop.
static bool ae_hold(uint32_t* held, ae_queue* waiting, const char* at) {
    // Most keep it only for a moment, and sleeping takes longer than that.
    for (int i = 0; i < (ae_others ? 200 : 1); i++) {
        uint32_t nobody = 0;
        if (__atomic_compare_exchange_n(held, &nobody, 1, false, __ATOMIC_ACQUIRE, __ATOMIC_RELAXED)) return true;
        ae_pause();
    }
    while (true) {
        ae_take_lock(&ae_mutex_waits);
        bool mine = !__atomic_exchange_n(held, 2, __ATOMIC_ACQUIRE);
        ae_waiter w = {.task = ae_current};
        if (!mine) ae_enqueue(waiting, &w);
        ae_give_lock(&ae_mutex_waits);
        if (mine) return true;
        bool good = ae_wait(0, AE_NEVER, at);
        ae_take_lock(&ae_mutex_waits);
        ae_dequeue(&w);
        ae_give_lock(&ae_mutex_waits);
        if (!good) return false;
    }
}

static void ae_let_loose(uint32_t* held, ae_queue* waiting) {
    if (AE_LIKELY(__atomic_exchange_n(held, 0, __ATOMIC_RELEASE) != 2)) return;
    ae_take_lock(&ae_mutex_waits);
    for (ae_waiter* w = waiting->first; w; w = w->after) ae_wake_there(w->task);
    ae_give_lock(&ae_mutex_waits);
}

// ---- Channels -------------------------------------------------------------

// What a job or a channel adds to the bell of the window, so that it knows why
// it rang
#define AE_NEWS ((eventfd_t)1 << 32)

// For `news` of each thread
static ae_lock ae_news_lock;
static AE_LOCAL bool ae_rang; // and the window hasn't heard it yet

static inline bool ae_has_window(void) { return ae_here->news >= 0; }

static void ae_ring_window(ae_thread* t) {
    ae_take_lock(&ae_news_lock);
    if (t->news >= 0) eventfd_write(t->news, AE_NEWS);
    ae_give_lock(&ae_news_lock);
}

static void ae_ring_own_window(void) {
    if (ae_rang) return;
    ae_rang = true;
    eventfd_write(ae_here->news, AE_NEWS);
}

// Both ends share this, perhaps on two threads. The lock is for all of it.
typedef struct {
    ae_lock lock;
    size_t count, first, room;
    ae_vec items;
    bool closed;
    ae_queue senders, receivers;
    ae_thread* looked; // the one with a window that found nothing in here
} ae_channel;

// Another thread can only start or end between two uses, so the lock isn't
// needed if there is none at the beginning.
static inline bool ae_lock_channel(ae_channel* c) {
    bool locked = ae_others;
    if (AE_UNLIKELY(locked)) ae_take_lock(&c->lock);
    return locked;
}
static inline void ae_unlock_channel(ae_channel* c, bool locked) {
    if (AE_UNLIKELY(locked)) ae_give_lock(&c->lock);
}

// Only with the lock, here and in the next three
static size_t ae_waiting(ae_channel* c) { return c->items.len - c->first; }

static void ae_wake_these(ae_queue* q) {
    for (ae_waiter* w = q->first; w; w = w->after) ae_wake_there(w->task);
}

// Draws a new frame if a window has looked for something in vain.
static void ae_tell_window(ae_channel* c) {
    if (AE_LIKELY(!c->looked)) return;
    ae_ring_window(c->looked);
    c->looked = 0;
}

static void ae_shut(ae_channel* c) {
    if (c->closed) return;
    c->closed = true;
    ae_wake_these(&c->senders);
    ae_wake_these(&c->receivers);
    ae_tell_window(c);
}

static ae_channel* ae_new_channel(size_t room) {
    ae_channel* c = ae_zeroed(sizeof *c);
    c->count = 2;
    c->room = room ? room : 1;
    return c;
}

static void ae_close_channel(ae_channel* c) {
    bool locked = ae_lock_channel(c);
    ae_shut(c);
    ae_unlock_channel(c, locked);
}

// One end is gone, so nobody has to wait at the other one any more. Returns
// whether that was the last end: then the caller frees what is left.
static bool ae_leave_channel(ae_channel* c) {
    bool locked = ae_lock_channel(c);
    ae_shut(c);
    bool last = !--c->count;
    ae_unlock_channel(c, locked);
    return last;
}

// Waits in one of the queues, and gives the lock away meanwhile.
static bool ae_wait_channel(ae_channel* c, ae_queue* q, bool* locked, const char* at) {
    ae_waiter w = {.task = ae_current};
    ae_enqueue(q, &w);
    ae_unlock_channel(c, *locked);
    bool good = ae_wait(0, AE_NEVER, at);
    *locked = ae_lock_channel(c);
    ae_dequeue(&w);
    return good;
}

typedef enum { AE_SENT, AE_CLOSED, AE_STOPPED } ae_sent;

// The channel owns the item only if it was sent.
static inline ae_sent ae_send_item(ae_channel* c, const void* item, size_t size, const char* at) {
    bool locked = ae_lock_channel(c);
    while (!c->closed && ae_waiting(c) >= c->room) {
        if (ae_wait_channel(c, &c->senders, &locked, at)) continue;
        ae_unlock_channel(c, locked);
        return AE_STOPPED;
    }
    bool open = !c->closed;
    if (open) {
        if (c->first > 32 && c->first * 2 > c->items.len) {
            memmove(c->items.data, (char*)c->items.data + c->first * size, ae_waiting(c) * size);
            c->items.len -= c->first;
            c->first = 0;
        }
        ae_reserve(&c->items, 1, size);
        memcpy((char*)c->items.data + c->items.len++ * size, item, size);
        ae_wake_these(&c->receivers);
        ae_tell_window(c);
    }
    ae_unlock_channel(c, locked);
    return open ? AE_SENT : AE_CLOSED;
}

// Returns false if there is nothing, or if the task has to stop.
static inline bool ae_receive_item(ae_channel* c, void* to, size_t size, bool waits, const char* at) {
    bool locked = ae_lock_channel(c), good = true;
    while (waits && good && !c->closed && !ae_waiting(c)) good = ae_wait_channel(c, &c->receivers, &locked, at);
    good = good && ae_waiting(c);
    if (good) {
        memcpy(to, (char*)c->items.data + c->first++ * size, size);
        ae_wake_these(&c->senders);
    }
    if (AE_UNLIKELY(ae_has_window())) {
        // Whoever takes only one in a frame needs another frame.
        if (ae_waiting(c)) ae_ring_own_window();
        else if (!c->closed) c->looked = ae_here;
    }
    ae_unlock_channel(c, locked);
    return good;
}

// ---- Network --------------------------------------------------------------

// An address is kept as text, in the usual form.
typedef struct { size_t len; char a[72]; } ae_address;
typedef union { struct sockaddr any; struct sockaddr_in v4; struct sockaddr_in6 v6; } ae_sockaddr;

static uint8_t ae_net_kind(int e) {
    switch (e) {
        case ECONNREFUSED: return 0;
        case ECONNRESET: case EPIPE: return 1;
        case ETIMEDOUT: return 2;
        case ENOTCONN: case ECONNABORTED: return 3;
        default: return 5;
    }
}

static socklen_t ae_read_address(ae_slice s, ae_sockaddr* out) {
    char text[72];
    *out = (ae_sockaddr){0};
    if (s.len < 3 || s.len >= sizeof text || memchr(s.ptr, 0, s.len)) return 0;
    memcpy(text, s.ptr, s.len);
    text[s.len] = 0;
    char* colon = strrchr(text, ':');
    if (!colon || !colon[1]) return 0;
    unsigned port = 0;
    for (char* c = colon + 1; *c; c++) {
        if (*c < '0' || *c > '9' || (port = port * 10 + (unsigned)(*c - '0')) > 65535) return 0;
    }
    *colon = 0;
    if (text[0] == '[' && colon[-1] == ']') {
        colon[-1] = 0;
        out->v6.sin6_family = AF_INET6;
        out->v6.sin6_port = htons((uint16_t)port);
        return inet_pton(AF_INET6, text + 1, &out->v6.sin6_addr) == 1 ? sizeof out->v6 : 0;
    }
    out->v4.sin_family = AF_INET;
    out->v4.sin_port = htons((uint16_t)port);
    return inet_pton(AF_INET, text, &out->v4.sin_addr) == 1 ? sizeof out->v4 : 0;
}

static bool ae_parse_address(ae_slice s, ae_address* out) {
    ae_sockaddr a;
    *out = (ae_address){0};
    if (!ae_read_address(s, &a)) return false;
    bool six = a.any.sa_family == AF_INET6;
    char host[INET6_ADDRSTRLEN];
    inet_ntop(a.any.sa_family, six ? (void*)&a.v6.sin6_addr : (void*)&a.v4.sin_addr, host, sizeof host);
    out->len = (size_t)snprintf(out->a, sizeof out->a, six ? "[%s]:%u" : "%s:%u", host, ntohs(six ? a.v6.sin6_port : a.v4.sin_port));
    return true;
}

// Waits until something can be done with a socket, which never blocks.
static bool ae_wait_socket(int fd, uint32_t events, const char* at) {
    ae_need_events();
    struct epoll_event e = {.events = events | EPOLLONESHOT, .data.ptr = ae_current};
    if (epoll_ctl(ae_events, EPOLL_CTL_MOD, fd, &e) && epoll_ctl(ae_events, EPOLL_CTL_ADD, fd, &e))
        ae_trap(at, "waiting for this socket isn't possible: %s", strerror(errno));
    ae_socket_waits++;
    bool good = ae_wait(0, AE_NEVER, at);
    ae_socket_waits--;
    // Someone else may have woken this task, so the socket could still do it.
    // A hang-up is always reported, perhaps when this task isn't there any more.
    e = (struct epoll_event){.events = EPOLLONESHOT};
    epoll_ctl(ae_events, EPOLL_CTL_MOD, fd, &e);
    return good;
}

// Waits until one of these files can be read, or until the time is over.
static bool ae_wait_files(ae_slice files, int32_t milliseconds, const char* at) {
    const int32_t* fds = files.ptr;
    ae_need_events();
    for (size_t i = 0; i < files.len; i++) {
        struct epoll_event e = {.events = EPOLLIN | EPOLLONESHOT, .data.ptr = ae_current};
        if (epoll_ctl(ae_events, EPOLL_CTL_ADD, fds[i], &e) && errno != EEXIST)
            ae_trap(at, "waiting for this file isn't possible: %s", strerror(errno));
    }
    ae_socket_waits++;
    ae_wait(0, ae_now() + (int64_t)(milliseconds > 0 ? milliseconds : 0) * 1000000, at);
    ae_socket_waits--;
    bool ready = false;
    for (size_t i = 0; i < files.len; i++) {
        epoll_ctl(ae_events, EPOLL_CTL_DEL, fds[i], 0);
        struct pollfd p = {.fd = fds[i], .events = POLLIN};
        if (poll(&p, 1, 0) > 0) ready = true;
    }
    return ready;
}

// Small messages are sent at once instead of waiting for more.
static int ae_no_delay(int fd) {
    int on = 1;
    setsockopt(fd, IPPROTO_TCP, TCP_NODELAY, &on, sizeof on);
    return fd;
}

static bool ae_would_block(void) { return errno == EAGAIN || errno == EWOULDBLOCK; }

// These give -1 for an error, with its number in `errno`, or if the task has
// to stop.
static int ae_connect(ae_slice to, const char* at) {
    ae_sockaddr a;
    socklen_t n = ae_read_address(to, &a);
    int fd = socket(a.any.sa_family, SOCK_STREAM | SOCK_NONBLOCK | SOCK_CLOEXEC, 0);
    if (fd < 0) return -1;
    int e = connect(fd, &a.any, n) ? errno : 0;
    if (e == EINPROGRESS) {
        socklen_t size = sizeof e;
        if (!ae_wait_socket(fd, EPOLLOUT, at)) e = EINTR;
        else if (getsockopt(fd, SOL_SOCKET, SO_ERROR, &e, &size)) e = errno;
    }
    if (!e) return ae_no_delay(fd);
    close(fd);
    errno = e;
    return -1;
}

static ssize_t ae_receive(int fd, ae_slice to, const char* at) {
    while (true) {
        ssize_t n = recv(fd, to.ptr, to.len, 0);
        if (n >= 0 || !ae_would_block()) return n;
        if (!ae_wait_socket(fd, EPOLLIN, at)) return -1;
    }
}

static ssize_t ae_send(int fd, ae_slice from, const char* at) {
    while (from.len) {
        ssize_t n = send(fd, from.ptr, from.len, MSG_NOSIGNAL);
        if (n >= 0 || !ae_would_block()) return n;
        if (!ae_wait_socket(fd, EPOLLOUT, at)) return -1;
    }
    return 0;
}

// Sends all of the parts, with one system call if the socket takes them.
static bool ae_send_all(int fd, const ae_slice* parts, size_t n, const char* at) {
    size_t skip = 0; // of the first part
    while (true) {
        while (n && skip >= parts->len) { skip -= parts->len; parts++; n--; }
        if (!n) return true;
        struct iovec v[16];
        size_t k = n < 16 ? n : 16;
        for (size_t i = 0; i < k; i++) v[i] = (struct iovec){parts[i].ptr, parts[i].len};
        v[0].iov_base = (char*)v[0].iov_base + skip;
        v[0].iov_len -= skip;
        struct msghdr m = {.msg_iov = v, .msg_iovlen = k};
        ssize_t sent = sendmsg(fd, &m, MSG_NOSIGNAL);
        if (sent >= 0) skip += (size_t)sent;
        else if (!ae_would_block() || !ae_wait_socket(fd, EPOLLOUT, at)) return false;
    }
}

static int ae_listen(ae_slice to, bool share) {
    ae_sockaddr a;
    socklen_t n = ae_read_address(to, &a);
    int fd = socket(a.any.sa_family, SOCK_STREAM | SOCK_NONBLOCK | SOCK_CLOEXEC, 0), on = 1;
    if (fd < 0) return -1;
    setsockopt(fd, SOL_SOCKET, SO_REUSEADDR, &on, sizeof on);
    if (share) setsockopt(fd, SOL_SOCKET, SO_REUSEPORT, &on, sizeof on);
    if (!bind(fd, &a.any, n) && !listen(fd, 4096)) return fd;
    int e = errno;
    close(fd);
    errno = e;
    return -1;
}

static int ae_accept(int fd, const char* at) {
    while (true) {
        int s = accept4(fd, 0, 0, SOCK_NONBLOCK | SOCK_CLOEXEC);
        if (s >= 0) return ae_no_delay(s);
        if (!ae_would_block() && errno != EINTR) return -1;
        if (ae_would_block() && !ae_wait_socket(fd, EPOLLIN, at)) return -1;
    }
}

// ---- The start of the program ---------------------------------------------

static size_t ae_stack_size = (size_t)1 << 30;
static AE_LOCAL ae_stack ae_first_stack;
static int ae_argc;
static char** ae_argv;
static struct timespec ae_started;
static ucontext_t ae_main_context;
static int ae_status;

static int64_t ae_now(void) {
    struct timespec t;
    clock_gettime(CLOCK_MONOTONIC, &t);
    return (t.tv_sec - ae_started.tv_sec) * 1000000000 + (t.tv_nsec - ae_started.tv_nsec);
}

static bool ae_sleep(int64_t n, const char* at) {
    if (n <= 0) return true;
    int64_t now = ae_now(), end;
    if (__builtin_add_overflow(now, n, &end)) end = AE_NEVER - 1;
    while (ae_now() < end) if (!ae_wait(0, end, at)) return false;
    return true;
}

// What each thread needs before it can run anything
static void ae_settle(ae_thread* t) {
    ae_here = t;
    ae_first_task.count = 1;
    ae_first_task.thread = t;
    ae_first_task.stack = &ae_first_stack;
    ae_current = &ae_first_task;
}

#ifdef _WIN32
// Only for what nobody else has dealt with: graphics drivers cause faults on
// purpose, and go on after them.
static LONG WINAPI ae_on_fault(EXCEPTION_POINTERS* info) {
    DWORD what = info->ExceptionRecord->ExceptionCode;
    bool full = what == EXCEPTION_STACK_OVERFLOW;
    if (!full && what != EXCEPTION_ACCESS_VIOLATION) return EXCEPTION_CONTINUE_SEARCH;
    const char* message = full ? "stopped: the stack is full: the calls are nested too deeply\n"
                               : "internal error: this program used memory that it must not use\n";
    ae_flush_last();
    ae_write_all(2, message, strlen(message));
    _exit(full ? 101 : 102);
}

static void CALLBACK ae_w32_program(void* program) {
    ULONG room = 1 << 16; // for the message that the stack is full
    SetThreadStackGuarantee(&room);
    ((void (*)(void))program)();
    SwitchToFiber(ae_main_context);
}

static int ae_start(int argc, char** argv, void (*program)(void)) {
    // What the program was started with is UTF-16 there.
    wchar_t** wide = CommandLineToArgvW(GetCommandLineW(), &argc);
    argv = calloc((size_t)(wide ? argc : 0) + 1, sizeof *argv);
    if (!wide || !argv) ae_trap("start", "there is no memory for the arguments");
    for (int i = 0; i < argc; i++) argv[i] = ae_w32_narrow(wide[i]);
    ae_argc = argc;
    ae_argv = argv;
    ae_settle(&ae_first_thread);
    ae_make_seed();
    ae_w32_find_console();
    // Or every `\n` would become `\r\n`.
    for (int fd = 0; fd < 3; fd++) _setmode(fd, _O_BINARY);
    ae_out.lines = isatty(1);
    atexit(ae_flush); // a C function may end the program
    clock_gettime(CLOCK_MONOTONIC, &ae_started);
    SetUnhandledExceptionFilter(ae_on_fault);
    // A large stack of its own, which only takes the memory that it uses
    ae_main_context = ConvertThreadToFiber(0);
    ae_first_stack.context = CreateFiberEx(0, ae_stack_size, FIBER_FLAG_FLOAT_SWITCH, ae_w32_program, (void*)program);
    if (!ae_main_context || !ae_first_stack.context) ae_trap("start", "there is no memory for the stack");
    SwitchToFiber(ae_first_stack.context);
    ae_flush();
    // Nobody waits for jobs. C libraries must not clean up while they work.
    if (ae_busy_others) {
        fflush(stdout);
        _exit(ae_status);
    }
    return ae_status;
}
#else
#ifdef AE_WATCHED
static ae_stack ae_watched_start;
static void (*ae_watched_program)(void);
// It begins on one stack and ends on another, so the tool must not count its
// calls: one too few on the first stack made it write outside of its memory.
#ifdef __clang__
__attribute__((disable_sanitizer_instrumentation))
#else
__attribute__((no_sanitize_thread))
#endif
static void ae_run_watched(void) {
    ae_watched_program();
    AE_GO_TO(&ae_watched_start);
}
#endif

static void ae_on_fault(int signal, siginfo_t* info, void* context) {
    (void)context;
    char* at = info->si_addr;
    // The page below the stack is never used on purpose.
    // Threads of C libraries have no task.
    char* end = ae_current && ae_current->stack ? ae_current->stack->memory : 0;
    bool full = signal == SIGSEGV && end && at >= end - (1 << 20) && at < end + (1 << 20);
    const char* message = full ? "stopped: the stack is full: the calls are nested too deeply\n"
                               : "internal error: this program used memory that it must not use\n";
    ae_flush_last();
    ae_write_all(2, message, strlen(message));
    _exit(full ? 101 : 102);
}

static int ae_start(int argc, char** argv, void (*program)(void)) {
    ae_argc = argc;
    ae_argv = argv;
    ae_settle(&ae_first_thread);
    ae_make_seed();
    ae_out.lines = isatty(1);
    atexit(ae_flush); // a C function may end the program
    clock_gettime(CLOCK_MONOTONIC, &ae_started);
    signal(SIGPIPE, SIG_IGN);
    static char spare[1 << 16];
    stack_t other = {.ss_sp = spare, .ss_size = sizeof spare};
    sigaltstack(&other, 0);
    struct sigaction action = {.sa_sigaction = ae_on_fault, .sa_flags = SA_SIGINFO | SA_ONSTACK};
    sigaction(SIGSEGV, &action, 0);
    sigaction(SIGBUS, &action, 0);
    // A large stack of its own, which only takes the memory that it uses
    char* memory = mmap(0, ae_stack_size, PROT_READ | PROT_WRITE, MAP_PRIVATE | MAP_ANONYMOUS | MAP_NORESERVE, -1, 0);
    if (memory == MAP_FAILED) ae_trap("start", "there is no memory for the stack");
    mprotect(memory, 1 << 16, PROT_NONE);
    ae_first_stack.memory = memory;
    ucontext_t* start = &ae_first_stack.context;
    getcontext(start);
    start->uc_stack.ss_sp = memory;
    start->uc_stack.ss_size = ae_stack_size;
    start->uc_link = &ae_main_context;
    makecontext(start, program, 0);
#ifdef AE_WATCHED
    ae_watched_program = program;
    ae_watched_start.fiber = __tsan_get_current_fiber();
    makecontext(start, ae_run_watched, 0);
#endif
    AE_GO_TO(&ae_first_stack);
    swapcontext(&ae_main_context, start);
    ae_flush();
    if (ae_busy_others) {
        // Nobody waits for jobs. C libraries must not clean up while they work.
        fflush(stdout);
        _exit(ae_status);
    }
    return ae_status;
}
#endif

// ---- Other threads --------------------------------------------------------

typedef struct { ae_thread thread; void (*run)(void*); void* with; bool counts; } ae_start_of_thread;

// What this thread has in each `static var`, from the last one on
typedef struct ae_own_value { struct ae_own_value* next; void* value; void (*drop)(void*); } ae_own_value;
static AE_LOCAL ae_own_value* ae_own_values;


// Each thread has a bell from when there are several.
static bool ae_need_bell(void) {
    if (ae_here->bell >= 0) return true;
    ae_need_events();
    ae_here->bell = eventfd(0, EFD_CLOEXEC | EFD_NONBLOCK);
    struct epoll_event e = {.events = EPOLLIN, .data.ptr = ae_here};
    return ae_here->bell >= 0 && !epoll_ctl(ae_events, EPOLL_CTL_ADD, ae_here->bell, &e);
}

// If the first thread waits, it may be the only one left.
static void ae_less_busy(void) {
    if (__atomic_sub_fetch(&ae_busy, 1, __ATOMIC_ACQ_REL)) return;
    ae_take_lock(&ae_first_thread.lock);
    ae_ring(&ae_first_thread);
    ae_give_lock(&ae_first_thread.lock);
}

#ifdef _WIN32
// The thread becomes a fiber, so that its tasks can have others.
static void ae_begin_stack(void) {
    ULONG room = 1 << 16; // for the message that the stack is full
    SetThreadStackGuarantee(&room);
    ae_first_stack.context = ConvertThreadToFiberEx(0, FIBER_FLAG_FLOAT_SWITCH);
    if (!ae_first_stack.context) ae_trap("threads", "there is no memory for one more thread");
}
static void ae_end_stack(void) {
    ConvertFiberToThread();
    free(ae_w32_waits.items);
    free(ae_w32_waits.asked);
    if (ae_w32_network) WSACloseEvent(ae_w32_network);
    if (ae_w32_timer) CloseHandle(ae_w32_timer);
    free(ae_w32_value);
}
static void ae_free_stack(ae_stack* s) {
    DeleteFiber(s->context);
    ae_free(s);
}
#else
static AE_LOCAL void* ae_message_stack;

static void ae_begin_stack(void) {
    pthread_attr_t a;
    size_t size;
    if (!pthread_getattr_np(pthread_self(), &a)) {
        pthread_attr_getstack(&a, (void**)&ae_first_stack.memory, &size);
        pthread_attr_destroy(&a);
    }
#ifdef AE_WATCHED
    ae_first_stack.fiber = __tsan_get_current_fiber();
#endif
    // For the message that the stack is full
    stack_t other = {.ss_sp = ae_message_stack = malloc(1 << 16), .ss_size = 1 << 16};
    if (!other.ss_sp) ae_trap("threads", "there is no memory for one more thread");
    sigaltstack(&other, 0);
}
static void ae_end_stack(void) {
    stack_t none = {.ss_flags = SS_DISABLE};
    sigaltstack(&none, 0);
    free(ae_message_stack);
}
static void ae_free_stack(ae_stack* s) {
#ifdef AE_WATCHED
    if (s->fiber) __tsan_destroy_fiber(s->fiber);
#endif
    munmap(s->memory, AE_TASK_STACK);
}
#endif

static void ae_thread_main(void* p) {
    static uint32_t threads;
    ae_start_of_thread* s = p;
    // Numbers can come again after very many threads. That does no harm: they
    // only say where a freed block should go.
    ae_me = __atomic_add_fetch(&threads, 1, __ATOMIC_RELAXED) << 8;
    ae_settle(&s->thread);
    ae_begin_stack();
    if (!ae_need_bell()) ae_trap("threads", "there is no memory for one more thread");

    s->run(s->with);

    for (ae_own_value* v; (v = ae_own_values);) {
        ae_own_values = v->next;
        v->drop(v->value);
        ae_free(v);
    }
    ae_arrive();
    if (ae_has_mail()) ae_read_mail();
    for (ae_stack* s; (s = ae_spare_stacks);) {
        ae_spare_stacks = s->next;
        ae_free_stack(s);
    }
    ae_heap* heaps[] = {&ae_round, &ae_next_round, &ae_timers};
    for (int i = 0; i < 3; i++) if (heaps[i]->items) ae_free(heaps[i]->items);
    close(ae_here->bell);
#ifndef _WIN32
    close(ae_events);
#endif
    ae_end_stack();
    ae_leave_memory();
    bool counts = s->counts;
    free(s);
    if (counts) ae_less_busy();
    __atomic_sub_fetch(&ae_other_threads, 1, __ATOMIC_ACQ_REL);
}

#ifdef _WIN32
static DWORD WINAPI ae_w32_thread(void* s) {
    ae_thread_main(s);
    return 0;
}
static bool ae_new_thread(void* s) {
    HANDLE made = CreateThread(0, AE_TASK_STACK, ae_w32_thread, s, STACK_SIZE_PARAM_IS_A_RESERVATION, 0);
    if (made) CloseHandle(made); // it goes on without it
    return made;
}
#else
static void* ae_posix_thread(void* s) {
    ae_thread_main(s);
    return 0;
}
static bool ae_new_thread(void* s) {
    pthread_attr_t a;
    pthread_attr_init(&a);
    pthread_attr_setdetachstate(&a, PTHREAD_CREATE_DETACHED);
    pthread_attr_setstacksize(&a, AE_TASK_STACK);
    pthread_t id;
    bool made = !pthread_create(&id, &a, ae_posix_thread, s);
    pthread_attr_destroy(&a);
    return made;
}
#endif

// Runs a function on a thread of its own. Returns false if there can't be one
// more. `counts`: whether it is busy as long as it is there.
static bool ae_start_thread(void (*run)(void*), void* with, bool counts) {
    ae_start_of_thread* s = calloc(1, sizeof *s);
    if (!s || !ae_need_bell()) {
        free(s);
        return false;
    }
    *s = (ae_start_of_thread){{.bell = -1, .news = -1}, run, with, counts};
    ae_free(ae_alloc(1)); // so that the range for small blocks is there
    __atomic_add_fetch(&ae_other_threads, 1, __ATOMIC_ACQ_REL);
    if (counts) __atomic_add_fetch(&ae_busy, 1, __ATOMIC_ACQ_REL);
    if (ae_new_thread(s)) return true;
    __atomic_sub_fetch(&ae_other_threads, 1, __ATOMIC_ACQ_REL);
    if (counts) __atomic_sub_fetch(&ae_busy, 1, __ATOMIC_ACQ_REL);
    free(s);
    return false;
}

// A `static var` of a thread has got its value.
static void ae_keep_own(void* value, void (*drop)(void*)) {
    if (ae_here == &ae_first_thread) return; // the end of the program frees it
    ae_own_value* v = ae_alloc(sizeof *v);
    *v = (ae_own_value){ae_own_values, value, drop};
    ae_own_values = v;
}

// ---- Jobs -----------------------------------------------------------------

// `thread.run`. The thread that starts a job and the one that works on it
// share this. The last one to let go of it frees it.
typedef struct ae_job {
    struct ae_job* next;  // in line
    ae_thread* home;      // where it was started, or null if nobody wants the result any more
    ae_task* joiner;      // who waits for it there
    ae_task* runs_on;     // while someone works on it
    int holders;
    bool done, cancelled; // atomic, but only changed with the lock
    ae_task task;         // never runs as a task: it has the block and the result
} ae_job;

static void ae_free_job(ae_job* j) {
    if (j->task.has && j->task.kind->drop) j->task.kind->drop(j->task.result);
    ae_free(j);
}

// The current thread does the work.
static void ae_do_job(ae_job* j) {
    ae_task* t = ae_current;
    j->task.kind->run(&j->task);
    ae_unwinding = false;
    t->shield++;
    ae_end_loose();
    ae_drop_fn(&j->task.f);
    t->shield--;
}

static bool ae_job_is_done(ae_job* j) { return __atomic_load_n(&j->done, __ATOMIC_ACQUIRE); }

static bool ae_take_result(ae_job* j, void* to) {
    if (!ae_job_is_done(j) || !j->task.has) return false;
    memcpy(to, j->task.result, j->task.kind->size);
    j->task.has = false;
    return true;
}

static ae_job* ae_new_job(const ae_task_kind* kind, ae_fn f, const char* at) {
    ae_job* j = ae_zeroed(sizeof *j + kind->size);
    j->task.kind = kind;
    j->task.at = at;
    j->task.f = f; // it was moved here, so only one thread counts its owners
    j->home = ae_here;
    j->holders = 2;
    return j;
}

static struct {
    ae_lock lock; // for all of this, and for what all jobs have
    ae_signal more;
    ae_job *first, *last; // in line
    int queued, threads, idle;
} ae_jobs;

// Only with the lock
static void ae_stop_job(ae_job* j) {
    if (j->cancelled || j->done) return;
    __atomic_store_n(&j->cancelled, true, __ATOMIC_RELAXED);
    if (j->runs_on) ae_wake_there(j->runs_on);
}

static void ae_work_on(ae_job* j) {
    ae_take_lock(&ae_jobs.lock);
    bool wanted = !j->cancelled;
    if (wanted) j->runs_on = ae_current;
    ae_give_lock(&ae_jobs.lock);
    if (wanted) {
        ae_job_cancelled = &j->cancelled;
        ae_do_job(j);
    } else {
        ae_drop_fn(&j->task.f);
    }
    ae_take_lock(&ae_jobs.lock);
    ae_job_cancelled = 0;
    ae_current->cancelled = false;
    j->runs_on = 0;
    __atomic_store_n(&j->done, true, __ATOMIC_RELEASE);
    if (j->joiner) ae_wake_there(j->joiner);
    if (j->home) ae_ring_window(j->home);
    bool last = !--j->holders;
    ae_give_lock(&ae_jobs.lock);
    if (last) ae_free_job(j);
    ae_less_busy();
}

static void ae_work_alone(void* j) { ae_work_on(j); }

static void ae_work_in_line(void* nothing) {
    (void)nothing;
    while (true) {
        ae_take_lock(&ae_jobs.lock);
        while (!ae_jobs.first) {
            ae_jobs.idle++;
            ae_wait_signal(&ae_jobs.more, &ae_jobs.lock);
            ae_jobs.idle--;
        }
        ae_job* j = ae_jobs.first;
        ae_jobs.first = j->next;
        if (!j->next) ae_jobs.last = 0;
        ae_jobs.queued--;
        ae_give_lock(&ae_jobs.lock);
        ae_work_on(j);
    }
}

// One core is left for the window, but a job that waits must not stop all.
static int ae_most_threads(void) {
#ifdef _WIN32
    long cores = (long)GetActiveProcessorCount(ALL_PROCESSOR_GROUPS);
#else
    long cores = sysconf(_SC_NPROCESSORS_ONLN);
#endif
    return cores > 3 ? (int)cores - 1 : 2;
}

static ae_job* ae_run_job(const ae_task_kind* kind, ae_fn f, bool alone, const char* at) {
    ae_job* j = ae_new_job(kind, f, at);
    __atomic_add_fetch(&ae_busy, 1, __ATOMIC_ACQ_REL);
    if (alone) {
        if (!ae_start_thread(ae_work_alone, j, false)) ae_trap(at, "the system can't start one more thread");
        return j;
    }
    ae_take_lock(&ae_jobs.lock);
    if (ae_jobs.last) ae_jobs.last->next = j;
    else ae_jobs.first = j;
    ae_jobs.last = j;
    ae_jobs.queued++;
    bool more = ae_jobs.queued > ae_jobs.idle && ae_jobs.threads < ae_most_threads();
    if (more) ae_jobs.threads++;
    ae_send_signal(&ae_jobs.more);
    ae_give_lock(&ae_jobs.lock);
    if (more && !ae_start_thread(ae_work_in_line, 0, false)) {
        ae_take_lock(&ae_jobs.lock);
        bool none = !--ae_jobs.threads;
        ae_give_lock(&ae_jobs.lock);
        if (none) ae_trap(at, "the system can't start a thread");
    }
    return j;
}

static void ae_cancel_job(ae_job* j) {
    ae_take_lock(&ae_jobs.lock);
    ae_stop_job(j);
    ae_give_lock(&ae_jobs.lock);
}

// Nobody has the `Job` any more.
static void ae_leave_job(ae_job* j) {
    ae_take_lock(&ae_jobs.lock);
    ae_stop_job(j);
    j->home = 0;
    bool last = !--j->holders;
    ae_give_lock(&ae_jobs.lock);
    if (last) ae_free_job(j);
}

// Returns false if the task that waits has to stop.
static bool ae_join_job(ae_job* j, const char* at) {
    ae_take_lock(&ae_jobs.lock);
    if (!j->done) j->joiner = ae_current;
    ae_give_lock(&ae_jobs.lock);
    bool good = true;
    while (good && !ae_job_is_done(j)) good = ae_wait(0, AE_NEVER, at);
    // With the lock, so that nobody is about to wake this task any more
    ae_take_lock(&ae_jobs.lock);
    j->joiner = 0;
    ae_give_lock(&ae_jobs.lock);
    return good;
}

__attribute__((used)) static bool ae_sys_in_job(void) { return ae_job_cancelled != 0; }

// The window wants to know when jobs of its thread are done, and when
// something comes through a channel.
__attribute__((used)) static void ae_sys_news(int bell) {
    ae_take_lock(&ae_news_lock);
    ae_here->news = bell;
    ae_give_lock(&ae_news_lock);
}

// Whether that has happened since the last call. This also silences the bell.
__attribute__((used)) static bool ae_sys_heard(void) {
    eventfd_t count = 0;
    ae_rang = false;
    eventfd_read(ae_here->news, &count);
    return count >= AE_NEWS;
}

// ---- Other programs and directories ---------------------------------------

// What a compiler asks of the system. A program reaches these through
// `extern "c"`, by their names, so they are kept even if nothing here uses
// them. Paths have `/` everywhere.
#define AE_SYS __attribute__((used)) static

#ifdef _WIN32
// One line with all words, with quotes as programs there take them apart
static char* ae_w32_quoted(char* to, const char* word) {
    *to++ = '"';
    for (const char* c = word;; c++) {
        size_t slashes = 0;
        for (; *c == '\\'; c++) slashes++;
        if (*c == '"' || !*c) slashes = slashes * 2 + (*c == '"');
        while (slashes--) *to++ = '\\';
        if (!*c) break;
        *to++ = *c;
    }
    *to++ = '"';
    return to;
}

static HANDLE ae_w32_output(const char* path, DWORD usual) {
    SECURITY_ATTRIBUTES passed_on = {sizeof passed_on, 0, true};
    if (!path) return GetStdHandle(usual);
    wchar_t* wide = ae_w32_wide(path);
    HANDLE file = CreateFileW(wide, GENERIC_WRITE, FILE_SHARE_READ | FILE_SHARE_WRITE, &passed_on, CREATE_ALWAYS, FILE_ATTRIBUTE_NORMAL, 0);
    free(wide);
    return file;
}

static int32_t ae_sys_started(const char* program, char** words, const uint8_t* input, size_t size, bool given, const char* output, const char* errors) {
    (void)program; // the first word
    size_t room = 1;
    for (char** w = words; *w; w++) room += strlen(*w) * 2 + 3;
    char *line = malloc(room), *to = line;
    if (!line) return -1;
    for (char** w = words; *w; w++) {
        if (w != words) *to++ = ' ';
        to = ae_w32_quoted(to, *w);
        // Windows only finds a program in a directory if `\` stands between them.
        for (char* c = line; w == words && c < to; c++) if (*c == '/') *c = '\\';
    }
    *to = 0;
    wchar_t* wide = ae_w32_wide(line);
    free(line);
    SECURITY_ATTRIBUTES passed_on = {sizeof passed_on, 0, true};
    HANDLE from = GetStdHandle(STD_INPUT_HANDLE), into = 0;
    if (given && !CreatePipe(&from, &into, &passed_on, 0)) {
        free(wide);
        return -1;
    }
    if (given) SetHandleInformation(into, HANDLE_FLAG_INHERIT, 0); // or the input would never end
    ae_flush();
    STARTUPINFOW start = {.cb = sizeof start, .dwFlags = STARTF_USESTDHANDLES, .hStdInput = from,
                          .hStdOutput = ae_w32_output(output, STD_OUTPUT_HANDLE), .hStdError = ae_w32_output(errors, STD_ERROR_HANDLE)};
    PROCESS_INFORMATION child;
    // A file for its output that can't be made counts as a start that failed.
    bool ready = (!output || start.hStdOutput != INVALID_HANDLE_VALUE) && (!errors || start.hStdError != INVALID_HANDLE_VALUE);
    bool started = ready && CreateProcessW(0, wide, 0, 0, true, 0, 0, 0, &start, &child);
    DWORD e = ready ? GetLastError() : ERROR_ACCESS_DENIED;
    free(wide);
    if (given) CloseHandle(from);
    if (output && start.hStdOutput != INVALID_HANDLE_VALUE) CloseHandle(start.hStdOutput);
    if (errors && start.hStdError != INVALID_HANDLE_VALUE) CloseHandle(start.hStdError);
    if (!started) {
        if (given) CloseHandle(into);
        return e == ERROR_FILE_NOT_FOUND || e == ERROR_PATH_NOT_FOUND ? -2 : -1;
    }
    for (size_t sent = 0; given && sent < size;) {
        DWORD n = 0, most = size - sent > (1u << 20) ? 1u << 20 : (DWORD)(size - sent);
        if (!WriteFile(into, input + sent, most, &n, 0)) break; // it may stop reading early
        sent += n;
    }
    if (given) CloseHandle(into);
    DWORD status = 1;
    WaitForSingleObject(child.hProcess, INFINITE);
    GetExitCodeProcess(child.hProcess, &status);
    CloseHandle(child.hProcess);
    CloseHandle(child.hThread);
    return status > 255 ? 255 : (int32_t)status; // a program that broke has a huge number there
}

typedef struct { HANDLE search; WIN32_FIND_DATAW found; bool first; char name[MAX_PATH * 4]; } ae_w32_folder;

AE_SYS void* ae_sys_open_folder(const char* path) {
    size_t n = strlen(path);
    char* all = malloc(n + 3);
    ae_w32_folder* f = calloc(1, sizeof *f);
    if (!all || !f) return 0;
    memcpy(all, path, n);
    memcpy(all + n, "/*", 3);
    wchar_t* wide = ae_w32_wide(all);
    f->search = FindFirstFileW(wide, &f->found);
    f->first = true;
    free(all);
    free(wide);
    if (f->search != INVALID_HANDLE_VALUE) return f;
    free(f);
    return 0;
}

AE_SYS const char* ae_sys_next_entry(void* folder) {
    ae_w32_folder* f = folder;
    if (!f->first && !FindNextFileW(f->search, &f->found)) return 0;
    f->first = false;
    WideCharToMultiByte(CP_UTF8, 0, f->found.cFileName, -1, f->name, sizeof f->name, 0, 0);
    return f->name;
}

AE_SYS int32_t ae_sys_close_folder(void* folder) {
    ae_w32_folder* f = folder;
    FindClose(f->search);
    free(f);
    return 0;
}

// A path of Windows as text, with `/`. Returns its length, or -1.
static int64_t ae_w32_path(const wchar_t* wide, char* to, size_t room) {
    int n = WideCharToMultiByte(CP_UTF8, 0, wide, -1, to, (int)room, 0, 0);
    if (n <= 0) return -1;
    for (char* c = to; *c; c++) if (*c == '\\') *c = '/';
    return n - 1;
}

AE_SYS int64_t ae_sys_program(char* to, size_t room) {
    wchar_t* wide = calloc(32768, sizeof *wide);
    DWORD n = wide ? GetModuleFileNameW(0, wide, 32768) : 0;
    int64_t size = n && n < 32768 ? ae_w32_path(wide, to, room) : -1;
    free(wide);
    return size;
}

AE_SYS const char* ae_sys_whole_path(const char* path, char* to) {
    wchar_t *whole = calloc(32768, sizeof *whole), *wide = ae_w32_wide(path);
    DWORD n = whole && wide ? GetFullPathNameW(wide, 32768, whole, 0) : 0;
    bool there = n && n < 32768 && GetFileAttributesW(whole) != INVALID_FILE_ATTRIBUTES;
    there = there && ae_w32_path(whole, to, 4096) >= 0;
    free(wide);
    free(whole);
    return there ? to : 0;
}

AE_SYS void ae_sys_more_stack(void) {} // the C compiler has a fixed stack there
AE_SYS void ae_sys_usual_stack(void) {}

AE_SYS int32_t ae_sys_make_folder(const char* path) {
    wchar_t* wide = ae_w32_wide(path);
    bool made = CreateDirectoryW(wide, 0);
    free(wide);
    return made ? 0 : -1;
}

AE_SYS int32_t ae_sys_remove_folder(const char* path) {
    wchar_t* wide = ae_w32_wide(path);
    bool gone = RemoveDirectoryW(wide);
    free(wide);
    return gone ? 0 : -1;
}
AE_SYS const char* ae_sys_suffix(void) { return ".exe"; }
// What `std.ui` waits for: the messages for its window
AE_SYS int32_t ae_sys_messages(void) { return AE_W32_MESSAGES; }

// While somebody moves a window or pulls at its edge, Windows has a loop of
// its own and only comes back at the end. So that happens on another stack,
// and a timer lets the program go on in between.
static void* ae_w32_mover;
static void* ae_w32_moved_by;
static bool ae_w32_moves;
static MSG ae_w32_move;

static void CALLBACK ae_w32_tick(HWND window, UINT what, UINT_PTR timer, DWORD time) {
    (void)window, (void)what, (void)timer, (void)time;
    if (ae_w32_moves && GetCurrentFiber() == ae_w32_mover) SwitchToFiber(ae_w32_moved_by);
}

static void CALLBACK ae_w32_mover_main(void* unused) {
    (void)unused;
    for (;;) {
        UINT_PTR timer = SetTimer(0, 0, 10, ae_w32_tick);
        DispatchMessageW(&ae_w32_move);
        if (timer) KillTimer(0, timer);
        ae_w32_moves = false;
        SwitchToFiber(ae_w32_moved_by);
    }
}

// Whether the window is being moved now. Then its events have to wait, but it
// can be drawn. Only for the thread of the window.
AE_SYS bool ae_sys_moves_window(void) {
    if (!ae_w32_moves) {
        if (!PeekMessageW(&ae_w32_move, 0, WM_NCLBUTTONDOWN, WM_NCLBUTTONDOWN, PM_REMOVE)) return false;
        if (!IsThreadAFiber() || (!ae_w32_mover && !(ae_w32_mover = CreateFiberEx(0, 1 << 20, FIBER_FLAG_FLOAT_SWITCH, ae_w32_mover_main, 0)))) {
            DispatchMessageW(&ae_w32_move);
            return false;
        }
        ae_w32_moves = true;
    }
    ae_w32_moved_by = GetCurrentFiber();
    SwitchToFiber(ae_w32_mover);
    return ae_w32_moves;
}
AE_SYS int32_t ae_sys_id(void) { return (int32_t)GetCurrentProcessId(); }
#else
#include <dirent.h>
#include <spawn.h>
#include <sys/resource.h>
#include <sys/wait.h>
extern char** environ;

static int32_t ae_sys_started(const char* program, char** words, const uint8_t* input, size_t size, bool given, const char* output, const char* errors) {
    posix_spawn_file_actions_t first;
    int file = -1;
    // A file for its output that can't be made counts as a start that failed,
    // and must not look like a program that isn't there.
    for (int i = 0; i < 2; i++) {
        int made = (i ? errors : output) ? open(i ? errors : output, O_WRONLY | O_CREAT | O_TRUNC, 0666) : 0;
        if (made < 0) return -1;
        if (made) close(made);
    }
    posix_spawn_file_actions_init(&first);
    if (output) posix_spawn_file_actions_addopen(&first, 1, output, O_WRONLY | O_CREAT | O_TRUNC, 0666);
    if (errors) posix_spawn_file_actions_addopen(&first, 2, errors, O_WRONLY | O_CREAT | O_TRUNC, 0666);
    if (given) {
        // A file in memory, so that nothing waits for anything
        file = memfd_create("input", MFD_CLOEXEC);
        for (size_t sent = 0; file >= 0 && sent < size;) {
            ssize_t n = write(file, input + sent, size - sent);
            if (n <= 0 && errno != EINTR) break;
            if (n > 0) sent += (size_t)n;
        }
        if (file < 0 || lseek(file, 0, SEEK_CUR) != (off_t)size || lseek(file, 0, SEEK_SET)) {
            if (file >= 0) close(file);
            posix_spawn_file_actions_destroy(&first);
            return -1;
        }
        posix_spawn_file_actions_adddup2(&first, file, 0);
    }
    ae_flush();
    pid_t child;
    int status, result = posix_spawnp(&child, program, &first, 0, words, environ);
    posix_spawn_file_actions_destroy(&first);
    if (file >= 0) close(file);
    if (result) return result == ENOENT ? -2 : -1;
    while (waitpid(child, &status, 0) != child) if (errno != EINTR) return -1;
    return WIFEXITED(status) ? WEXITSTATUS(status) : 128 + WTERMSIG(status);
}

AE_SYS void* ae_sys_open_folder(const char* path) { return opendir(path); }

AE_SYS const char* ae_sys_next_entry(void* folder) {
    struct dirent* entry = readdir(folder);
    return entry ? entry->d_name : 0;
}

AE_SYS int32_t ae_sys_close_folder(void* folder) { return closedir(folder); }
AE_SYS int64_t ae_sys_program(char* to, size_t room) { return readlink("/proc/self/exe", to, room); }
AE_SYS const char* ae_sys_whole_path(const char* path, char* to) { return realpath(path, to); }
// A directory that is new, and that only this user can look into
AE_SYS int32_t ae_sys_make_folder(const char* path) { return mkdir(path, 0700); }
AE_SYS int32_t ae_sys_remove_folder(const char* path) { return rmdir(path); }

// Code can be nested deeply, and a C compiler follows it by calling itself.
// The programs that are started later get this limit too, until it is put back.
static struct rlimit ae_sys_stack;
static bool ae_sys_stack_changed;

AE_SYS void ae_sys_more_stack(void) {
    struct rlimit now;
    if (getrlimit(RLIMIT_STACK, &now)) return;
    ae_sys_stack = now;
    ae_sys_stack_changed = true;
    now.rlim_cur = now.rlim_max < ((rlim_t)1 << 30) ? now.rlim_max : (rlim_t)1 << 30;
    setrlimit(RLIMIT_STACK, &now);
}

AE_SYS void ae_sys_usual_stack(void) {
    if (ae_sys_stack_changed) setrlimit(RLIMIT_STACK, &ae_sys_stack);
    ae_sys_stack_changed = false;
}

AE_SYS const char* ae_sys_suffix(void) { return ""; }
AE_SYS int32_t ae_sys_id(void) { return (int32_t)getpid(); }
#endif

// Starts a program and waits for it. Its words begin with its name and end
// with a null. `ae_sys_run` gives it `size` bytes to read; with the others it
// reads what this program would read. `ae_sys_start_to` writes what it prints,
// and what it says about errors, into two files. The result is its status, -1
// if it can't be started, or -2 if there is no such program.
AE_SYS int32_t ae_sys_run(const char* program, char** words, const uint8_t* input, size_t size) {
    return ae_sys_started(program, words, input, size, true, 0, 0);
}

AE_SYS int32_t ae_sys_start(const char* program, char** words) { return ae_sys_started(program, words, 0, 0, false, 0, 0); }

AE_SYS int32_t ae_sys_start_to(const char* program, char** words, const char* output, const char* errors) {
    return ae_sys_started(program, words, 0, 0, false, output, errors);
}

// The whole input of this program as text with a zero at its end, which the
// caller frees, or null if it can't be read.
AE_SYS char* ae_sys_input(void) {
    size_t len = 0, cap = 1 << 16;
    char* all = malloc(cap);
    while (all) {
        ssize_t n = read(0, all + len, cap - len - 1);
        if (n < 0 && errno == EINTR) continue;
        if (n <= 0) {
            if (n < 0) free(all);
            if (n < 0) return 0;
            break;
        }
        len += (size_t)n;
        if (cap - len < 2) {
            char* more = realloc(all, cap *= 2);
            if (!more) free(all);
            all = more;
        }
    }
    if (all) all[len] = 0;
    return all;
}

// ---- Windows whose title is drawn by the program

// SDL asks which part of a window is at a place, and wants a C function for
// that. The answers are its numbers: 0 for a usual part, 1 for one that moves
// the window, and from 2 on the edges, clockwise from the upper left corner.
typedef struct { float x, y, w, h; int32_t kind; } AeWindowPart;
static AeWindowPart ae_window_parts[128];
static int32_t ae_window_part_count;
static float ae_window_width, ae_window_height, ae_window_edge;

static int32_t ae_window_part_at(void* window, const int32_t* at, void* data) {
    (void)window, (void)data;
    float x = (float)at[0], y = (float)at[1], edge = ae_window_edge;
    if (edge > 0) {
        // It is easier to hit a corner if that is longer.
        float corner = edge * 3;
        bool left = x < edge, right = x >= ae_window_width - edge, top = y < edge, bottom = y >= ae_window_height - edge;
        if (left || right || top || bottom) {
            bool near_left = x < corner, near_right = x >= ae_window_width - corner;
            bool near_top = y < corner, near_bottom = y >= ae_window_height - corner;
            if (near_top) return near_left ? 2 : near_right ? 4 : left ? 9 : right ? 5 : 3;
            if (near_bottom) return near_left ? 8 : near_right ? 6 : left ? 9 : right ? 5 : 7;
            return left ? 9 : right ? 5 : top ? 3 : 7;
        }
    }
    // The last one that is there counts.
    for (int32_t i = ae_window_part_count - 1; i >= 0; i--) {
        AeWindowPart p = ae_window_parts[i];
        if (x >= p.x && x < p.x + p.w && y >= p.y && y < p.y + p.h) return p.kind;
    }
    return 0;
}

AE_SYS void* ae_sys_window_finder(void) { return (void*)ae_window_part_at; }

// The parts for the next questions; `edge` is 0 if the window has none.
AE_SYS void ae_sys_window_parts(const AeWindowPart* parts, int32_t count, float width, float height, float edge) {
    if (count > 128) count = 128;
    memcpy(ae_window_parts, parts, (size_t)count * sizeof(AeWindowPart));
    ae_window_part_count = count;
    ae_window_width = width, ae_window_height = height, ae_window_edge = edge;
}
