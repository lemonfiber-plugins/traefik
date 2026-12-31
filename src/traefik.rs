//! Traefik, told the routing table it serves through the dynamic configuration its file
//! provider watches, which it takes up without a restart, and the ports it answers a route
//! on by no name through its starting configuration, which it takes up when it starts.
//!
//! Configurations that are lemonfiber's own but not the ones of the table last written, as a
//! write cut off or a plugin removed and installed again leaves them, answer no route, so
//! the core applies the table again. One changed by hand is refused and never written over.

pub mod config;
pub mod written;

use std::path::{Path, PathBuf};

use async_trait::async_trait;
use lemonfiber_adapter_kit::endpoint::Endpoint;
use lemonfiber_adapter_kit::guarding::{own, sentence, Part};
use lemonfiber_adapter_kit::shared::{Shared, SharedName, Unshared, LARGEST};
use lemonfiber_ports::http::{Method, Request};
use lemonfiber_ports::service::{Applied, Failure, Proxying, Routing, Tls};
use serde_json::Value;

use self::config::{Refused, DYNAMIC, STARTING, TABLE};
use self::written::Record;

/// What a failure names Traefik as.
pub const SERVICE: &str = "Traefik";

/// Where Traefik says it serves, which its health check asks.
pub const HEALTH: &str = "/ping";

/// The dynamic configuration the plugin ships.
pub const SHIPPED: &[u8] = include_bytes!("../config/traefik/dynamic.toml");

/// The starting configuration the plugin ships.
pub const SHIPPED_STARTING: &[u8] = include_bytes!("../config/traefik/traefik.toml");

/// What a refusal of a dynamic configuration changed by hand says: which file, and how to
/// go on. The names are those the operator sees, beneath lemonfiber's stack directory.
pub const CHANGED: &str = "config/traefik/dynamic.toml was changed by something other than \
    lemonfiber. To keep your change, leave it; lemonfiber then changes no routes. To let \
    lemonfiber write it again, delete routing.json beside it and run `lemonfiber seed`.";

/// What a refusal of a starting configuration whose `lan` entry points were changed by hand
/// says.
pub const CHANGED_POINTS: &str = "the lan- entry points in config/traefik/traefik.toml were \
    changed by something other than lemonfiber. To keep your change, leave it; lemonfiber \
    then changes no routes. To let lemonfiber write them again, delete routing.json beside \
    it and run `lemonfiber seed`.";

/// What stands above the starting configuration, whichever routes it is written for.
pub const LOGGED: &str = "\
# With an access log, or its log at level DEBUG, Traefik writes the links of invitations in it.
# Whoever reads such a log can use an invitation before the person it is for.
";

const MODE: u32 = 0o644;

/// What a refusal of a record that was changed, or that this adapter did not write, says.
pub const UNREAD: &str = "config/traefik/routing.json is not as lemonfiber writes it, so \
    lemonfiber changes no routes. To go on, delete it and run `lemonfiber seed`: lemonfiber \
    then writes it and dynamic.toml again.";

/// One Traefik, told what to serve through its configuration directory.
pub struct Traefik {
    directory: PathBuf,
    serving: Endpoint,
}

impl Traefik {
    /// The Traefik whose configuration directory is shared at `directory`, serving HTTP at
    /// `serving`.
    #[must_use]
    pub fn at(directory: &Path, serving: Endpoint) -> Self {
        Self {
            directory: directory.to_path_buf(),
            serving,
        }
    }

    /// Whether Traefik's configuration directory is there to write and Traefik answers its ping
    /// with a success.
    pub async fn answers(&self) -> bool {
        let held = tokio::fs::metadata(&self.directory)
            .await
            .is_ok_and(|held| held.is_dir());
        held && self
            .serving
            .send(&asked(&self.serving))
            .await
            .is_ok_and(|answer| answer.is_success())
    }

    async fn read(&self, file: &'static str) -> Result<Option<Vec<u8>>, Failure> {
        Shared::at(&self.directory)
            .read(&SharedName::new(file).map_err(|why| unshared(file, &why))?)
            .await
            .map_err(|why| unshared(file, &why))
    }

    async fn put(&self, file: &'static str, contents: Vec<u8>) -> Result<(), Failure> {
        Shared::at(&self.directory)
            .write(
                &SharedName::new(file).map_err(|why| unshared(file, &why))?,
                contents,
                MODE,
            )
            .await
            .map_err(|why| unshared(file, &why))
    }

    /// How far the table last written stands in Traefik's configuration directory.
    async fn standing(&self) -> Result<Standing, Failure> {
        let Some(bytes) = self.read(TABLE).await? else {
            return Ok(Standing::Unwritten);
        };
        let record = Record::read(&bytes).ok_or_else(|| refused(own(UNREAD)))?;
        let held = self.read(DYNAMIC).await?;
        let wrote = held.as_ref().is_some_and(|held| record.wrote(held));
        let ours = held
            .as_ref()
            .is_none_or(|held| wrote || record.replaces(held) || held == SHIPPED);
        if !ours {
            return Err(refused(own(CHANGED)));
        }
        let started = self.points(&record).await?;
        let table = record.table().clone();
        let current = started && wrote && rendered(&table).ok() == held;
        Ok(if current {
            Standing::Written(table)
        } else {
            Standing::Unfinished(table)
        })
    }

    /// Whether the starting configuration answers the ports of the table `record` holds, where
    /// its `lan` entry points are lemonfiber's own.
    ///
    /// # Errors
    ///
    /// Where they were changed by hand.
    async fn points(&self, record: &Record) -> Result<bool, Failure> {
        let Some(bytes) = self.read(STARTING).await? else {
            return Ok(record
                .table()
                .routes
                .iter()
                .all(|route| route.lan.is_none()));
        };
        let starting = parsed(&bytes)?;
        let answers =
            config::started(&starting, record.table()).is_ok_and(|started| started == starting);
        if answers || bytes == SHIPPED_STARTING || record.pointed(&config::lan_points(&starting)) {
            Ok(answers)
        } else {
            Err(refused(own(CHANGED_POINTS)))
        }
    }

    /// The starting configuration there, or none where there is none.
    async fn starting(&self) -> Result<Option<Value>, Failure> {
        self.read(STARTING)
            .await?
            .map(|bytes| parsed(&bytes))
            .transpose()
    }

    /// The dynamic configuration a write replaces, or none where there is no plain file
    /// there.
    async fn replaced(&self) -> Result<Option<Vec<u8>>, Failure> {
        match self.read(DYNAMIC).await {
            Err(Failure::Refused { .. }) => Ok(None),
            read => read,
        }
    }
}

/// How far a table stands in Traefik's configuration directory.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Standing {
    /// None was written.
    Unwritten,
    /// This one, whole.
    Written(Routing),
    /// This one was written last, and the configurations there are lemonfiber's own but not
    /// the ones of it.
    Unfinished(Routing),
}

/// The table answering no name, its certificates held as `tls` says.
fn unrouted(tls: Tls) -> Routing {
    Routing {
        tls,
        routes: Vec::new(),
    }
}

/// The starting configuration `bytes` are.
fn parsed(bytes: &[u8]) -> Result<Value, Failure> {
    std::str::from_utf8(bytes)
        .ok()
        .and_then(|text| toml::from_str(text).ok())
        .ok_or_else(|| refused(own("its starting configuration could not be read")))
}

/// The starting configuration answering `table`'s ports, where it is not `starting` already:
/// nothing where there is none and the table answers no route on a port.
fn started(starting: Option<&Value>, table: &Routing) -> Result<Option<Value>, Failure> {
    let Some(starting) = starting else {
        return if table.routes.iter().any(|route| route.lan.is_some()) {
            Err(refused(own("its starting configuration is not there")))
        } else {
            Ok(None)
        };
    };
    let started = config::started(starting, table).map_err(|why| refused(said(&why)))?;
    Ok((&started != starting).then_some(started))
}

/// A plain `GET` of its ping, which Traefik answers once it serves.
fn asked(serving: &Endpoint) -> Request {
    Request {
        method: Method::Get,
        url: serving.url(HEALTH),
        headers: Vec::new(),
        body: None,
        pinned: None,
        deadline: None,
    }
}

#[async_trait]
impl Proxying for Traefik {
    async fn apply(&self, table: &Routing) -> Result<Applied, Failure> {
        let configuration = rendered(table)?;
        let starting = self.starting().await?;
        let started = started(starting.as_ref(), table)?;
        self.standing().await?;
        let replaced = self.replaced().await?;
        let points = config::lan_points(&starting.unwrap_or_default());
        let record = Record::of(table.clone(), &configuration, replaced.as_deref(), &points);
        self.put(TABLE, serde_json::to_vec(&record).unwrap_or_default())
            .await?;
        self.put(DYNAMIC, configuration).await?;
        let applied = match started {
            Some(started) => {
                let started = [LOGGED.as_bytes(), &serialized(&started)].concat();
                self.put(STARTING, started).await?;
                Applied::OnRestart
            }
            None => Applied::Now,
        };
        if &self.routing().await? == table {
            Ok(applied)
        } else {
            Err(refused(own("the table written reads back as another")))
        }
    }

    async fn routing(&self) -> Result<Routing, Failure> {
        Ok(match self.standing().await? {
            Standing::Unwritten => unrouted(Tls::Automatic),
            Standing::Written(table) => table,
            Standing::Unfinished(table) => unrouted(table.tls),
        })
    }

    async fn reload(&self) -> Result<Applied, Failure> {
        match self.standing().await? {
            Standing::Unwritten => Ok(Applied::Now),
            Standing::Written(table) | Standing::Unfinished(table) => self.apply(&table).await,
        }
    }
}

/// The dynamic configuration Traefik serves `table` from, as it is written.
fn rendered(table: &Routing) -> Result<Vec<u8>, Failure> {
    config::rendered(table)
        .map(|configuration| serialized(&configuration))
        .map_err(|why| refused(said(&why)))
}

fn serialized(configuration: &Value) -> Vec<u8> {
    toml::to_string(configuration)
        .unwrap_or_default()
        .into_bytes()
}

/// What a refusal of the table says.
fn said(why: &Refused) -> String {
    match why {
        Refused::Outside => sentence(&[Part::Own(
            "its certificate or key is named as no plain file beneath the proxy's \
             configuration directory",
        )]),
        Refused::Unnamed(name) => {
            sentence(&[Part::Asked(name), Part::Own(" is not a plain DNS name")])
        }
        Refused::Twice(name) => {
            sentence(&[Part::Asked(name), Part::Own(" is the name of two routes")])
        }
        Refused::Unhosted(host) => sentence(&[
            Part::Asked(host),
            Part::Own(" is not a DNS name or an IPv4 address"),
        ]),
        Refused::Unported(port) => sentence(&[
            Part::Number(u64::from(*port)),
            Part::Own(" is not a port a service answers on"),
        ]),
        Refused::Shared(port) => sentence(&[
            Part::Number(u64::from(*port)),
            Part::Own(" is a port two routes, or a route and Traefik's own, answer on"),
        ]),
    }
}

fn refused(detail: String) -> Failure {
    Failure::Refused {
        service: SERVICE.to_owned(),
        detail,
    }
}

/// `file` in Traefik's configuration directory that could not be reached: one that is a link, not
/// plain or too large is refused by its name, so is a directory that is none, and one that is
/// not there to read or write leaves Traefik unavailable.
fn unshared(file: &'static str, why: &Unshared) -> Failure {
    let said: &[Part<'_>] = match why {
        Unshared::Failed(..) => {
            return Failure::Unavailable {
                service: SERVICE.to_owned(),
            }
        }
        Unshared::Large(_) => &[
            Part::Own(file),
            Part::Own(" is larger than "),
            Part::Number(LARGEST),
            Part::Own(" bytes"),
        ],
        Unshared::Linked(name) if name.starts_with(file) => {
            &[Part::Own(file), Part::Own(" is a link or not a plain file")]
        }
        Unshared::Linked(_) | Unshared::Named(_) => &[Part::Own(
            "its configuration directory is a link or not a directory",
        )],
    };
    refused(sentence(said))
}

#[cfg(test)]
pub(crate) mod tests;
