// C has no hash map, so this one is written by hand: open addressing, at most
// half full, FNV-1a.
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

typedef struct { char* key; uint64_t hash; int32_t count; } Entry;
typedef struct { Entry* at; size_t room, len; } Map;

static uint64_t hash(const char* s) {
    uint64_t h = 0xcbf29ce484222325u;
    for (; *s; s++) h = (h ^ (unsigned char)*s) * 0x100000001b3u;
    return h ^ h >> 32;
}

static Entry* find(Map* m, const char* key, uint64_t h) {
    size_t i = h & (m->room - 1);
    while (m->at[i].key && (m->at[i].hash != h || strcmp(m->at[i].key, key))) i = (i + 1) & (m->room - 1);
    return &m->at[i];
}

static void add(Map* m, const char* key) {
    uint64_t h = hash(key);
    Entry* e = find(m, key, h);
    if (!e->key) {
        if (++m->len * 2 > m->room) {
            Map more = {calloc(m->room * 2, sizeof *m->at), m->room * 2, m->len};
            for (size_t i = 0; i < m->room; i++)
                if (m->at[i].key) *find(&more, m->at[i].key, m->at[i].hash) = m->at[i];
            free(m->at);
            *m = more;
            e = find(m, key, h);
        }
        e->key = strdup(key);
        e->hash = h;
    }
    e->count++;
}

int main(void) {
    int64_t x = 42;
    Map m = {calloc(16, sizeof *m.at), 16, 0};
    for (int i = 0; i < 2000000; i++) {
        x = (x * 1103515245 + 12345) % 2147483648;
        char word[32];
        snprintf(word, sizeof word, "word%ld", x / 64 % 100000);
        add(&m, word);
    }
    size_t length = 0;
    int32_t most = 0;
    for (size_t i = 0; i < m.room; i++)
        if (m.at[i].key) {
            length += strlen(m.at[i].key);
            if (m.at[i].count > most) most = m.at[i].count;
            free(m.at[i].key);
        }
    printf("%zu %zu %d\n", m.len, length, most);
    free(m.at);
}
