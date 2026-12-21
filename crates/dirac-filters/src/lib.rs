//! Layer 3 over DiracIO: Dirac filter formats and slot upload.
//!
//! - [`design`]: the receiver's multirate cell format and validated designs.
//! - [`model`]: the client's multirate signal flow, to simulate a design.
//! - [`upload`]: the verified unsigned structured upload transaction.
//! - [`activation`]: snapshot, the verified activation order (native import
//!   and selection, and acoustically processed coefficients), and full restore.

pub mod activation;
pub mod design;
pub mod model;
pub mod upload;
