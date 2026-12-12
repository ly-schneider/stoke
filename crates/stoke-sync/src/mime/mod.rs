//! MIME: parsing what the server sends and building what we send.

pub mod build;
pub(crate) mod parse;

#[cfg(test)]
pub(crate) mod fixtures;
