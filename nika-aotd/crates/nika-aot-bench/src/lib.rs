use std::fmt;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StreamBenchmark {
    pub working_set_bytes: u64,
    pub iterations: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StreamMeasurement {
    pub elapsed_ns: u64,
    pub bytes_processed: u64,
    pub checksum: u64,
}

impl StreamMeasurement {
    pub fn bytes_per_sec(&self) -> Option<f64> {
        if self.elapsed_ns == 0 {
            None
        } else {
            Some(self.bytes_processed as f64 * 1e9 / self.elapsed_ns as f64)
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ComputeBenchmark {
    pub fma_ops: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ComputeMeasurement {
    pub elapsed_ns: u64,
    pub operations: u64,
    pub checksum: u64,
}

impl ComputeMeasurement {
    pub fn flops_per_sec(&self) -> Option<f64> {
        if self.elapsed_ns == 0 {
            None
        } else {
            Some(self.operations as f64 * 1e9 / self.elapsed_ns as f64)
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BenchError {
    pub message: String,
}

impl BenchError {
    pub fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
        }
    }
}

impl fmt::Display for BenchError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for BenchError {}

pub trait BenchmarkBackend {
    fn backend_name(&self) -> &'static str;
    fn stream(&mut self, request: StreamBenchmark) -> Result<StreamMeasurement, BenchError>;
    fn fma_chain(
        &mut self,
        request: ComputeBenchmark,
    ) -> Result<ComputeMeasurement, BenchError>;
}

/// Deterministic pure-Rust backend used when the C kernels are disabled or no
/// C toolchain is available. Models cache-hierarchy bandwidth tiers so tests
/// and dry-runs are reproducible on any host.
#[derive(Debug, Clone, Copy, Default)]
pub struct MockBackend;

impl BenchmarkBackend for MockBackend {
    fn backend_name(&self) -> &'static str {
        "mock-deterministic"
    }

    fn stream(&mut self, request: StreamBenchmark) -> Result<StreamMeasurement, BenchError> {
        if request.working_set_bytes == 0 || request.iterations == 0 {
            return Err(BenchError::new(
                "working_set_bytes and iterations must be greater than zero",
            ));
        }
        let bytes = request
            .working_set_bytes
            .checked_mul(u64::from(request.iterations))
            .and_then(|value| value.checked_mul(2))
            .ok_or_else(|| BenchError::new("stream byte count overflowed u64"))?;
        let bandwidth = match request.working_set_bytes {
            0..=32_768 => 200.0e9,
            32_769..=524_288 => 120.0e9,
            524_289..=8_388_608 => 70.0e9,
            _ => 40.0e9,
        };
        let elapsed_ns = ((bytes as f64 / bandwidth) * 1e9).ceil().max(1.0) as u64;
        Ok(StreamMeasurement {
            elapsed_ns,
            bytes_processed: bytes,
            checksum: request.working_set_bytes ^ u64::from(request.iterations),
        })
    }

    fn fma_chain(
        &mut self,
        request: ComputeBenchmark,
    ) -> Result<ComputeMeasurement, BenchError> {
        if request.fma_ops == 0 {
            return Err(BenchError::new("fma_ops must be greater than zero"));
        }
        let operations = request
            .fma_ops
            .checked_mul(2)
            .ok_or_else(|| BenchError::new("flop count overflowed u64"))?;
        let peak_flops = 50.0e9;
        let elapsed_ns = ((operations as f64 / peak_flops) * 1e9)
            .ceil()
            .max(1.0) as u64;
        Ok(ComputeMeasurement {
            elapsed_ns,
            operations,
            checksum: request.fma_ops,
        })
    }
}

#[cfg(nika_has_c_kernels)]
mod ffi {
    use std::ffi::c_char;

    #[repr(C)]
    pub struct NativeStreamResult {
        pub elapsed_ns: u64,
        pub bytes_processed: u64,
        pub checksum: u64,
    }

    #[repr(C)]
    pub struct NativeFmaResult {
        pub elapsed_ns: u64,
        pub operations: u64,
        pub checksum: u64,
    }

    extern "C" {
        pub fn nika_stream_sweep(
            working_set_bytes: usize,
            iterations: u32,
            out: *mut NativeStreamResult,
        ) -> i32;
        pub fn nika_fma_chain(
            fma_ops: u64,
            a: f64,
            b: f64,
            out: *mut NativeFmaResult,
        ) -> i32;
        pub fn nika_bench_backend_version() -> *const c_char;
    }
}

#[cfg(nika_has_c_kernels)]
#[derive(Debug, Clone, Copy, Default)]
pub struct CKernelBackend;

#[cfg(nika_has_c_kernels)]
impl CKernelBackend {
    pub fn version(&self) -> String {
        // SAFETY: the C function returns a pointer to a static NUL-terminated string.
        let raw = unsafe { ffi::nika_bench_backend_version() };
        if raw.is_null() {
            return "unknown".to_string();
        }
        // SAFETY: `raw` is a valid NUL-terminated C string from static storage.
        unsafe { std::ffi::CStr::from_ptr(raw) }
            .to_string_lossy()
            .into_owned()
    }
}

#[cfg(nika_has_c_kernels)]
impl BenchmarkBackend for CKernelBackend {
    fn backend_name(&self) -> &'static str {
        "c-kernels"
    }

    fn stream(&mut self, request: StreamBenchmark) -> Result<StreamMeasurement, BenchError> {
        let working_set = usize::try_from(request.working_set_bytes)
            .map_err(|_| BenchError::new("working set exceeds host usize"))?;
        let mut out = ffi::NativeStreamResult {
            elapsed_ns: 0,
            bytes_processed: 0,
            checksum: 0,
        };
        // SAFETY: `out` is a valid pointer to a repr(C) struct matching the C layout.
        let rc = unsafe { ffi::nika_stream_sweep(working_set, request.iterations, &mut out) };
        if rc != 0 {
            return Err(BenchError::new(format!(
                "nika_stream_sweep failed with code {rc}"
            )));
        }
        Ok(StreamMeasurement {
            elapsed_ns: out.elapsed_ns,
            bytes_processed: out.bytes_processed,
            checksum: out.checksum,
        })
    }

    fn fma_chain(
        &mut self,
        request: ComputeBenchmark,
    ) -> Result<ComputeMeasurement, BenchError> {
        let mut out = ffi::NativeFmaResult {
            elapsed_ns: 0,
            operations: 0,
            checksum: 0,
        };
        // SAFETY: `out` is a valid pointer to a repr(C) struct matching the C layout.
        let rc = unsafe { ffi::nika_fma_chain(request.fma_ops, 1.0, 0.999_999_9, &mut out) };
        if rc != 0 {
            return Err(BenchError::new(format!(
                "nika_fma_chain failed with code {rc}"
            )));
        }
        Ok(ComputeMeasurement {
            elapsed_ns: out.elapsed_ns,
            operations: out.operations,
            checksum: out.checksum,
        })
    }
}

pub fn default_backend() -> Box<dyn BenchmarkBackend> {
    #[cfg(nika_has_c_kernels)]
    {
        Box::new(CKernelBackend)
    }
    #[cfg(not(nika_has_c_kernels))]
    {
        Box::new(MockBackend)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mock_backend_is_deterministic_and_cache_aware() {
        let mut backend = MockBackend;
        let small = backend
            .stream(StreamBenchmark {
                working_set_bytes: 8 * 1024,
                iterations: 4,
            })
            .expect("mock works");
        let small_again = backend
            .stream(StreamBenchmark {
                working_set_bytes: 8 * 1024,
                iterations: 4,
            })
            .expect("mock works");
        assert_eq!(small, small_again);
        assert_eq!(small.bytes_processed, 8 * 1024 * 4 * 2);

        let large = backend
            .stream(StreamBenchmark {
                working_set_bytes: 64 * 1024 * 1024,
                iterations: 1,
            })
            .expect("mock works");
        assert!(small.bytes_per_sec().expect("non-zero elapsed") > large.bytes_per_sec().expect("non-zero elapsed"));
    }

    #[test]
    fn mock_backend_counts_two_flops_per_fma() {
        let mut backend = MockBackend;
        let measurement = backend
            .fma_chain(ComputeBenchmark { fma_ops: 1_000 })
            .expect("mock works");
        assert_eq!(measurement.operations, 2_000);
        assert!(measurement.flops_per_sec().is_some());
        assert_eq!(measurement.flops_per_sec(), measurement.flops_per_sec());
    }

    #[test]
    fn mock_backend_rejects_invalid_requests_and_handles_overflow() {
        let mut backend = MockBackend;
        assert!(backend
            .stream(StreamBenchmark {
                working_set_bytes: 0,
                iterations: 1
            })
            .is_err());
        assert!(backend
            .stream(StreamBenchmark {
                working_set_bytes: 1024,
                iterations: 0
            })
            .is_err());
        assert!(backend
            .fma_chain(ComputeBenchmark { fma_ops: 0 })
            .is_err());
        assert!(backend
            .stream(StreamBenchmark {
                working_set_bytes: u64::MAX,
                iterations: 2
            })
            .is_err());
        assert!(backend
            .fma_chain(ComputeBenchmark { fma_ops: u64::MAX })
            .is_err());
    }

    #[cfg(nika_has_c_kernels)]
    #[test]
    fn c_backend_runs_small_stream_and_fma_kernels() {
        let mut backend = CKernelBackend;
        assert_eq!(backend.backend_name(), "c-kernels");
        assert!(!backend.version().is_empty());

        let stream = backend
            .stream(StreamBenchmark {
                working_set_bytes: 64 * 1024,
                iterations: 2,
            })
            .expect("C stream kernel succeeds");
        assert_eq!(stream.bytes_processed, 64 * 1024 * 2 * 2);

        let compute = backend
            .fma_chain(ComputeBenchmark { fma_ops: 16_384 })
            .expect("C fma kernel succeeds");
        assert_eq!(compute.operations, 32_768);

        assert!(backend
            .stream(StreamBenchmark {
                working_set_bytes: 0,
                iterations: 1
            })
            .is_err());
        assert!(backend
            .fma_chain(ComputeBenchmark { fma_ops: 0 })
            .is_err());
    }
}
