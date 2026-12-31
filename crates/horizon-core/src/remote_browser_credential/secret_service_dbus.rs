//! Linux Secret Service D-Bus helpers for locked-collection identification,
//! single-connection `Unlock` + `Prompt`, and `NameOwnerChanged` monitoring on
//! `org.freedesktop.secrets`.
//!
//! Secret Service binds every `org.freedesktop.Secret.Prompt` object to the
//! D-Bus connection that called `Service.Unlock`. Calling `Unlock` and
//! `Prompt` on separate connections fails with `UnknownObject`, so both calls,
//! the `Completed` signal subscription, and any timeout `Dismiss` share one
//! [`zbus::Connection`].

#[cfg(target_os = "linux")]
use std::collections::HashMap;
#[cfg(target_os = "linux")]
use std::os::unix::net::UnixStream;
#[cfg(target_os = "linux")]
use std::sync::Arc;
#[cfg(target_os = "linux")]
use std::sync::mpsc::Sender;
#[cfg(target_os = "linux")]
use std::time::Duration;

#[cfg(target_os = "linux")]
use super::{KEYRING_SERVICE, RemoteCredentialError, UnlockOutcome};
#[cfg(target_os = "linux")]
use crate::background_work::{BackgroundWork, WorkSource};

#[cfg(target_os = "linux")]
pub(crate) const SECRET_SERVICE_BUS_NAME: &str = "org.freedesktop.secrets";
#[cfg(target_os = "linux")]
const SECRET_SERVICE_PATH: &str = "/org/freedesktop/secrets";
#[cfg(target_os = "linux")]
const SECRET_SERVICE_INTERFACE: &str = "org.freedesktop.Secret.Service";
#[cfg(target_os = "linux")]
const SECRET_COLLECTION_INTERFACE: &str = "org.freedesktop.Secret.Collection";
#[cfg(target_os = "linux")]
const SECRET_PROMPT_INTERFACE: &str = "org.freedesktop.Secret.Prompt";
#[cfg(target_os = "linux")]
const DISMISS_TIMEOUT: Duration = Duration::from_secs(2);

#[cfg(any(target_os = "linux", test))]
const COLLECTION_PREFIX: &str = "/org/freedesktop/secrets/collection/";
#[cfg(any(target_os = "linux", test))]
const ALIAS_PREFIX: &str = "/org/freedesktop/secrets/aliases/";
#[cfg(any(target_os = "linux", test))]
const MAX_COLLECTION_NAME_LEN: usize = 64;

/// Notification from the `org.freedesktop.secrets` bus-owner watcher.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct ServiceOwnerChange {
    /// Whether `org.freedesktop.secrets` currently has a bus owner.
    pub(crate) has_owner: bool,
}

/// Extracts a safe, bounded collection identifier from a Secret Service
/// collection or item D-Bus object path (for example `login` from
/// `/org/freedesktop/secrets/collection/login` or `.../login/42`).
#[cfg(any(target_os = "linux", test))]
#[must_use]
pub(crate) fn collection_name_from_path(path: &str) -> Option<String> {
    let rest = path
        .strip_prefix(COLLECTION_PREFIX)
        .or_else(|| path.strip_prefix(ALIAS_PREFIX))?;
    let segment = rest.split('/').next()?;
    sanitize_collection_name(segment)
}

/// Extracts the parent collection object path from a Secret Service item path
/// (for example `/org/freedesktop/secrets/collection/login` from
/// `/org/freedesktop/secrets/collection/login/42`).
#[cfg(any(target_os = "linux", test))]
#[must_use]
pub(crate) fn parent_collection_path(item_path: &str) -> Option<String> {
    let rest = item_path.strip_prefix(COLLECTION_PREFIX)?;
    let segment = rest.split('/').next()?;
    let safe = sanitize_collection_name(segment)?;
    Some(format!("{COLLECTION_PREFIX}{safe}"))
}

#[cfg(any(target_os = "linux", test))]
fn sanitize_collection_name(raw: &str) -> Option<String> {
    if raw.is_empty() || raw.len() > MAX_COLLECTION_NAME_LEN {
        return None;
    }
    if raw
        .bytes()
        .all(|byte| byte.is_ascii_graphic() && byte != b'/' && byte != b'`')
    {
        Some(raw.to_string())
    } else {
        None
    }
}

#[cfg(target_os = "linux")]
pub(crate) fn locked_collection() -> Option<String> {
    async_io::block_on(locked_collection_async())
}

#[cfg(target_os = "linux")]
pub(crate) fn unlock_locked_collections(timeout: Duration) -> UnlockOutcome {
    async_io::block_on(unlock_locked_collections_async(timeout))
}

/// Starts the session-bus `NameOwnerChanged` watcher for `org.freedesktop.secrets`.
/// Dropping the returned [`UnixStream`] stops the watcher immediately so tests
/// and replaced workbenches never leak background threads or D-Bus sockets.
#[cfg(target_os = "linux")]
pub(crate) fn spawn_owner_watcher(
    work: &BackgroundWork,
    events: Sender<ServiceOwnerChange>,
    wake: Option<Arc<dyn Fn() + Send + Sync>>,
) -> Option<UnixStream> {
    let (stop_tx, stop_rx) = UnixStream::pair().ok()?;
    work.spawn_service(
        WorkSource::RemoteBrowserCredentials,
        "secret-service-watch",
        move || {
            async_io::block_on(watch_service_owner_async(events, wake, stop_rx));
        },
    )
    .ok()?;
    Some(stop_tx)
}

#[cfg(target_os = "linux")]
async fn locked_collection_async() -> Option<String> {
    let conn = zbus::Connection::session().await.ok()?;
    locked_collection_on(&conn).await
}

#[cfg(target_os = "linux")]
async fn service_has_owner(conn: &zbus::Connection) -> bool {
    let Ok(dbus) = zbus::fdo::DBusProxy::new(conn).await else {
        return false;
    };
    let Ok(name) = zbus::names::BusName::try_from(SECRET_SERVICE_BUS_NAME) else {
        return false;
    };
    dbus.name_has_owner(name).await.unwrap_or(false)
}

#[cfg(target_os = "linux")]
async fn locked_collection_on(conn: &zbus::Connection) -> Option<String> {
    if !service_has_owner(conn).await {
        return None;
    }
    let service = service_proxy(conn).await.ok()?;
    // Prefer the collection holding a locked remote-browser item if one exists.
    let attrs = HashMap::from([("service", KEYRING_SERVICE)]);
    if let Ok((_unlocked, locked)) = service
        .call::<_, _, (
            Vec<zbus::zvariant::OwnedObjectPath>,
            Vec<zbus::zvariant::OwnedObjectPath>,
        )>("SearchItems", &(attrs,))
        .await
    {
        for item_path in locked {
            if let Some(name) = collection_name_from_path(item_path.as_str()) {
                return Some(name);
            }
        }
    }
    let default_path = default_collection_path(&service).await?;
    if collection_is_locked(conn, &default_path).await.unwrap_or(false) {
        return collection_name_from_path(default_path.as_str());
    }
    None
}

#[cfg(target_os = "linux")]
async fn unlock_locked_collections_async(timeout: Duration) -> UnlockOutcome {
    let conn = match zbus::Connection::session().await {
        Ok(conn) => conn,
        Err(error) => return UnlockOutcome::Unavailable(map_zbus_error(&error)),
    };
    unlock_locked_collections_on(&conn, timeout).await
}

#[cfg(target_os = "linux")]
pub(crate) async fn unlock_locked_collections_on(conn: &zbus::Connection, timeout: Duration) -> UnlockOutcome {
    let service = match service_proxy(conn).await {
        Ok(proxy) => proxy,
        Err(error) => return UnlockOutcome::Unavailable(map_zbus_error(&error)),
    };

    let mut targets: Vec<zbus::zvariant::OwnedObjectPath> = Vec::new();
    let mut default_name: Option<String> = None;

    if let Some(default_path) = default_collection_path(&service).await {
        default_name = collection_name_from_path(default_path.as_str());
        if collection_is_locked(conn, &default_path).await.unwrap_or(false) {
            targets.push(default_path);
        }
    }

    let attrs = HashMap::from([("service", KEYRING_SERVICE)]);
    if let Ok((_unlocked, locked_items)) = service
        .call::<_, _, (
            Vec<zbus::zvariant::OwnedObjectPath>,
            Vec<zbus::zvariant::OwnedObjectPath>,
        )>("SearchItems", &(attrs,))
        .await
    {
        for item_path in locked_items {
            if let Some(col_path_str) = parent_collection_path(item_path.as_str())
                && let Ok(col_path) = zbus::zvariant::OwnedObjectPath::try_from(col_path_str)
                && !targets.contains(&col_path)
            {
                targets.push(col_path);
            }
        }
    }

    if targets.is_empty() {
        return UnlockOutcome::Unlocked {
            collection: default_name,
            already_unlocked: true,
        };
    }

    let collection_name = targets
        .first()
        .and_then(|path| collection_name_from_path(path.as_str()))
        .or(default_name);

    let borrowed: Vec<zbus::zvariant::ObjectPath<'_>> = targets.iter().map(|path| path.as_ref()).collect();
    let (_unlocked, prompt_path) = match service
        .call::<_, _, (Vec<zbus::zvariant::OwnedObjectPath>, zbus::zvariant::OwnedObjectPath)>("Unlock", &(borrowed,))
        .await
    {
        Ok(reply) => reply,
        Err(error) => return UnlockOutcome::Unavailable(map_zbus_error(&error)),
    };

    if prompt_path.as_str() != "/" {
        match run_prompt_on(conn, &prompt_path, timeout, collection_name.clone()).await {
            PromptResult::Completed => {}
            PromptResult::Outcome(outcome) => return outcome,
        }
    }

    let mut still_locked = false;
    for target in &targets {
        if collection_is_locked(conn, target).await.unwrap_or(true) {
            still_locked = true;
            break;
        }
    }
    if still_locked {
        UnlockOutcome::Dismissed {
            collection: collection_name,
        }
    } else {
        UnlockOutcome::Unlocked {
            collection: collection_name,
            already_unlocked: false,
        }
    }
}

#[cfg(target_os = "linux")]
enum PromptResult {
    Completed,
    Outcome(UnlockOutcome),
}

#[cfg(target_os = "linux")]
enum PromptWait {
    Signal(Option<zbus::Message>),
    TimedOut,
}

#[cfg(target_os = "linux")]
async fn run_prompt_on(
    conn: &zbus::Connection,
    prompt_path: &zbus::zvariant::OwnedObjectPath,
    timeout: Duration,
    collection: Option<String>,
) -> PromptResult {
    use futures_lite::{StreamExt as _, future};

    let prompt = match zbus::proxy::Builder::<zbus::Proxy<'_>>::new(conn)
        .destination(SECRET_SERVICE_BUS_NAME)
        .and_then(|builder| builder.path(prompt_path.clone()))
        .and_then(|builder| builder.interface(SECRET_PROMPT_INTERFACE))
    {
        Ok(builder) => match builder.cache_properties(zbus::proxy::CacheProperties::No).build().await {
            Ok(proxy) => proxy,
            Err(error) => return PromptResult::Outcome(UnlockOutcome::Unavailable(map_zbus_error(&error))),
        },
        Err(error) => return PromptResult::Outcome(UnlockOutcome::Unavailable(map_zbus_error(&error))),
    };

    // Subscribe before invoking `Prompt("")` so a rapid completion signal is never missed.
    let mut completed = match prompt.receive_signal("Completed").await {
        Ok(stream) => stream,
        Err(error) => return PromptResult::Outcome(UnlockOutcome::Unavailable(map_zbus_error(&error))),
    };

    if let Err(error) = prompt.call::<_, _, ()>("Prompt", &("",)).await {
        return PromptResult::Outcome(UnlockOutcome::Unavailable(map_zbus_error(&error)));
    }

    let waited = future::or(async { PromptWait::Signal(completed.next().await) }, async {
        async_io::Timer::after(timeout).await;
        PromptWait::TimedOut
    })
    .await;

    match waited {
        PromptWait::TimedOut => {
            future::or(
                async {
                    let _ = prompt.call::<_, _, ()>("Dismiss", &()).await;
                },
                async {
                    async_io::Timer::after(DISMISS_TIMEOUT).await;
                },
            )
            .await;
            PromptResult::Outcome(UnlockOutcome::TimedOut { collection })
        }
        PromptWait::Signal(None) => {
            PromptResult::Outcome(UnlockOutcome::Unavailable(RemoteCredentialError::StoreUnavailable))
        }
        PromptWait::Signal(Some(message)) => match message.body().deserialize::<(bool, zbus::zvariant::OwnedValue)>() {
            Ok((true, _)) => PromptResult::Outcome(UnlockOutcome::Dismissed { collection }),
            Ok((false, _)) => PromptResult::Completed,
            Err(_) => PromptResult::Outcome(UnlockOutcome::Unavailable(RemoteCredentialError::Platform {
                kind: "secret_service_prompt",
            })),
        },
    }
}

#[cfg(target_os = "linux")]
async fn watch_service_owner_async(
    events: Sender<ServiceOwnerChange>,
    wake: Option<Arc<dyn Fn() + Send + Sync>>,
    stop_rx: UnixStream,
) {
    use futures_lite::{StreamExt as _, future};

    let Ok(stop) = async_io::Async::new(stop_rx) else {
        return;
    };
    let Some(Ok(conn)) = future::or(async { Some(zbus::Connection::session().await) }, async {
        let _ = stop.readable().await;
        None
    })
    .await
    else {
        tracing::debug!("no session D-Bus available for Secret Service owner watcher");
        return;
    };
    let Ok(dbus) = zbus::fdo::DBusProxy::new(&conn).await else {
        tracing::debug!("could not create DBusProxy for Secret Service owner watcher");
        return;
    };
    let Ok(mut stream) = dbus
        .receive_name_owner_changed_with_args(&[(0, SECRET_SERVICE_BUS_NAME)])
        .await
    else {
        tracing::debug!("could not subscribe to NameOwnerChanged for org.freedesktop.secrets");
        return;
    };

    while let Some(signal) = future::or(async { stream.next().await }, async {
        let _ = stop.readable().await;
        None
    })
    .await
    {
        let Ok(args) = signal.args() else {
            continue;
        };
        let has_owner = args.new_owner().as_ref().is_some();
        tracing::info!(has_owner, "Secret Service D-Bus owner changed");
        if events.send(ServiceOwnerChange { has_owner }).is_err() {
            return;
        }
        if let Some(wake) = &wake {
            wake();
        }
    }
}

#[cfg(target_os = "linux")]
async fn service_proxy(conn: &zbus::Connection) -> zbus::Result<zbus::Proxy<'_>> {
    zbus::proxy::Builder::new(conn)
        .destination(SECRET_SERVICE_BUS_NAME)?
        .path(SECRET_SERVICE_PATH)?
        .interface(SECRET_SERVICE_INTERFACE)?
        .cache_properties(zbus::proxy::CacheProperties::No)
        .build()
        .await
}

#[cfg(target_os = "linux")]
async fn default_collection_path(service: &zbus::Proxy<'_>) -> Option<zbus::zvariant::OwnedObjectPath> {
    let path: zbus::zvariant::OwnedObjectPath = service.call("ReadAlias", &("default",)).await.ok()?;
    if path.as_str() == "/" { None } else { Some(path) }
}

#[cfg(target_os = "linux")]
async fn collection_is_locked(conn: &zbus::Connection, path: &zbus::zvariant::OwnedObjectPath) -> zbus::Result<bool> {
    let proxy: zbus::Proxy<'_> = zbus::proxy::Builder::new(conn)
        .destination(SECRET_SERVICE_BUS_NAME)?
        .path(path.clone())?
        .interface(SECRET_COLLECTION_INTERFACE)?
        .cache_properties(zbus::proxy::CacheProperties::No)
        .build()
        .await?;
    proxy.get_property::<bool>("Locked").await
}

#[cfg(target_os = "linux")]
fn map_zbus_error(error: &zbus::Error) -> RemoteCredentialError {
    match error {
        zbus::Error::InterfaceNotFound | zbus::Error::Address(_) => RemoteCredentialError::StoreUnavailable,
        zbus::Error::InputOutput(io_err) if io_err.kind() == std::io::ErrorKind::NotFound => {
            RemoteCredentialError::StoreUnavailable
        }
        zbus::Error::MethodError(name, _, _)
            if name.as_str() == "org.freedesktop.DBus.Error.ServiceUnknown"
                || name.as_str() == "org.freedesktop.DBus.Error.NameHasNoOwner" =>
        {
            RemoteCredentialError::StoreUnavailable
        }
        _ => {
            tracing::warn!("Secret Service D-Bus operation failed");
            RemoteCredentialError::Platform { kind: "secret_service" }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_safe_collection_names_from_secret_service_paths() {
        assert_eq!(
            collection_name_from_path("/org/freedesktop/secrets/collection/login"),
            Some("login".to_string())
        );
        assert_eq!(
            collection_name_from_path("/org/freedesktop/secrets/collection/login/42"),
            Some("login".to_string())
        );
        assert_eq!(
            collection_name_from_path("/org/freedesktop/secrets/aliases/default"),
            Some("default".to_string())
        );
        assert_eq!(
            parent_collection_path("/org/freedesktop/secrets/collection/login/42"),
            Some("/org/freedesktop/secrets/collection/login".to_string())
        );
        assert_eq!(collection_name_from_path("/"), None);
        assert_eq!(collection_name_from_path("/org/freedesktop/secrets/collection/"), None);
        assert_eq!(
            collection_name_from_path("/org/freedesktop/secrets/collection/bad\nname"),
            None
        );
        assert_eq!(
            collection_name_from_path("/org/freedesktop/secrets/collection/has space"),
            None
        );
        assert_eq!(
            collection_name_from_path("/org/freedesktop/secrets/collection/back`tick"),
            None
        );
        assert_eq!(
            collection_name_from_path(&format!("/org/freedesktop/secrets/collection/{}", "a".repeat(65))),
            None
        );
    }
}
