// Report the user program's wall time and Linux maximum resident set.
// fd 3 belongs to the wrapper. Never include metrics in the program output.
#define _GNU_SOURCE
#include <errno.h>
#include <stdio.h>
#include <sys/resource.h>
#include <sys/wait.h>
#include <time.h>
#include <unistd.h>

int main(int argc, char **argv) {
    if (argc < 2) return 125;
    struct timespec start, end;
    struct rusage usage;
    if (clock_gettime(CLOCK_MONOTONIC, &start)) return 125;
    pid_t pid = fork();
    if (pid < 0) return 125;
    if (!pid) {
        close(3);
        execvp(argv[1], argv + 1);
        _exit(127);
    }
    int status;
    while (wait4(pid, &status, 0, &usage) < 0)
        if (errno != EINTR) return 125;
    if (!clock_gettime(CLOCK_MONOTONIC, &end)) {
        long long us = (end.tv_sec - start.tv_sec) * 1000000LL +
                       (end.tv_nsec - start.tv_nsec) / 1000;
        dprintf(3, "{\"program_us\":%lld,\"peak_kib\":%ld}\n", us, usage.ru_maxrss);
    }
    return WIFEXITED(status) ? WEXITSTATUS(status) : 128 + WTERMSIG(status);
}
