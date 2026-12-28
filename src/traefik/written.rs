//! What the adapter keeps of what it wrote: the table, a digest of the dynamic
//! configuration written from it, and digests of the dynamic configuration and the `lan`
//! entry points that replaced.
//!
//! The record is written before both configurations, each in one step, so a write cut off
//! between any two leaves what it replaced beside the new table, with the digests of both
//! already on disk. A digest over the record itself tells one changed by hand.

use std::fmt::Write as _;

use lemonfiber_ports::service::Routing;
use ring::digest::{Context, SHA256};
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// What was last written, and what it replaced.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Record {
    table: Routing,
    configuration: String,
    replaced: Option<String>,
    points: String,
    whole: String,
}

impl Record {
    /// `table` being written as `configuration`, in place of what `replaced` holds, where
    /// anything stands there, and of the `lan` entry points `points`.
    #[must_use]
    pub fn of(
        table: Routing,
        configuration: &[u8],
        replaced: Option<&[u8]>,
        points: &Value,
    ) -> Self {
        let mut record = Self {
            table,
            configuration: digest(&[configuration]),
            replaced: replaced.map(|held| digest(&[held])),
            points: pointed(points),
            whole: String::new(),
        };
        record.whole = record.sealed();
        record
    }

    /// The record `bytes` are, or none where they are none or were changed since.
    #[must_use]
    pub fn read(bytes: &[u8]) -> Option<Self> {
        serde_json::from_slice(bytes)
            .ok()
            .filter(|record: &Self| record.whole == record.sealed())
    }

    /// The table written.
    #[must_use]
    pub const fn table(&self) -> &Routing {
        &self.table
    }

    /// Whether `held` is the configuration written.
    #[must_use]
    pub fn wrote(&self, held: &[u8]) -> bool {
        self.configuration == digest(&[held])
    }

    /// Whether `held` is the configuration this write replaces.
    #[must_use]
    pub fn replaces(&self, held: &[u8]) -> bool {
        self.replaced.as_ref() == Some(&digest(&[held]))
    }

    /// Whether `points` are the `lan` entry points this write replaces.
    #[must_use]
    pub fn pointed(&self, points: &Value) -> bool {
        self.points == pointed(points)
    }

    /// The digest over everything it holds.
    fn sealed(&self) -> String {
        digest(&[
            &serde_json::to_vec(&self.table).unwrap_or_default(),
            self.configuration.as_bytes(),
            self.replaced.as_deref().unwrap_or_default().as_bytes(),
            self.points.as_bytes(),
        ])
    }
}

/// The digest of the entry points `points`.
fn pointed(points: &Value) -> String {
    digest(&[points.to_string().as_bytes()])
}

/// The digest of `parts`, each under its length.
fn digest(parts: &[&[u8]]) -> String {
    let mut context = Context::new(&SHA256);
    for part in parts {
        context.update(&part.len().to_be_bytes());
        context.update(part);
    }
    context
        .finish()
        .as_ref()
        .iter()
        .fold(String::new(), |mut hex, byte| {
            let _ = write!(hex, "{byte:02x}");
            hex
        })
}
