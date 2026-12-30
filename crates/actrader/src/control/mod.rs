//! Operator control (feature 010): kill switch, resume, and manual position control.
//!
//! One `ControlDesk` per Instance serialises every control request from the dashboard and the CLI
//! inbox. This module depends on `policy`, `execution`, `audit`, `clock` and `store` only; it has
//! no `gateway` import and makes no AI call (FR-033).

pub mod banner;
pub mod confirm;
pub mod consequence;
pub mod desk;
pub mod flatten;
pub mod fold;
pub mod inbox;
pub mod request;
pub mod validate;
