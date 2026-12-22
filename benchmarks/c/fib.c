#include <stdint.h>
#include <stdio.h>

static int32_t fib(int32_t n) { return n < 2 ? n : fib(n - 1) + fib(n - 2); }

int main(void) { printf("%d\n", fib(40)); }
