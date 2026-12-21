#![allow(dead_code)]

pub mod net {
    pub(crate) use mantos_core::net::checksum;

    pub mod udp {
        include!("../src/net/udp.rs");
    }
}
