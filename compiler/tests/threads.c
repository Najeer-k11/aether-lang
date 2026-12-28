// Uses the runtime from many threads at once. `threads.rs` builds this, also
// with the tool that looks for races, and checks what it prints.
#include "../std/runtime.h"
#include <sched.h>

enum { THREADS = 16 };

static int running; // atomic
static void (*work)(int);

static void check_at(bool good, const char* what, int line) {
    if (good) return;
    fprintf(stderr, "line %d: %s\n", line, what);
    _exit(1);
}
#define check(x) check_at(x, #x, __LINE__)

static void one(void* n) {
    work((int)(intptr_t)n);
    __atomic_sub_fetch(&running, 1, __ATOMIC_ACQ_REL);
}

static void on_all(void (*f)(int)) {
    work = f;
    __atomic_store_n(&running, THREADS, __ATOMIC_RELEASE);
    for (intptr_t i = 0; i < THREADS; i++) check(ae_start_thread(one, (void*)i, true));
    while (__atomic_load_n(&running, __ATOMIC_ACQUIRE)) check(ae_sleep(1000000, "test"));
}

// Blocks that one thread takes and another one frees
typedef struct block { struct block* next; size_t size; unsigned char data[]; } block;
static ae_lock boxes_lock;
static block* boxes;
static size_t in_boxes;

static block* fill(unsigned seed) {
    size_t size = sizeof(block) + seed % 700;
    block* b = ae_alloc(size);
    b->size = size;
    memset(b->data, (int)(size & 255), size - sizeof *b);
    return b;
}

static void empty(block* b) {
    for (size_t i = 0; i < b->size - sizeof *b; i++) check(b->data[i] == (b->size & 255));
    ae_free(b);
}

static void pass_blocks(int me) {
    unsigned x = (unsigned)me * 7919 + 1;
    for (int i = 0; i < 20000; i++) {
        x = x * 1103515245 + 12345;
        // Half of the threads only take, and the others only free.
        if (me % 2) {
            block* b = fill(x >> 8);
            while (true) {
                ae_take_lock(&boxes_lock);
                bool room = in_boxes < 1000;
                if (room) { b->next = boxes; boxes = b; in_boxes++; }
                ae_give_lock(&boxes_lock);
                if (room) break;
                sched_yield();
            }
        } else {
            block* b = 0;
            while (!b) {
                ae_take_lock(&boxes_lock);
                if ((b = boxes)) { boxes = b->next; in_boxes--; }
                ae_give_lock(&boxes_lock);
                if (!b) sched_yield();
            }
            empty(b);
        }
    }
}

// A mutex, for threads that have several tasks each
static uint32_t held;
static ae_queue waiting;
static int64_t counted;

static void count_up(int times, bool sleeps) {
    for (int i = 0; i < times; i++) {
        check(ae_hold(&held, &waiting, "test"));
        int64_t old = counted;
        if (sleeps && i % 50 == 0) ae_sleep(20000, "test");
        counted = old + 1;
        ae_let_loose(&held, &waiting);
    }
}
static void hold_alone(int me) { (void)me; count_up(5000, false); }
static void run_task(ae_task* t) { (void)t; count_up(200, true); }
static const ae_task_kind kind = {.run = run_task};
static void hold_as_tasks(int me) {
    (void)me;
    ae_scope s;
    ae_open_scope(&s);
    for (int i = 0; i < 4; i++) ae_release(ae_spawn(&kind, (ae_fn){0}, &s, "test"), "test", true);
    check(ae_close_scope(&s, "test"));
}

// Atomics, small and large
typedef struct { uint64_t a, b, c; } large;
static uint32_t small_cell;
static large large_cell;
static void change_cells(int me) {
    (void)me;
    for (int i = 0; i < 5000; i++) {
        uint32_t x, y;
        ae_load(&small_cell, &x, sizeof x);
        do y = x + 1; while (!ae_replace(&small_cell, &x, &y, sizeof x));
        large l, m;
        ae_load(&large_cell, &l, sizeof l);
        do {
            check(l.a == l.b && l.b == l.c);
            m = (large){l.a + 1, l.b + 1, l.c + 1};
        } while (!ae_replace(&large_cell, &l, &m, sizeof l));
    }
}

// Constants: one needs the other
static int made; // atomic
static int* inner(void) {
    static int v;
    static bool done;
    if (AE_UNLIKELY(!ae_is_made(&done)) && ae_make(&done)) { __atomic_add_fetch(&made, 1, __ATOMIC_RELAXED); v = 20; ae_made(&done); }
    return &v;
}
static int* outer(void) {
    static int v;
    static bool done;
    if (AE_UNLIKELY(!ae_is_made(&done)) && ae_make(&done)) {
        __atomic_add_fetch(&made, 1, __ATOMIC_RELAXED);
        usleep(2000);
        v = *inner() * 2;
        ae_made(&done);
    }
    return &v;
}
static void use_constants(int me) { check(me % 2 ? *outer() == 40 : *inner() == 20); }

static void print_lines(int me) {
    char line[80];
    int n = snprintf(line, sizeof line, "thread %d says a line that must stay whole", me);
    for (int i = 0; i < 200; i++) ae_print((ae_slice){line, (size_t)n});
}

static void take_some(int me) {
    void* all[300];
    for (int i = 0; i < 300; i++) all[i] = ae_alloc((size_t)(i + me) % 512);
    for (int i = 0; i < 300; i++) ae_free(all[i]);
}

static void program(void) {
    on_all(pass_blocks);
    check(!boxes);
#ifndef AE_ONLY_MALLOC
    // 160,000 blocks went through, but only 1,000 were there at a time.
    check(ae_small_used < (size_t)2000 * AE_PAGE);
#endif
    on_all(hold_alone);
    check(counted == THREADS * 5000);
    counted = 0;
    on_all(hold_as_tasks);
    check(counted == THREADS * 4 * 200);
    on_all(change_cells);
    check(small_cell == THREADS * 5000 && large_cell.b == THREADS * 5000);
    on_all(use_constants);
    check(made == 2);
    on_all(print_lines);
    // Threads that end leave their memory to others.
    on_all(take_some);
    size_t before = __atomic_load_n(&ae_small_used, __ATOMIC_RELAXED);
    for (int i = 0; i < 40; i++) on_all(take_some);
#ifndef AE_ONLY_MALLOC
    check(__atomic_load_n(&ae_small_used, __ATOMIC_RELAXED) < before + (size_t)2000 * AE_PAGE);
#endif
    while (ae_others) ae_sleep(1000000, "test");
    ae_print((ae_slice){"done", 4});
}

int main(int argc, char** argv) { return ae_start(argc, argv, program); }
