// C has no hash map, so this one is written by hand: open addressing, at most
// half full.
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>

typedef struct { int32_t key, count; } Entry; // free if the count is 0
typedef struct { Entry* at; size_t room, len; } Map;

static Entry* find(Map* m, int32_t key) {
    size_t i = ((uint64_t)(uint32_t)key * 0x9E3779B97F4A7C15u >> 32) & (m->room - 1);
    while (m->at[i].count && m->at[i].key != key) i = (i + 1) & (m->room - 1);
    return &m->at[i];
}

static void add(Map* m, int32_t key) {
    Entry* e = find(m, key);
    if (!e->count) {
        if (++m->len * 2 > m->room) {
            Map more = {calloc(m->room * 2, sizeof *m->at), m->room * 2, m->len};
            for (size_t i = 0; i < m->room; i++)
                if (m->at[i].count) *find(&more, m->at[i].key) = m->at[i];
            free(m->at);
            *m = more;
            e = find(m, key);
        }
        e->key = key;
    }
    e->count++;
}

int main(void) {
    int64_t x = 42, h = 0;
    Map m = {calloc(16, sizeof *m.at), 16, 0};
    for (int i = 0; i < 5000000; i++) {
        x = (x * 1103515245 + 12345) % 2147483648;
        add(&m, (int32_t)(x / 64 % 500000));
    }
    for (int32_t key = 0; key < 500000; key++) h = (h * 31 + find(&m, key)->count) % 1000000007;
    printf("%zu %ld\n", m.len, h);
    free(m.at);
}
