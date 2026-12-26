// Quicksort, written the same way in each language: the middle one of three
// as pivot, and insertion sort for short pieces.
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>

static int32_t min(int32_t a, int32_t b) { return a < b ? a : b; }
static int32_t max(int32_t a, int32_t b) { return a > b ? a : b; }

static void sort(int32_t* v, size_t n) {
    size_t low = 0, high = n;
    while (high - low > 16) {
        size_t middle = low + (high - low) / 2;
        int32_t a = v[low], b = v[middle], c = v[high - 1];
        int32_t pivot = max(min(a, b), min(max(a, b), c));
        size_t i = low, j = high - 1;
        while (1) {
            while (v[i] < pivot) i++;
            while (v[j] > pivot) j--;
            if (i >= j) break;
            int32_t t = v[i];
            v[i] = v[j];
            v[j] = t;
            i++;
            j--;
        }
        // The shorter piece is sorted by a call, the longer one by this loop.
        if (i - low < high - i) {
            sort(v + low, i - low);
            low = i;
        } else {
            sort(v + i, high - i);
            high = i;
        }
    }
    for (size_t k = low + 1; k < high; k++) {
        int32_t x = v[k];
        size_t j = k;
        while (j > low && v[j - 1] > x) {
            v[j] = v[j - 1];
            j--;
        }
        v[j] = x;
    }
}

int main(void) {
    int64_t x = 42, h = 0;
    size_t n = 0, room = 4;
    int32_t* v = malloc(room * sizeof *v);
    for (size_t i = 0; i < 2000000; i++) {
        x = (x * 1103515245 + 12345) % 2147483648;
        if (n == room) v = realloc(v, (room *= 2) * sizeof *v);
        v[n++] = (int32_t)x;
    }
    sort(v, n);
    for (size_t i = 0; i < n; i++) h = (h * 31 + v[i]) % 1000000007;
    printf("%ld\n", h);
    free(v);
}
