// Preloaded by the sleep tests: adds the seconds in $STRATA_TEST_CLOCK_SKEW to the wall
// clock and leaves the monotonic clock alone, which is what suspending Linux looks like.
#define _GNU_SOURCE
#include <fcntl.h>
#include <stdlib.h>
#include <sys/syscall.h>
#include <time.h>
#include <unistd.h>

int clock_gettime(clockid_t clock, struct timespec *value) {
    int result = syscall(SYS_clock_gettime, clock, value);
    const char *path = getenv("STRATA_TEST_CLOCK_SKEW");
    if (result == 0 && clock == CLOCK_REALTIME && path) {
        char text[32] = {0};
        int file = open(path, O_RDONLY);
        if (file >= 0) {
            if (read(file, text, sizeof text - 1) > 0) value->tv_sec += atol(text);
            close(file);
        }
    }
    return result;
}
