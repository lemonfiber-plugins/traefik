use std::path::{Path, PathBuf};
use std::sync::Arc;

use lemonfiber_adapter_kit::endpoint::Endpoint;
use lemonfiber_ports::http::{Http, Request, Response, Unreachable};
use lemonfiber_ports::service::{Applied, Failure, Proxying, Route, Routing, Tls};

use super::config::{self, DYNAMIC, STARTING, TABLE};
use super::written::Record;
use super::{
    unrouted, Traefik, CHANGED, CHANGED_POINTS, HEALTH, SERVICE, SHIPPED as SHIPPED_DYNAMIC, UNREAD,
};
use crate::adapter::SERVING;

struct Directory(PathBuf);

impl Directory {
    fn new(name: &str) -> Self {
        let path = std::env::temp_dir().join(format!("traefik-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&path);
        let _ = std::fs::create_dir_all(&path);
        Self(path)
    }

    fn file(&self, name: &str) -> String {
        std::fs::read_to_string(self.0.join(name)).unwrap_or_default()
    }
}

impl Drop for Directory {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn table() -> Routing {
    Routing {
        tls: Tls::Automatic,
        routes: vec![Route {
            name: "watch.home.example".to_owned(),
            host: "door".to_owned(),
            port: 8096,
            lan: None,
        }],
    }
}

/// Traefik answering what its health check asks with `status`, or reached by nothing where
/// there is none.
struct Serving(Option<u16>);

#[async_trait::async_trait]
impl Http for Serving {
    async fn send(&self, request: &Request) -> Result<Response, Unreachable> {
        match self.0 {
            Some(status) if request.url == format!("{SERVING}{HEALTH}") => Ok(Response {
                status,
                headers: Vec::new(),
                body: String::new(),
            }),
            _ => Err(Unreachable::once(&request.url, "connection refused")),
        }
    }
}

/// Where Traefik serves HTTP, answering its health check with `status` where there is one.
pub(crate) fn serving(status: Option<u16>) -> Endpoint {
    Endpoint::new(Arc::new(Serving(status)), SERVING, SERVICE)
}

/// The starting configuration the plugin ships.
const SHIPPED: &str = include_str!("../../config/traefik/traefik.toml");

fn answered_on(lan: u16) -> Routing {
    let mut answered = table();
    for route in &mut answered.routes {
        route.lan = Some(lan);
    }
    answered
}

fn starting(directory: &Directory) -> Option<serde_json::Value> {
    toml::from_str(&directory.file(STARTING)).ok()
}

fn traefik(directory: &Path) -> Traefik {
    Traefik::at(directory, serving(Some(200)))
}

#[tokio::test]
async fn it_answers_only_while_its_directory_is_there_and_traefik_answers_with_a_success() {
    let directory = Directory::new("answering");

    assert!(traefik(&directory.0).answers().await);
    assert!(
        !Traefik::at(&directory.0, serving(Some(503)))
            .answers()
            .await
    );
    assert!(!Traefik::at(&directory.0, serving(None)).answers().await);
}

fn configuration(directory: &Directory) -> Option<serde_json::Value> {
    toml::from_str(&directory.file(DYNAMIC)).ok()
}

#[tokio::test]
async fn a_table_applied_is_written_as_traefiks_dynamic_configuration_in_force_at_once() {
    let directory = Directory::new("applied");
    let traefik = traefik(&directory.0);

    assert!(matches!(traefik.apply(&table()).await, Ok(Applied::Now)));

    assert_eq!(configuration(&directory), config::rendered(&table()).ok());
    assert_eq!(traefik.routing().await.ok(), Some(table()));
    assert!(!directory.file(TABLE).is_empty());
}

#[tokio::test]
async fn nothing_written_yet_reads_as_no_route() {
    let directory = Directory::new("unwritten");
    let _ = std::fs::write(
        directory.0.join(DYNAMIC),
        "[http.routers.theirs]\nrule = \"PathPrefix(`/`)\"\n",
    );

    assert_eq!(
        traefik(&directory.0).routing().await.ok(),
        Some(Routing {
            tls: Tls::Automatic,
            routes: Vec::new(),
        })
    );
}

#[tokio::test]
async fn a_reload_writes_the_same_configuration_again() {
    let directory = Directory::new("reloaded");
    let traefik = traefik(&directory.0);
    assert!(traefik.apply(&table()).await.is_ok());
    let before = directory.file(DYNAMIC);

    assert!(matches!(traefik.reload().await, Ok(Applied::Now)));

    assert_eq!(directory.file(DYNAMIC), before);
}

#[tokio::test]
async fn a_reload_with_no_table_written_writes_nothing() {
    let directory = Directory::new("reloaded-unwritten");

    assert!(matches!(
        traefik(&directory.0).reload().await,
        Ok(Applied::Now)
    ));

    assert!(directory.file(DYNAMIC).is_empty());
}

#[tokio::test]
async fn a_route_carrying_a_directive_is_refused_before_anything_is_written() {
    let directory = Directory::new("unnamed");
    let traefik = traefik(&directory.0);
    let mut unnamed = table();
    unnamed.routes = vec![Route {
        name: "a`) || PathPrefix(`/".to_owned(),
        host: "door".to_owned(),
        port: 8096,
        lan: None,
    }];

    assert!(matches!(
        traefik.apply(&unnamed).await,
        Err(Failure::Refused { .. })
    ));
    assert!(directory.file(DYNAMIC).is_empty());
    assert!(directory.file(TABLE).is_empty());
}

#[tokio::test]
async fn a_directory_that_is_not_there_is_unavailable() {
    let traefik = traefik(Path::new("/nonexistent/traefik-configuration"));

    assert!(!traefik.answers().await);
    assert!(matches!(
        traefik.apply(&table()).await,
        Err(Failure::Unavailable { .. })
    ));
}

#[tokio::test]
async fn a_table_that_cannot_be_read_is_refused() {
    let directory = Directory::new("unreadable");
    let _ = std::fs::write(directory.0.join(TABLE), "not json");

    assert!(matches!(
        traefik(&directory.0).routing().await,
        Err(Failure::Refused { .. })
    ));
}

#[tokio::test]
async fn a_link_planted_at_the_configuration_is_replaced_and_never_written_through() {
    let directory = Directory::new("linked-configuration");
    let outside = Directory::new("linked-configuration-outside");
    let _ = std::fs::write(outside.0.join(DYNAMIC), "theirs");
    let _ = std::os::unix::fs::symlink(outside.0.join(DYNAMIC), directory.0.join(DYNAMIC));

    assert!(traefik(&directory.0).apply(&table()).await.is_ok());

    assert_eq!(outside.file(DYNAMIC), "theirs");
    let held = std::fs::symlink_metadata(directory.0.join(DYNAMIC));
    assert!(held.is_ok_and(|held| held.file_type().is_file()));
}

#[tokio::test]
async fn a_table_that_is_a_link_or_not_a_plain_file_is_refused_naming_it() {
    let directory = Directory::new("linked-table");
    let outside = Directory::new("linked-table-outside");
    let _ = std::fs::write(outside.0.join(TABLE), "{}");
    let _ = std::os::unix::fs::symlink(outside.0.join(TABLE), directory.0.join(TABLE));
    let unplain = Directory::new("unplain-table");
    let _ = std::fs::create_dir_all(unplain.0.join(TABLE));

    for at in [&directory, &unplain] {
        let refused = traefik(&at.0).routing().await;
        assert!(
            matches!(&refused, Err(Failure::Refused { detail, .. }) if detail.contains(TABLE)),
            "{refused:?}"
        );
    }
}

#[tokio::test]
async fn a_table_too_large_and_a_directory_that_is_none_are_refused_saying_so() {
    let large = Directory::new("large-table");
    let written = std::fs::File::create(large.0.join(TABLE))
        .and_then(|file| file.set_len(lemonfiber_adapter_kit::shared::LARGEST + 1));
    assert!(written.is_ok());
    let none = Directory::new("no-directory");
    let _ = std::fs::write(none.0.join("file"), "");

    for (at, said) in [
        (large.0.clone(), "routing.json is larger than 4194304 bytes"),
        (
            none.0.join("file"),
            "its configuration directory is a link or not a directory",
        ),
    ] {
        let refused = traefik(&at).routing().await;
        assert!(
            matches!(&refused, Err(Failure::Refused { detail, .. }) if detail == said),
            "{refused:?}"
        );
    }
}

#[tokio::test]
async fn every_refusal_of_a_table_says_what_it_refused() {
    let directory = Directory::new("refusals");
    let traefik = traefik(&directory.0);
    let route = |name: &str, host: &str, port: u16| Route {
        name: name.to_owned(),
        host: host.to_owned(),
        port,
        lan: None,
    };
    let mut twice = table();
    twice.routes.push(route("WATCH.home.example", "door", 8097));
    let mut unhosted = table();
    unhosted.routes = vec![route("watch.home.example", "door\n", 8096)];
    let mut unported = table();
    unported.routes = vec![route("watch.home.example", "door", 0)];
    let mut outside = table();
    outside.tls = Tls::Files {
        certificate: "../../etc/shadow".to_owned(),
        key: "key.pem".to_owned(),
    };
    let _ = std::fs::write(directory.0.join(STARTING), SHIPPED);
    let shared = answered_on(8443);
    let unstarted = answered_on(5055);
    let unstarted_directory = Directory::new("refusals-unstarted");

    let refused = Traefik::at(&unstarted_directory.0, serving(Some(200)))
        .apply(&unstarted)
        .await;
    assert!(
        matches!(&refused, Err(Failure::Refused { detail, .. }) if detail.contains("starting configuration is not there")),
        "{refused:?}"
    );
    for (asked, said) in [
        (
            shared,
            "a port two routes, or a route and Traefik's own, answer on",
        ),
        (twice, "the name of two routes"),
        (unhosted, "not a DNS name or an IPv4 address"),
        (unported, "not a port a service answers on"),
        (outside, "no plain file beneath"),
    ] {
        let refused = traefik.apply(&asked).await;
        assert!(
            matches!(&refused, Err(Failure::Refused { detail, .. })
                if detail.contains(said) && !detail.contains("shadow")),
            "{refused:?}"
        );
    }
    assert!(directory.file(DYNAMIC).is_empty());
}

#[tokio::test]
async fn a_route_answered_on_a_port_adds_its_entry_point_to_the_starting_configuration_in_force_once_traefik_starts(
) {
    let directory = Directory::new("lan");
    let _ = std::fs::write(directory.0.join(STARTING), SHIPPED);
    let traefik = traefik(&directory.0);
    let shipped: serde_json::Value = toml::from_str(SHIPPED).unwrap_or_default();

    assert!(matches!(
        traefik.apply(&answered_on(5055)).await,
        Ok(Applied::OnRestart)
    ));

    assert_eq!(
        starting(&directory),
        config::started(&shipped, &answered_on(5055)).ok()
    );
    assert_eq!(traefik.routing().await.ok(), Some(answered_on(5055)));
    assert!(matches!(
        traefik.apply(&answered_on(5055)).await,
        Ok(Applied::Now)
    ));
    assert!(matches!(traefik.reload().await, Ok(Applied::Now)));
    assert!(matches!(
        traefik.apply(&table()).await,
        Ok(Applied::OnRestart)
    ));
    assert_eq!(starting(&directory), Some(shipped));
}

#[tokio::test]
async fn a_starting_configuration_that_is_not_toml_is_refused() {
    let directory = Directory::new("lan-unreadable");
    let _ = std::fs::write(directory.0.join(STARTING), "[entryPoints");

    assert!(matches!(
        traefik(&directory.0).apply(&answered_on(5055)).await,
        Err(Failure::Refused { detail, .. }) if detail.contains("starting configuration could not be read")
    ));
}

/// Another table than [`answered_on`] one port, as a service added leaves it, on another.
fn grown() -> Routing {
    let mut grown = answered_on(5056);
    grown.tls = Tls::Files {
        certificate: "home.pem".to_owned(),
        key: "home.key".to_owned(),
    };
    grown.routes.push(Route {
        name: "listen.home.example".to_owned(),
        host: "records".to_owned(),
        port: 4533,
        lan: None,
    });
    grown
}

/// The record, the dynamic configuration and the starting one in a directory, each none
/// where it is not there.
type Files = [Option<String>; 3];

const NAMES: [&str; 3] = [TABLE, DYNAMIC, STARTING];

fn files(directory: &Directory) -> Files {
    NAMES.map(|name| std::fs::read_to_string(directory.0.join(name)).ok())
}

fn put(directory: &Directory, files: &Files) {
    for (name, held) in NAMES.iter().zip(files) {
        let at = directory.0.join(name);
        let _ = match held {
            Some(held) => std::fs::write(at, held),
            None => std::fs::remove_file(at),
        };
    }
}

fn shipped() -> [Option<String>; 2] {
    [
        std::str::from_utf8(SHIPPED_DYNAMIC).ok().map(str::to_owned),
        Some(SHIPPED.to_owned()),
    ]
}

/// Every state lemonfiber itself leaves the files in with [`grown`] written last, and what
/// each answers: the write of it over a table on another port cut off before the first
/// file, after the first, after the second and after the third, the plugin removed and
/// installed again, and either configuration shipped or gone alone.
async fn own_states(directory: &Directory) -> Vec<(Files, Routing)> {
    let [dynamic, starting] = shipped();
    put(directory, &[None, dynamic.clone(), starting.clone()]);
    let traefik = traefik(&directory.0);
    assert!(traefik.apply(&answered_on(5055)).await.is_ok());
    let old = files(directory);
    assert!(traefik.apply(&grown()).await.is_ok());
    let new = files(directory);
    let unfinished = unrouted(grown().tls);
    let [record, written, started] = new.clone();
    let [_, old_dynamic, old_starting] = old.clone();
    vec![
        (old, answered_on(5055)),
        (
            [record.clone(), old_dynamic, old_starting.clone()],
            unfinished.clone(),
        ),
        (
            [record.clone(), written.clone(), old_starting],
            unfinished.clone(),
        ),
        (new, grown()),
        (
            [record.clone(), dynamic.clone(), starting.clone()],
            unfinished.clone(),
        ),
        ([record.clone(), written, starting], unfinished.clone()),
        (
            [record.clone(), dynamic, started.clone()],
            unfinished.clone(),
        ),
        ([record, None, started], unfinished),
    ]
}

fn refused_as<T>(answered: &Result<T, Failure>, said: &str) -> bool {
    matches!(answered, Err(Failure::Refused { detail, .. }) if detail == said)
}

#[tokio::test]
async fn every_state_lemonfiber_leaves_the_files_in_takes_the_next_table_whole() {
    let directory = Directory::new("own-states");
    let traefik = traefik(&directory.0);

    for (left, answers) in own_states(&directory).await {
        for next in [
            table(),
            answered_on(5055),
            grown(),
            unrouted(Tls::Automatic),
        ] {
            put(&directory, &left);
            let _ = std::fs::write(directory.0.join(format!(".{TABLE}.writing")), "{\"table\":");
            assert_eq!(traefik.routing().await.ok().as_ref(), Some(&answers));
            let ports = config::started(&starting(&directory).unwrap_or_default(), &next).ok();
            let restarts = ports != starting(&directory);
            assert_eq!(
                traefik.apply(&next).await.ok(),
                Some(if restarts {
                    Applied::OnRestart
                } else {
                    Applied::Now
                })
            );
            assert_eq!(traefik.routing().await.ok(), Some(next));
            assert_eq!(starting(&directory), ports);
        }
    }
}

#[tokio::test]
async fn a_reload_finishes_the_table_written_last() {
    let directory = Directory::new("reload-finishes");
    let traefik = traefik(&directory.0);

    for (left, _) in own_states(&directory).await.into_iter().skip(1) {
        put(&directory, &left);
        assert!(traefik.reload().await.is_ok());
        assert_eq!(traefik.routing().await.ok(), Some(grown()));
    }
}

#[tokio::test]
async fn a_write_cut_off_over_one_cut_off_is_finished_by_the_next() {
    let directory = Directory::new("cut-off-twice");
    let traefik = traefik(&directory.0);
    let states = own_states(&directory).await;

    for (left, _) in &states {
        for (cut, next) in [(2, answered_on(5057)), (1, answered_on(5058)), (1, table())] {
            put(&directory, left);
            let mut held = files(&directory);
            assert!(traefik.apply(&next).await.is_ok());
            for (at, one) in files(&directory).into_iter().enumerate().take(cut) {
                if let Some(slot) = held.get_mut(at) {
                    *slot = one;
                }
            }
            put(&directory, &held);
            assert!(traefik.routing().await.is_ok());
            assert!(traefik.apply(&grown()).await.is_ok());
            assert_eq!(traefik.routing().await.ok(), Some(grown()));
        }
    }
}

#[tokio::test]
async fn a_file_changed_by_hand_is_refused_in_every_state_and_the_way_on_works() {
    let directory = Directory::new("states-edited");
    let traefik = traefik(&directory.0);
    let theirs = "[http.routers.theirs]\nrule = \"PathPrefix(`/`)\"\n".to_owned();
    let port = format!("{SHIPPED}\n[entryPoints.lan-6000]\naddress = \":6000\"\n");

    for (left, _) in own_states(&directory).await {
        let [record, dynamic, starting] = left.clone();
        let edited = record.as_ref().map(|held| held.replace("door", "theirs"));
        assert_ne!(edited, record);
        for (changed, said) in [
            ([edited, dynamic.clone(), starting.clone()], UNREAD),
            (
                [Some("{}".to_owned()), dynamic.clone(), starting.clone()],
                UNREAD,
            ),
            (
                [record.clone(), Some(theirs.clone()), starting.clone()],
                CHANGED,
            ),
            (
                [record.clone(), Some("[http".to_owned()), starting],
                CHANGED,
            ),
            ([record, dynamic, Some(port.clone())], CHANGED_POINTS),
        ] {
            put(&directory, &changed);

            assert!(refused_as(&traefik.routing().await, said));
            assert!(refused_as(&traefik.apply(&grown()).await, said));
            assert!(refused_as(&traefik.reload().await, said));
            assert_eq!(files(&directory), changed);

            let [_, dynamic, starting] = changed;
            put(&directory, &[None, dynamic, starting]);
            assert_eq!(traefik.routing().await.ok(), Some(unrouted(Tls::Automatic)));
            assert!(traefik.apply(&grown()).await.is_ok());
            assert_eq!(traefik.routing().await.ok(), Some(grown()));
        }
    }
}

#[tokio::test]
async fn an_entry_point_of_the_operators_own_stays_and_is_no_change_to_refuse() {
    let directory = Directory::new("own-point");
    let traefik = traefik(&directory.0);
    let with_theirs = format!("{SHIPPED}\n[entryPoints.theirs]\naddress = \":7000\"\n");
    let _ = std::fs::write(directory.0.join(STARTING), &with_theirs);

    for next in [answered_on(5055), grown(), table()] {
        assert!(traefik.apply(&next).await.is_ok());
        assert_eq!(traefik.routing().await.ok(), Some(next));
    }
    assert_eq!(
        starting(&directory),
        toml::from_str::<serde_json::Value>(&with_theirs).ok()
    );
}

#[tokio::test]
async fn what_an_adapter_rendering_it_otherwise_wrote_is_written_again() {
    let directory = Directory::new("rendered-otherwise");
    let traefik = traefik(&directory.0);
    let otherwise = "[http]\n";
    let nothing = serde_json::Value::default();
    let record = Record::of(
        table(),
        otherwise.as_bytes(),
        None,
        &config::lan_points(&nothing),
    );
    let record = serde_json::to_string(&record).ok();
    put(&directory, &[record, Some(otherwise.to_owned()), None]);

    assert_eq!(traefik.routing().await.ok(), Some(unrouted(Tls::Automatic)));
    assert!(traefik.apply(&table()).await.is_ok());
    assert_eq!(traefik.routing().await.ok(), Some(table()));
}

#[tokio::test]
async fn a_starting_configuration_gone_answers_no_route_where_the_table_answers_ports() {
    let directory = Directory::new("starting-gone");
    let traefik = traefik(&directory.0);
    let _ = own_states(&directory).await;
    let _ = std::fs::remove_file(directory.0.join(STARTING));

    assert_eq!(traefik.routing().await.ok(), Some(unrouted(grown().tls)));
    assert!(matches!(
        traefik.apply(&grown()).await,
        Err(Failure::Refused { detail, .. }) if detail.contains("starting configuration is not there")
    ));
    assert!(traefik.apply(&table()).await.is_ok());
}
