//! Direct-I/O benchmark engines, aligned buffers, histograms, and temp-file safety for ferroDisc.

pub mod aligned_buf;
pub mod buffer_pool;
pub mod engine;
pub mod histogram;
pub mod prng;
pub mod runner;
pub mod tempfile;
pub mod workload;

pub use aligned_buf::AlignedBuf;
pub use buffer_pool::BufferPool;
pub use engine::{PhaseEngine, WorkerContext};
pub use histogram::LatencyHistogram;
pub use prng::Xoshiro256PlusPlus;
pub use runner::{BenchRunner, run_benchmark, run_benchmark_with_engine};
pub use tempfile::{TempFile, required_space_bytes, sweep_orphans};
pub use workload::Workload;
