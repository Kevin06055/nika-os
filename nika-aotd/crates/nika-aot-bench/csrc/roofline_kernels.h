#ifndef NIKA_ROOFLINE_KERNELS_H
#define NIKA_ROOFLINE_KERNELS_H

#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

typedef struct nika_stream_result {
    uint64_t elapsed_ns;
    uint64_t bytes_processed;
    uint64_t checksum;
} nika_stream_result_t;

typedef struct nika_fma_result {
    uint64_t elapsed_ns;
    uint64_t operations;
    uint64_t checksum;
} nika_fma_result_t;

/* Streaming read+write sweep over a working set of the requested size.
 * Returns 0 on success, negative error code on invalid arguments/failure. */
int nika_stream_sweep(size_t working_set_bytes, uint32_t iterations,
                      nika_stream_result_t *out);

/* Compute-throughput FMA-style loop. `operations` in the result counts FLOPs
 * (two per FMA). Returns 0 on success, negative error code on failure. */
int nika_fma_chain(uint64_t fma_ops, double a, double b, nika_fma_result_t *out);

const char *nika_bench_backend_version(void);

#ifdef __cplusplus
}
#endif

#endif /* NIKA_ROOFLINE_KERNELS_H */
