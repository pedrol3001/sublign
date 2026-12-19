//! The HTTP side of Sublign: the Stremio addon protocol, configuration from the
//! environment, and the place where all parts are put together.

pub mod composition;
pub mod config;
pub mod routes;
mod stremio;
pub mod ticket;
