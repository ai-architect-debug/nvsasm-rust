//! Ampere-and-newer CUDA cubin infrastructure.
//!
//! Container replay is deliberately separate from instruction encoding.
//! No SASS assembler or complete architecture encoder is available yet.
pub mod compare;
pub mod control;
pub mod elf;
pub mod model;
pub mod target;
