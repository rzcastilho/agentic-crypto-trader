//! Approval gate and autonomy threshold (feature 009).
//!
//! A proposed entry whose order value exceeds the Operator's autonomy threshold waits for an
//! explicit decision before any order exists. The gate is a pure routing function; the desk is
//! the one place that holds pending requests. Nothing here reaches the gateway, an agent, or an
//! AI-provider client: the Operator decides, not a model (FR-031, Constitution I).

pub mod decision;
pub mod desk;
pub mod fold;
pub mod gate;
pub mod recheck;
pub mod request;
pub mod threshold;
