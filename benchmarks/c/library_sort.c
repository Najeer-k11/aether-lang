#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>

static int compare(const void* a, const void* b) {
    int32_t x = *(const int32_t*)a, y = *(const int32_t*)b;
    return (x > y) - (x < y);
}

int main(void) {
    int64_t x = 42, h = 0;
    size_t n = 2000000;
    int32_t* v = malloc(n * sizeof *v);
    for (size_t i = 0; i < n; i++) {
        x = (x * 1103515245 + 12345) % 2147483648;
        v[i] = (int32_t)x;
    }
    qsort(v, n, sizeof *v, compare);
    for (size_t i = 0; i < n; i++) h = (h * 31 + v[i]) % 1000000007;
    printf("%ld\n", h);
    free(v);
}
