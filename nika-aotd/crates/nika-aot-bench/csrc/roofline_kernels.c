#include "roofline_kernels.h"

#include <stdlib.h>
#include <string.h>

#if defined(_WIN32)
#include <windows.h>
static uint64_t nika_now_ns(void) {
    LARGE_INTEGER freq;
    LARGE_INTEGER counter;
    if (!QueryPerformanceFrequency(&freq) || freq.QuadPart <= 0) {
        return 0;
    }
    if (!QueryPerformanceCounter(&counter)) {
        return 0;
    }
    return (uint64_t)((double)counter.QuadPart * 1000000000.0 /
                      (double)freq.QuadPart);
}
#else
#include <time.h>
static uint64_t nika_now_ns(void) {
    struct timespec ts;
    if (clock_gettime(CLOCK_MONOTONIC, &ts) != 0) {
        return 0;
    }
    return (uint64_t)ts.tv_sec * 1000000000ULL + (uint64_t)ts.tv_nsec;
}
#endif

const char *nika_bench_backend_version(void) {
    return "nika-aot-bench-c11-v1";
}

int nika_stream_sweep(size_t working_set_bytes, uint32_t iterations,
                      nika_stream_result_t *out) {
    const size_t max_bytes = (size_t)(2ULL * 1024ULL * 1024ULL * 1024ULL);
    size_t count;
    size_t alloc_bytes;
    double *buf;
    size_t i;
    uint32_t it;
    uint64_t start_ns;
    uint64_t end_ns;
    uint64_t checksum = 0;

    if (out == NULL || working_set_bytes == 0 || iterations == 0) {
        return -1;
    }
    if (working_set_bytes > max_bytes) {
        return -2;
    }
    count = working_set_bytes / sizeof(double);
    if (count == 0) {
        count = 1;
    }
    alloc_bytes = count * sizeof(double);
    buf = (double *)malloc(alloc_bytes);
    if (buf == NULL) {
        return -3;
    }
    for (i = 0; i < count; ++i) {
        buf[i] = (double)(i % 251) * 0.5;
    }

    start_ns = nika_now_ns();
    for (it = 0; it < iterations; ++it) {
        for (i = 0; i < count; ++i) {
            buf[i] = buf[i] * 1.0000001 + 0.0000001;
        }
    }
    end_ns = nika_now_ns();

    for (i = 0; i < count; ++i) {
        checksum += (uint64_t)(buf[i] * 1000.0);
    }
    free(buf);

    out->elapsed_ns = end_ns >= start_ns ? end_ns - start_ns : 0;
    out->bytes_processed = (uint64_t)alloc_bytes * (uint64_t)iterations * 2ULL;
    out->checksum = checksum;
    return 0;
}

int nika_fma_chain(uint64_t fma_ops, double a, double b,
                   nika_fma_result_t *out) {
    uint64_t groups;
    uint64_t ops;
    uint64_t i;
    uint64_t start_ns;
    uint64_t end_ns;
    double a0;
    double a1;
    double a2;
    double a3;
    double total;
    double m;

    if (out == NULL || fma_ops == 0 || b < 0.0 || b > 2.0) {
        return -1;
    }
    if (fma_ops > 2000000000ULL) {
        return -2;
    }
    groups = fma_ops / 4ULL;
    if (groups == 0) {
        groups = 1;
    }
    ops = groups * 4ULL;
    a0 = a;
    a1 = a + 0.1;
    a2 = a + 0.2;
    a3 = a + 0.3;
    m = b;

    start_ns = nika_now_ns();
    for (i = 0; i < groups; ++i) {
        a0 = a0 * m + 0.5;
        a1 = a1 * m + 0.5;
        a2 = a2 * m + 0.5;
        a3 = a3 * m + 0.5;
    }
    end_ns = nika_now_ns();

    total = a0 + a1 + a2 + a3;
    if (!(total >= 0.0) || total > 1.0e300) {
        total = 0.0;
    }

    out->elapsed_ns = end_ns >= start_ns ? end_ns - start_ns : 0;
    out->operations = ops * 2ULL;
    out->checksum = (uint64_t)(total * 1000.0) & 0xFFFFFFFFULL;
    return 0;
}
