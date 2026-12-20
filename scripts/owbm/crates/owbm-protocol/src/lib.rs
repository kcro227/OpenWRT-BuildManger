pub mod events;
pub mod kconfig_dto;
pub mod packages_dto;
pub mod pipelines_dto;
pub mod rest;

pub const PROTOCOL_VERSION: &str = "1.1.0";
pub const MIN_CLIENT_VERSION: &str = "0.2.0";
pub const DEFAULT_BIND_ADDR: &str = "127.0.0.1";
pub const DEFAULT_PORT: u16 = 27410;
