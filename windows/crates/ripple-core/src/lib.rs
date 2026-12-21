//! The part of ripple that decides where windows go: layouts, workspaces and the motion between
//! them. It knows nothing about Windows. The platform layer reports what happens on the desktop
//! and carries out what this crate decides, so everything here builds and tests on any system.

#![forbid(unsafe_code)]

pub mod channel;
pub mod commands;
pub mod common;
pub mod display;
pub mod geometry;
pub mod hotkey;
pub mod layout_engine;
pub mod model;
pub mod motion;
pub mod overview;
pub mod query;
pub mod reactor;
pub mod settings_ui;
pub mod window;
