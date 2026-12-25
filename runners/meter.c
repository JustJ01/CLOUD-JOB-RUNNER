// Local Linux runner. Start the wall clock immediately before fork, after
// input preparation. Only the supervisor reports deadline expiry, so a user
// exiting with 124 or 137 cannot manufacture a timeout verdict.
#define _GNU_SOURCE
#include <errno.h>
#include <signal.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/resource.h>
#include <sys/wait.h>
#include <time.h>
#include <unistd.h>

static volatile sig_atomic_t child, expired;
static void deadline(int sig) {
    (void)sig;
    int saved = errno;
    if (child > 0) {
        expired = 1;
        kill(-child, SIGKILL);
        kill(child, SIGKILL);
    }
    errno = saved;
}

struct result {
    int code, timed_out;
    long long us;
    long peak;
};

static int execute(char **cmd, unsigned limit, FILE **files, struct result *r) {
    struct timespec start, end;
    struct rusage usage;
    expired = 0;
    if (clock_gettime(CLOCK_MONOTONIC, &start)) return -1;
    pid_t pid = fork();
    if (pid < 0) return -1;
    if (!pid) {
        if (setpgid(0, 0)) _exit(125);
        if (files) {
            for (int i = 0; i < 3; ++i)
                if (dup2(fileno(files[i]), i) < 0) _exit(125);
            struct rlimit size = {1024 * 1024, 1024 * 1024};
            if (setrlimit(RLIMIT_FSIZE, &size)) _exit(125);
        }
        // Do not inherit the metric channel or session files.
        for (int fd = 3; fd < 128; ++fd) close(fd);
        execvp(cmd[0], cmd);
        _exit(127);
    }
    setpgid(pid, pid);
    child = pid;
    if (limit) alarm(limit);
    int status;
    while (wait4(pid, &status, 0, &usage) < 0)
        if (errno != EINTR) return -1;
    child = 0;
    alarm(0);
    if (clock_gettime(CLOCK_MONOTONIC, &end)) return -1;
    kill(-pid, SIGKILL);
    long long ns = (end.tv_sec - start.tv_sec) * 1000000000LL + end.tv_nsec - start.tv_nsec;
    r->us = ns / 1000;
    r->peak = usage.ru_maxrss;
    r->timed_out = expired || (limit && ns > limit * 1000000000LL);
    r->code = WIFEXITED(status) ? WEXITSTATUS(status) : 128 + WTERMSIG(status);
    return 0;
}

// Stress stream: one length-prefixed input, one fresh program process, then
// a status line and two bounded byte strings. No user output is parsed as
// control data. Each role has its own container for the duration of the job.
#define CAP 65536
static int session(char **cmd, unsigned limit) {
    char data[CAP], out[CAP + 1], err[4096];
    puts("READY");
    fflush(stdout);
    for (;;) {
        uint8_t len[4];
        if (fread(len, 1, 4, stdin) != 4) return feof(stdin) ? 0 : 125;
        uint32_t size = ((uint32_t)len[0] << 24) | (len[1] << 16) | (len[2] << 8) | len[3];
        if (size > CAP || fread(data, 1, size, stdin) != size) return 125;
        FILE *files[] = {tmpfile(), tmpfile(), tmpfile()};
        if (!files[0] || !files[1] || !files[2]) return 125;
        if (fwrite(data, 1, size, files[0]) != size || fflush(files[0])) return 125;
        rewind(files[0]);
        struct result r;
        if (execute(cmd, limit, files, &r)) return 125;
        rewind(files[1]);
        rewind(files[2]);
        size_t a = fread(out, 1, sizeof(out), files[1]);
        size_t b = fread(err, 1, sizeof(err), files[2]);
        for (int i = 0; i < 3; ++i) fclose(files[i]);
        printf("%d %d %zu %zu\n", r.code, r.timed_out, a, b);
        if (fwrite(out, 1, a, stdout) != a || fwrite(err, 1, b, stdout) != b || fflush(stdout))
            return 125;
    }
}

int main(int argc, char **argv) {
    if (argc < 2) return 125;
    struct sigaction action = {.sa_handler = deadline};
    sigemptyset(&action.sa_mask);
    if (sigaction(SIGALRM, &action, NULL)) return 125;
    if (argc >= 4 && !strcmp(argv[1], "--session"))
        return session(argv + 3, (unsigned)atoi(argv[2]));
    unsigned limit = 0;
    if (argc >= 4 && !strcmp(argv[1], "--limit")) {
        limit = (unsigned)atoi(argv[2]);
        argv += 2;
    }
    struct result r;
    if (execute(argv + 1, limit, NULL, &r)) return 125;
    dprintf(3, "{\"program_us\":%lld,\"peak_kib\":%ld,\"timed_out\":%s}\n",
            r.us, r.peak, r.timed_out ? "true" : "false");
    return r.code;
}
