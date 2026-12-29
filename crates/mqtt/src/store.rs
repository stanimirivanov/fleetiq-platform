use rumqttc::{
    PersistedQoS, PersistedRequest, PersistedRetainForwardRule, PersistedSession, SessionStore,
    SessionStoreError, SessionStoreKey,
};
use std::{
    fs::{self, File},
    io::{self, Read, Write},
    os::unix::fs::PermissionsExt,
    path::PathBuf,
    pin::Pin,
    sync::Arc,
};
use tokio::sync::Mutex;

type Operation<'a, T> = Pin<Box<dyn Future<Output = Result<T, SessionStoreError>> + Send + 'a>>;
const MAX: usize = 4096;
const CHECKPOINT: &str = "checkpoint";

// Keep the lock across reconnects and any outstanding fsync after cancellation.
// Serialize disk activity even if a timeout cancels a store future.
#[derive(Clone, Debug)]
pub(super) struct Store {
    directory: Arc<Mutex<File>>,
    path: PathBuf,
    key: SessionStoreKey,
    gateway_uplink: Option<String>,
    outbox: Option<(String, String)>,
}

impl Store {
    #[cfg(feature = "plaintext-bench")]
    pub(super) fn bench_directory() -> io::Result<PathBuf> {
        let directory = PathBuf::from("bench-session");
        if !directory.symlink_metadata()?.is_dir() {
            return Err(io::ErrorKind::NotADirectory.into());
        }
        let checkpoint = directory.join(CHECKPOINT);
        for path in [checkpoint.with_extension("tmp"), checkpoint] {
            match path.symlink_metadata() {
                Ok(meta) if meta.is_file() => {}
                Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                Ok(_) => return Err(io::ErrorKind::InvalidInput.into()),
                Err(error) => return Err(error),
            }
        }
        // A final /. requires directory resolution even if the entry was
        // replaced after the check. Opening a FIFO would stall startup.
        Ok(directory.join("."))
    }

    pub(super) fn open(
        path: &std::path::Path,
        scope: String,
        client: String,
        gateway_uplink: Option<&str>,
    ) -> io::Result<Self> {
        let directory = File::open(path)?;
        let metadata = directory.metadata()?;
        if !metadata.is_dir() || metadata.permissions().mode() & 0o077 != 0 {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        directory.try_lock()?;
        Ok(Self {
            directory: Arc::new(Mutex::new(directory)),
            path: path.join(CHECKPOINT),
            key: SessionStoreKey::new(scope, client),
            gateway_uplink: gateway_uplink.map(str::to_owned),
            outbox: None,
        })
    }

    pub(super) fn outbox(&mut self, input: &str, output: &str) {
        self.outbox = Some((input.to_owned(), output.to_owned()));
    }

    fn can_omit_replay(&self, session: &PersistedSession) -> bool {
        let Some((input, output)) = &self.outbox else {
            return false;
        };
        match session.replay.as_slice() {
            [PersistedRequest::Publish(p)] => {
                p.pkid != 0
                    && p.qos == PersistedQoS::AtLeastOnce
                    && !p.retain
                    && p.properties.is_none()
                    && std::str::from_utf8(&p.topic)
                        .is_ok_and(|topic| crate::canrover::output(output, topic, p.payload.len()))
            }
            [PersistedRequest::Subscribe(sub)] => {
                let inputs = crate::canrover::INPUTS;
                sub.pkid != 0
                    && sub.pkid == session.last_pkid
                    && sub.properties.is_none()
                    && sub.filters.len() == inputs.len()
                    && sub.filters.iter().zip(inputs).all(|(filter, suffix)| {
                        filter.path.strip_prefix(input) == Some(suffix)
                            && filter.qos == PersistedQoS::AtLeastOnce
                            && !filter.nolocal
                            && filter.preserve_retain
                            && filter.retain_forward_rule
                                == PersistedRetainForwardRule::OnNewSubscribe
                    })
            }
            _ => false,
        }
    }

    fn disk<T: Send + 'static>(
        &self,
        key: &SessionStoreKey,
        work: impl FnOnce(&Self, &File) -> Result<T, SessionStoreError> + Send + 'static,
    ) -> Operation<'static, T> {
        let store = self.clone();
        let same = key == &self.key;
        Box::pin(async move {
            if !same {
                return Err("wrong session key".into());
            }
            // Acquire before scheduling the blocking work. A delayed write
            // from a cancelled connection must finish before the next load.
            let directory = Arc::clone(&store.directory).lock_owned().await;
            tokio::task::spawn_blocking(move || work(&store, &directory)).await?
        })
    }
}

impl SessionStore for Store {
    fn load<'a>(&'a self, key: &'a SessionStoreKey) -> Operation<'a, Option<PersistedSession>> {
        self.disk(key, |store, _| {
            let file = match File::open(&store.path) {
                Ok(file) => file,
                Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
                Err(error) => return Err(error.into()),
            };
            let mut bytes = Vec::new();
            file.take(MAX as u64 + 1).read_to_end(&mut bytes)?;
            if bytes.len() > MAX {
                return Err("oversized session".into());
            }
            let raw = bytes
                .strip_prefix(store.key.scope().as_bytes())
                .and_then(|b| b.strip_prefix(&[0]))
                .ok_or("wrong profile")?;
            let mut session = PersistedSession::decode(raw)?;
            // Each gateway connection issues one fresh SUBSCRIBE and waits for its
            // exact grant. Supersede only that same interrupted request.
            if let [PersistedRequest::Subscribe(sub)] = session.replay.as_slice()
                && sub.pkid != 0
                && sub.pkid == session.last_pkid
                && sub.properties.is_none()
                && let [filter] = sub.filters.as_slice()
                && store.gateway_uplink.as_ref() == Some(&filter.path)
                && filter.qos == PersistedQoS::AtLeastOnce
                && !filter.nolocal
                && !filter.preserve_retain
                && filter.retain_forward_rule == PersistedRetainForwardRule::OnEverySubscribe
            {
                session.replay.clear();
            }
            // Automatic retransmission of even a committed receipt bypasses
            // live authorization. Stop for isolated operator reconciliation.
            if !session.replay.is_empty() || !session.incoming_qos2.is_empty() {
                return Err("unresolved protocol exchange".into());
            }
            Ok(Some(session))
        })
    }

    fn save<'a>(
        &'a self,
        key: &'a SessionStoreKey,
        session: &'a PersistedSession,
    ) -> Operation<'a, ()> {
        let encoded = if self.can_omit_replay(session) {
            let mut checkpoint = session.clone();
            checkpoint.replay.clear();
            checkpoint.encode()
        } else {
            session.encode()
        };
        self.disk(key, move |store, directory| {
            let raw = encoded?;
            let scope = store.key.scope().as_bytes();
            if raw.len() + scope.len() + 1 > MAX {
                return Err("oversized session".into());
            }
            let temp = store.path.with_extension("tmp");
            let mut file = File::create(&temp)?;
            file.write_all(scope)?;
            file.write_all(&[0])?;
            file.write_all(&raw)?;
            file.sync_all()?;
            fs::rename(temp, &store.path)?;
            directory.sync_all()?;
            Ok(())
        })
    }

    fn clear<'a>(&'a self, key: &'a SessionStoreKey) -> Operation<'a, ()> {
        self.disk(key, |store, _| {
            // A prior local checkpoint with no broker state means session
            // loss. Preserve evidence and keep the route offline.
            if store.path.try_exists()? {
                return Err("lost broker state".into());
            }
            Ok(())
        })
    }
}
