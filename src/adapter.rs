//! What this adapter says it is, and the kit that serves its contract.

use std::sync::Arc;

use lemonfiber_adapter_kit::{Kit, Readiness};
use lemonfiber_contract::adapter::{About, Release, Statement};
use lemonfiber_contract::capabilities::proxy;
use lemonfiber_contract::Spoken;

use crate::traefik::Traefik;

/// Where Traefik's configuration directory is shared, in the adapter's container.
pub const ADDRESS: &str = "/traefik";

/// Where Traefik answers HTTP, by its service id and the port it listens on.
pub const SERVING: &str = "http://traefik:8080";

/// The upstream this adapter fronts, as its project names itself.
pub const UPSTREAM: &str = "Traefik";

include!(concat!(env!("OUT_DIR"), "/fronted.rs"));

/// The minor of `proxy.front` this adapter knows every operation and field up to.
const PROXY_FRONT_MINOR: u32 = 0;

/// Each contract this adapter speaks, offering every operation of it.
const SPEAKS: &[Spoken] = &[proxy::front::speaking(PROXY_FRONT_MINOR)];

/// What this adapter states of itself: what it speaks and offers, and the release it supports.
fn statement() -> Statement {
    Statement {
        speaks: SPEAKS,
        upstream: UPSTREAM,
        releases: vec![Release {
            version: RELEASE.to_owned(),
            digest: DIGEST.to_owned(),
        }],
    }
}

/// What this adapter says it is.
#[must_use]
pub fn about() -> About {
    statement().about()
}

/// The contract, served from `traefik` under `key`, ready while Traefik's configuration
/// directory is there to write and Traefik answers.
#[must_use]
pub fn kit(key: String, traefik: Arc<Traefik>) -> Kit {
    let asked = Arc::clone(&traefik);
    let ready: Readiness = Arc::new(move || {
        let asked = Arc::clone(&asked);
        Box::pin(async move { asked.answers().await })
    });
    Kit::new(key, statement())
        .ready_when(ready)
        .serving(proxy::front::served(traefik))
}

#[cfg(test)]
mod tests;
