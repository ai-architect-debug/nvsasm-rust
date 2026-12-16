//! Ampere-and-newer CUDA cubin infrastructure.
//!
//! Container replay is deliberately separate from instruction encoding.
//! Single-instruction encoding currently supports validated SM80/SM86 models.
//! Whole-cubin SASS assembly is not implemented.
pub mod compare;
pub mod control;
pub mod elf;
pub mod encode;
pub mod model;
pub mod syntax;
pub mod target;
