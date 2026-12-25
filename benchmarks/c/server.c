// A small HTTP server that counts, and a client that sends it many requests
// at once and then waits for all of the answers. The map is the one of words.c.
#define _GNU_SOURCE
#include <arpa/inet.h>
#include <netinet/tcp.h>
#include <pthread.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <strings.h>
#include <sys/socket.h>
#include <unistd.h>

enum { BATCHES = 4000, TOGETHER = 64, PORT = 47716 };

typedef struct { char* at; size_t len, room; } Buffer;

static void add(Buffer* b, const char* s, size_t n) {
    if (b->len + n > b->room) {
        b->room = b->room * 2 > b->len + n ? b->room * 2 : b->len + n;
        b->at = realloc(b->at, b->room);
    }
    memcpy(b->at + b->len, s, n);
    b->len += n;
}

static void take_away(Buffer* b, size_t n) {
    memmove(b->at, b->at + n, b->len - n);
    b->len -= n;
}

static void stop(const char* what) {
    perror(what);
    exit(1);
}

static void send_all(int fd, const Buffer* b) {
    for (size_t sent = 0; sent < b->len;) {
        ssize_t n = send(fd, b->at + sent, b->len - sent, MSG_NOSIGNAL);
        if (n <= 0) stop("send");
        sent += (size_t)n;
    }
}

typedef struct { char* key; size_t len; uint64_t hash; int32_t count; } Entry;
typedef struct { Entry* at; size_t room, len; } Map;

static Entry* find(Map* m, const char* key, size_t n, uint64_t h) {
    size_t i = h & (m->room - 1);
    while (m->at[i].key && (m->at[i].hash != h || m->at[i].len != n || memcmp(m->at[i].key, key, n))) i = (i + 1) & (m->room - 1);
    return &m->at[i];
}

static int32_t count(Map* m, const char* key, size_t n) {
    uint64_t h = 0xcbf29ce484222325u;
    for (size_t i = 0; i < n; i++) h = (h ^ (unsigned char)key[i]) * 0x100000001b3u;
    h ^= h >> 32;
    Entry* e = find(m, key, n, h);
    if (!e->key) {
        if (++m->len * 2 > m->room) {
            Map more = {calloc(m->room * 2, sizeof *m->at), m->room * 2, m->len};
            for (size_t i = 0; i < m->room; i++)
                if (m->at[i].key) *find(&more, m->at[i].key, m->at[i].len, m->at[i].hash) = m->at[i];
            free(m->at);
            *m = more;
            e = find(m, key, n, h);
        }
        *e = (Entry){strndup(key, n), n, h, 0};
    }
    return ++e->count;
}

// The size of the first request in some bytes, or 0 if a part is missing.
static size_t parse_request(const char* s, size_t n, const char** path, size_t* length) {
    const char* end = memmem(s, n, "\r\n\r\n", 4);
    *length = 0;
    if (!end) return 0;
    size_t size = (size_t)(end - s) + 4;
    if (memcmp(s, "GET ", 4)) return size;
    const char* line = memchr(s, '\n', (size_t)(end + 2 - s));
    const char* space = memchr(s + 4, ' ', (size_t)(line - s - 4));
    for (const char* l = line + 1; l < end;) {
        const char* next = memchr(l, '\n', (size_t)(end + 2 - l));
        const char* colon = memchr(l, ':', (size_t)(next - l));
        if (colon && colon - l == 14 && !strncasecmp(l, "content-length", 14)) {
            do colon++; while (*colon == ' ');
            if (*colon != '0' || colon[1] != '\r') return size;
        }
        l = next + 1;
    }
    *path = s + 4;
    *length = (size_t)((space ? space : line - 1) - *path);
    return size;
}

static void* serve(void* listener) {
    int fd = accept(*(int*)listener, 0, 0), on = 1;
    if (fd < 0) stop("accept");
    setsockopt(fd, IPPROTO_TCP, TCP_NODELAY, &on, sizeof on);
    Map m = {calloc(16, sizeof *m.at), 16, 0};
    Buffer buffer = {0}, answers = {0};
    char chunk[16384];
    ssize_t n;
    while ((n = recv(fd, chunk, sizeof chunk, 0)) > 0) {
        add(&buffer, chunk, (size_t)n);
        answers.len = 0;
        size_t used = 0, size, length;
        const char* path;
        while ((size = parse_request(buffer.at + used, buffer.len - used, &path, &length))) {
            used += size;
            if (length > 7 && !memcmp(path, "/count/", 7)) {
                char body[16], s[128];
                int k = snprintf(body, sizeof body, "%d\n", count(&m, path + 7, length - 7));
                add(&answers, s, (size_t)snprintf(s, sizeof s, "HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nContent-Length: %d\r\n\r\n%s", k, body));
            } else add(&answers, "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\n\r\n", 45);
        }
        take_away(&buffer, used);
        send_all(fd, &answers);
    }
    if (n < 0) stop("recv");
    for (size_t i = 0; i < m.room; i++) free(m.at[i].key);
    free(m.at);
    free(buffer.at);
    free(answers.at);
    close(fd);
    return 0;
}

int main(void) {
    struct sockaddr_in addr = {.sin_family = AF_INET, .sin_port = htons(PORT), .sin_addr.s_addr = htonl(INADDR_LOOPBACK)};
    int listener = socket(AF_INET, SOCK_STREAM, 0), on = 1;
    setsockopt(listener, SOL_SOCKET, SO_REUSEADDR, &on, sizeof on);
    if (bind(listener, (void*)&addr, sizeof addr) || listen(listener, 16)) stop("listen");
    pthread_t server;
    pthread_create(&server, 0, serve, &listener);
    int fd = socket(AF_INET, SOCK_STREAM, 0);
    if (connect(fd, (void*)&addr, sizeof addr)) stop("connect");
    setsockopt(fd, IPPROTO_TCP, TCP_NODELAY, &on, sizeof on);

    int64_t x = 42, sum = 0;
    size_t size = 0;
    Buffer requests = {0}, buffer = {0};
    char chunk[16384];
    for (int i = 0; i < BATCHES; i++) {
        requests.len = buffer.len = 0;
        for (int k = 0; k < TOGETHER; k++) {
            char s[128];
            x = (x * 1103515245 + 12345) % 2147483648;
            add(&requests, s, (size_t)snprintf(s, sizeof s, "GET /count/item%ld HTTP/1.1\r\nHost: localhost\r\nAccept: text/plain\r\n\r\n", x / 64 % 1000));
        }
        send_all(fd, &requests);
        for (int missing = TOGETHER; missing > 0;) {
            ssize_t n = recv(fd, chunk, sizeof chunk, 0);
            if (n <= 0) stop("recv");
            size += (size_t)n;
            add(&buffer, chunk, (size_t)n);
            // Each answer ends with a number and a line end behind the empty line.
            size_t used = 0;
            const char* found;
            while ((found = memmem(buffer.at + used, buffer.len - used, "\r\n\r\n", 4))) {
                const char* body = found + 4;
                const char* end = memchr(body, '\n', (size_t)(buffer.at + buffer.len - body));
                if (!end) break;
                for (const char* b = body; b < end; b++) sum += *b - '0';
                used = (size_t)(end + 1 - buffer.at);
                missing--;
            }
            take_away(&buffer, used);
        }
    }
    printf("%ld %zu\n", sum, size);
    close(fd);
    pthread_join(server, 0);
    close(listener);
    free(requests.at);
    free(buffer.at);
}
