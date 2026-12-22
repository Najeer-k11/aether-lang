#include <stdbool.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

int main(void) {
    size_t n = 40000000, count = 0;
    bool* prime = malloc(n);
    memset(prime, true, n);
    prime[0] = prime[1] = false;
    for (size_t i = 2; i * i < n; i++)
        if (prime[i])
            for (size_t j = i * i; j < n; j += i) prime[j] = false;
    for (size_t i = 0; i < n; i++) count += prime[i];
    printf("%zu\n", count);
    free(prime);
}
