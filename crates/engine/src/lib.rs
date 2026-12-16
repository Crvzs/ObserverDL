//! ObserverDL transfer engine (HTTP segmented downloads, Mega protocol, proxy pool).

pub mod archive;
pub mod backend;
pub mod http;
pub mod mega;
pub mod netwatch;
pub mod proxy;
#[cfg(any(test, feature = "test-utils"))]
pub mod testserver;
pub mod throttle;
