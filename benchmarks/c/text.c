// Reads a log: takes each line apart, counts words without regard to case,
// and replaces a part of the text. The map is the one of words.c.
#define _GNU_SOURCE
#include <ctype.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

static const char* syllables[12] = {"ba", "Ko", "ri", "te", "mu", "La", "so", "ne", "vi", "Da", "pe", "gu"};
static const char* levels[4] = {"INFO", "WARN", "ERROR", "DEBUG"};

typedef struct { char* at; size_t len, room; } Buffer;

static void add(Buffer* b, const char* s, size_t n) {
    if (b->len + n > b->room) {
        b->room = b->room * 2 > b->len + n ? b->room * 2 : b->len + n;
        b->at = realloc(b->at, b->room);
    }
    memcpy(b->at + b->len, s, n);
    b->len += n;
}

typedef struct { char* key; size_t len; uint64_t hash; int32_t count; } Entry;
typedef struct { Entry* at; size_t room, len; } Map;

static Entry* find(Map* m, const char* key, size_t n, uint64_t h) {
    size_t i = h & (m->room - 1);
    while (m->at[i].key && (m->at[i].hash != h || m->at[i].len != n || memcmp(m->at[i].key, key, n))) i = (i + 1) & (m->room - 1);
    return &m->at[i];
}

static void count(Map* m, const char* key, size_t n) {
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
    e->count++;
}

static int compare(const void* a, const void* b) {
    const Entry *x = a, *y = b;
    return x->count != y->count ? (x->count < y->count) - (x->count > y->count) : strcmp(x->key, y->key);
}

int main(void) {
    int64_t x = 42;
    Buffer log = {0};
    for (int i = 0; i < 120000; i++) {
        char s[64];
        x = (x * 1103515245 + 12345) % 2147483648;
        add(&log, s, (size_t)snprintf(s, sizeof s, "2026-12-%02ld %s worker-%ld: ", x / 64 % 28 + 1, levels[x / 4096 % 4], x / 64 % 16));
        for (int w = 0; w < 8; w++) {
            x = (x * 1103515245 + 12345) % 2147483648;
            if (w) add(&log, " ", 1);
            for (int k = 0; k < x / 65536 % 3 + 1; k++) add(&log, syllables[(x / 64 >> (k * 5)) % 12], 2);
            if (x / 1024 % 9 == 0) add(&log, ",", 1);
        }
        add(&log, ".\n", 2);
    }

    Map m = {calloc(16, sizeof *m.at), 16, 0};
    int lines = 0, errors = 0;
    Buffer lower = {0};
    for (char *line = log.at, *end = log.at + log.len; line < end;) {
        char* stop = memchr(line, '\n', (size_t)(end - line));
        lines++;
        char* colon = memmem(line, (size_t)(stop - line), ": ", 2);
        if (colon) {
            if (memmem(line, (size_t)(colon - line), "ERROR", 5)) errors++;
            for (char* part = colon + 2; part <= stop;) {
                char* space = memchr(part, ' ', (size_t)(stop - part));
                if (!space) space = stop;
                size_t n = (size_t)(space - part);
                if (n && (part[n - 1] == '.' || part[n - 1] == ',')) n--;
                if (n) {
                    lower.len = 0;
                    add(&lower, part, n);
                    for (size_t i = 0; i < n; i++) lower.at[i] = (char)tolower((unsigned char)lower.at[i]);
                    count(&m, lower.at, n);
                }
                part = space + 1;
            }
        }
        line = stop + 1;
    }
    size_t n = 0;
    for (size_t i = 0; i < m.room; i++) if (m.at[i].key) m.at[n++] = m.at[i];
    qsort(m.at, n, sizeof *m.at, compare);
    for (int i = 0; i < 5; i++) printf("%s %d\n", m.at[i].key, m.at[i].count);

    // `ERROR` becomes `FAILURE`.
    Buffer changed = {0};
    char *rest = log.at, *end = log.at + log.len, *found;
    while ((found = memmem(rest, (size_t)(end - rest), "ERROR", 5))) {
        add(&changed, rest, (size_t)(found - rest));
        add(&changed, "FAILURE", 7);
        rest = found + 5;
    }
    add(&changed, rest, (size_t)(end - rest));
    printf("%d %d %zu %zu %zu\n", lines, errors, n, log.len, changed.len);
    for (size_t i = 0; i < n; i++) free(m.at[i].key);
    free(m.at);
    free(log.at);
    free(changed.at);
    free(lower.at);
}
