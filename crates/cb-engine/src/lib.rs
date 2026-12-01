//! The bundled Chronos engine: Chronobase starts `chronos serve` itself (see `supervisor`), on loopback, over TLS
//! with a certificate signed by an authority made for that start alone, and talks to it over its HTTP API (`client`).
//! The engine is a separate program, the signed `chronos` release: Chronobase never links it.

pub mod client;
pub mod supervisor;

pub use client::{Engine, EngineError, Target};
pub use supervisor::{attach, find_bin, Spec, Supervisor};
