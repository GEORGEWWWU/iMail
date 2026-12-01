#[cfg(target_os = "android")]
mod app;
#[cfg(target_os = "android")]
#[path = "../../../src/link_safety.rs"]
mod link_safety;
#[cfg(target_os = "android")]
mod platform;
