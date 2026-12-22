#include <stdio.h>
#include <stdlib.h>

int main(void) {
    size_t n = 700;
    double *a = malloc(n * n * sizeof *a), *b = malloc(n * n * sizeof *b), *c = calloc(n * n, sizeof *c);
    for (size_t i = 0; i < n; i++)
        for (size_t j = 0; j < n; j++) {
            a[i * n + j] = (double)(i * j % 7 + 1);
            b[i * n + j] = (double)((i + j) % 5 + 1);
        }
    for (size_t i = 0; i < n; i++)
        for (size_t k = 0; k < n; k++) {
            double x = a[i * n + k];
            for (size_t j = 0; j < n; j++) c[i * n + j] += x * b[k * n + j];
        }
    double sum = 0;
    for (size_t i = 0; i < n * n; i++) sum += c[i];
    printf("%.0f\n", sum);
    free(a); free(b); free(c);
}
