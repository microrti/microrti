//! A gateway federate between a DIS network (IEEE 1278.1, versions 6 and 7) and an HLA 4 federation
//! execution that uses the RPR FOM 2.0.
#![warn(missing_docs)]

pub mod app;
pub mod bridge;
pub mod config;
pub mod dis;
pub mod geo;
pub mod hla;
pub mod net;
pub mod rpr;
pub mod tools;
