//! Audyssey MultEQ control protocol spoken by Denon/Marantz receivers on TCP
//! 1256. Wire format and behaviour:
//! `docs/audyssey-wire-spec.md`.

pub mod client;
pub mod commands;
pub mod packet;
pub mod upload;

pub use client::{
    decode_response, response_coef, spl_db, AudysseyClient, Error, Response, DEFAULT_PORT, GET_RESPON_TOTAL,
    START_CHNL_IDLE,
};
pub use packet::{Framer, Packet, PacketError, MAX_PACKET, MAX_PARAMS};
