// Runs a program and reports how long it took and how much memory it used:
// "status nanoseconds kilobytes" on standard error. It is tiny because a new
// process starts out with the peak memory of the one that started it.
#include <stdio.h>
#include <sys/resource.h>
#include <sys/wait.h>
#include <time.h>
#include <unistd.h>

int main(int argc, char** argv) {
    struct timespec a, b;
    struct rusage used;
    int status;
    if (argc < 2) return 2;
    clock_gettime(CLOCK_MONOTONIC, &a);
    pid_t child = fork();
    if (child < 0) return 2;
    if (!child) {
        execvp(argv[1], argv + 1);
        _exit(127);
    }
    wait4(child, &status, 0, &used);
    clock_gettime(CLOCK_MONOTONIC, &b);
    long long ns = (b.tv_sec - a.tv_sec) * 1000000000ll + b.tv_nsec - a.tv_nsec;
    fprintf(stderr, "%d %lld %ld\n", status, ns, used.ru_maxrss);
}
