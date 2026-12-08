// SPDX-License-Identifier: GPL-2.0-only
#include <time.h>
int main(void) {
    struct timespec real, before, after;
    if (clock_gettime(CLOCK_REALTIME, &real) || real.tv_sec < 946684800 ||
        clock_gettime(CLOCK_MONOTONIC, &before))
        return 1;
    do {
        if (clock_gettime(CLOCK_MONOTONIC, &after) ||
            after.tv_nsec < 0 || after.tv_nsec >= 1000000000)
            return 2;
    } while (before.tv_sec == after.tv_sec && before.tv_nsec == after.tv_nsec);
    return after.tv_sec < before.tv_sec ||
        (after.tv_sec == before.tv_sec && after.tv_nsec < before.tv_nsec);
}
