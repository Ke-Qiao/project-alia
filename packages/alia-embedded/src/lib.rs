#![allow(dead_code)]

pub mod binding;
pub mod config;
pub mod grpc;
pub mod identity;
pub mod module;
pub mod plugin;
pub mod settings;
pub mod speaker_benchmark;
pub mod storage;

pub use module::EmbeddedBuilder;
