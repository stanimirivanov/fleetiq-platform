//! Plaintext loopback only. Synthetic control and opt-in raw custody.
mod raw;
use raw::{Batch, Raw};
#[cfg(test)]
mod tests;

use fleetiq_domain::{AssetId, TenantId};
use fleetiq_ingestion::{
    ProtocolChannelId,
    record_routes::RecordRoute,
    tcp_reset::{Decision, Declaration},
    tcp_session::{Effect, Event, Profile, Reply, Session, Storage},
};
use fleetiq_postgres::PostgresTcpOwner;
use fleetiq_protocol_host::record::ControlReply;
use sqlx::postgres::PgPoolOptions;
use std::{
    io,
    net::SocketAddr,
    num::{NonZeroU32, NonZeroU64},
    sync::Arc,
    time::Duration,
};
use tokio::{
    io::AsyncReadExt,
    net::{TcpListener, TcpStream},
    sync::watch,
    task::JoinSet,
    time::{Instant, timeout, timeout_at},
};

struct Config {
    profile: Profile,
    catalogue: bool,
    database: String,
    bind: SocketAddr,
    tenant: TenantId,
    route: RecordRoute,
    revision: NonZeroU32,
}

impl Config {
    fn read(get: impl Fn(&str) -> Option<String>) -> Result<Self, &'static str> {
        let invalid = "invalid isolated TCP configuration";
        let required = |key| get(key).filter(|s| !s.trim().is_empty()).ok_or(invalid);
        let bind = required("FLEETIQ_BENCH_BIND")?
            .parse::<SocketAddr>()
            .map_err(|_| invalid)?;
        let mode = required("FLEETIQ_BENCH_PROFILE")?;
        let profile = match mode.as_str() {
            "isolated-test" => Profile::Control,
            "isolated-records" | "isolated-catalogue" => Profile::Records,
            "isolated-raw" => Profile::Telemetry,
            _ => return Err(invalid),
        };
        if !bind.ip().is_loopback() || bind.port() == 0 {
            return Err(invalid);
        }
        Ok(Self {
            profile,
            catalogue: mode == "isolated-catalogue",
            database: required("DATABASE_URL")?,
            bind,
            tenant: TenantId::new(required("FLEETIQ_BENCH_TENANT")?).map_err(|_| invalid)?,
            route: RecordRoute {
                device: AssetId::new(required("FLEETIQ_BENCH_DEVICE")?).map_err(|_| invalid)?,
                channel: ProtocolChannelId::new(required("FLEETIQ_BENCH_CHANNEL")?)
                    .map_err(|_| invalid)?,
            },
            revision: required("FLEETIQ_BENCH_REVISION")?
                .parse()
                .map_err(|_| invalid)?,
        })
    }
}

/// Run the synthetic `FleetIQ` TCP control endpoint until SIGINT or SIGTERM.
///
/// # Errors
/// Returns a bounded category for platform, configuration, schema or listener errors.
pub async fn run_bench_tcp() -> Result<(), &'static str> {
    if !cfg!(target_os = "linux") {
        return Err("isolated TCP requires Linux");
    }
    let config = Config::read(|key| std::env::var(key).ok())?;
    let pool = PgPoolOptions::new()
        .max_connections(2)
        .acquire_timeout(Duration::from_secs(3))
        .connect(&config.database)
        .await
        .map_err(|_| "bench database unavailable")?;
    crate::SchemaMode::Check
        .prepare(&pool)
        .await
        .map_err(|_| "bench schema unavailable")?;
    let commissioning = crate::record_commissioning(pool.clone());
    let listener = TcpListener::bind(config.bind)
        .await
        .map_err(|_| "bench bind failed")?;
    let profile = config.profile;
    let scope = Arc::new((commissioning, config, pool.clone()));
    let authorize = move |id: Vec<u8>| {
        let scope = Arc::clone(&scope);
        async move {
            let (commissioning, config, pool) = &*scope;
            let (pin, artifact) = commissioning
                .authorize_reader(&config.tenant, &config.route, &id)
                .await
                .ok()
                .filter(|(pin, _)| pin.revision == config.revision)?;
            let owner = PostgresTcpOwner::claim(pool, &config.tenant, &config.route, &id, &pin)
                .await
                .ok()?;
            let raw =
                matches!(config.profile, Profile::Telemetry | Profile::Records).then(|| Raw {
                    owner: owner.clone(),
                    catalogue: config.catalogue,
                    tenant: config.tenant.clone(),
                    device: config.route.device.clone(),
                    pin,
                    artifact,
                });
            Some(Commissioned { owner, raw })
        }
    };
    let result = listen(
        profile,
        listener,
        authorize,
        crate::runtime::shutdown_signal(),
    )
    .await;
    pool.close().await;
    result.map_err(|_| "bench listener failed")
}

const CONNECTIONS: usize = 8;

async fn listen<A, F, O: Owner>(
    profile: Profile,
    listener: TcpListener,
    authorize: A,
    shutdown: impl Future,
) -> io::Result<()>
where
    A: Fn(Vec<u8>) -> F + Send + Sync + 'static,
    F: Future<Output = Option<O>> + Send,
{
    let authorize = Arc::new(authorize);
    let (stop, _) = watch::channel(());
    let mut tasks = JoinSet::new();
    let mut serial = NonZeroU64::MIN;
    tokio::pin!(shutdown);
    let result = loop {
        tokio::select! {
            biased;
            _ = &mut shutdown => break Ok(()),
            Some(done) = tasks.join_next(), if !tasks.is_empty() => {
                if done.is_err() { break Err(io::Error::other("bench task failed")); }
            }
            accepted = listener.accept(), if tasks.len() < CONNECTIONS => {
                let (socket, _) = match accepted {
                    Ok(pair) => pair,
                    Err(error) => break Err(error),
                };
                let id = serial;
                let Some(next) = serial.checked_add(1) else {
                    break Err(io::Error::other("bench socket limit"));
                };
                serial = next;
                let auth = authorize.clone();
                let mut cancel = stop.subscribe();
                tasks.spawn(async move { connection(profile, socket, id, cancel.changed(), &*auth).await });
            }
        }
    };
    drop(listener);
    drop(stop);
    let drain = async {
        while let Some(done) = tasks.join_next().await {
            done.map_err(|_| io::Error::other("bench task failed"))?;
        }
        Ok::<_, io::Error>(())
    };
    if !matches!(timeout(Duration::from_secs(4), drain).await, Ok(Ok(()))) {
        return Err(io::Error::other("bench cleanup deadline"));
    }
    result
}

trait Owner: Send + Sync + 'static {
    fn raw(&self) -> Option<&Raw> {
        None
    }
    fn generation(&self) -> NonZeroU64;
    fn reset(&self, request: Declaration) -> impl Future<Output = Option<Decision>> + Send;
    fn write(
        &self,
        socket: &TcpStream,
        reset: Option<(Declaration, Decision)>,
        bytes: &[u8],
        deadline: Instant,
    ) -> impl Future<Output = Option<()>> + Send;
    fn release(&self) -> impl Future<Output = ()> + Send;
}

struct Commissioned {
    owner: PostgresTcpOwner,
    raw: Option<Raw>,
}

impl Owner for Commissioned {
    fn raw(&self) -> Option<&Raw> {
        self.raw.as_ref()
    }
    fn generation(&self) -> NonZeroU64 {
        self.owner.generation()
    }

    async fn reset(&self, request: Declaration) -> Option<Decision> {
        self.owner.reset(request).await.ok()
    }

    async fn write(
        &self,
        socket: &TcpStream,
        reset: Option<(Declaration, Decision)>,
        mut bytes: &[u8],
        deadline: Instant,
    ) -> Option<()> {
        while !bytes.is_empty() {
            socket.writable().await.ok()?;
            // Only a nonblocking syscall while locked. Recheck even after a
            // partial write, never redirect the suffix to another socket.
            let guard = match reset {
                Some((request, decision)) => {
                    self.owner.reset_guard(request, decision).await.ok()?
                }
                None => self.owner.guard().await.ok()?,
            };
            if Instant::now() >= deadline {
                return None;
            }
            let sent = socket.try_write(bytes);
            guard.commit().await.ok()?;
            match sent {
                Ok(0) => return None,
                Ok(n) => bytes = bytes.get(n..)?,
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => {}
                Err(_) => return None,
            }
        }
        Some(())
    }

    async fn release(&self) {
        self.owner.release().await.ok();
    }
}

async fn connection<O: Owner, F: Future<Output = Option<O>>>(
    profile: Profile,
    socket: TcpStream,
    id: NonZeroU64,
    cancel: impl Future,
    authorize: &impl Fn(Vec<u8>) -> F,
) {
    let mut owner = None;
    tokio::select! {
        biased;
        _ = cancel => {}
        () = drive(profile,socket,id,&mut owner,authorize) => {}
    }
    if let Some(owner) = owner {
        timeout(Duration::from_secs(3), owner.release()).await.ok();
    }
}

fn active_raw(owner: Option<&impl Owner>, generation: NonZeroU64) -> Option<&Raw> {
    owner
        .filter(|o| o.generation() == generation)
        .and_then(Owner::raw)
}

async fn drive<O: Owner, F: Future<Output = Option<O>>>(
    profile: Profile,
    mut socket: TcpStream,
    id: NonZeroU64,
    owner: &mut Option<O>,
    authorize: &impl Fn(Vec<u8>) -> F,
) {
    let mut session = Session::new(id, profile);
    let mut batch = None;
    let start = Instant::now();
    let elapsed = || u64::try_from(start.elapsed().as_millis()).unwrap_or(u64::MAX);
    let mut buffer = [0; 1280];
    let mut effects = Vec::new();
    loop {
        let settled;
        let event = match effects.pop() {
            None => {
                let deadline = session.deadline().map_or_else(
                    || Instant::now() + Duration::from_secs(180),
                    |ms| start + Duration::from_millis(ms),
                );
                let Some(input) = buffer.get_mut(..session.capacity()) else {
                    return;
                };
                match timeout_at(deadline, socket.read(input)).await {
                    Ok(Ok(0)) => Event::Eof,
                    Ok(Ok(n)) => {
                        let Some(bytes) = input.get(..n) else {
                            return;
                        };
                        Event::Bytes(bytes)
                    }
                    Err(_) if session.deadline().is_some() => Event::Wake,
                    _ => Event::Cancel,
                }
            }
            Some(Effect::Authorize(ticket)) => {
                let Some(hello) = session.hello(ticket) else {
                    return;
                };
                *owner = timeout(Duration::from_secs(10), authorize(hello.to_vec()))
                    .await
                    .ok()
                    .flatten();
                Event::Authorized(ticket, owner.as_ref().map(Owner::generation))
            }
            Some(Effect::Reset(ticket, generation, request)) => {
                let Some(active) = owner.as_ref().filter(|o| o.generation() == generation) else {
                    return;
                };
                let decision = timeout(Duration::from_secs(5), active.reset(request))
                    .await
                    .ok()
                    .flatten();
                Event::Decided(ticket, decision)
            }
            Some(Effect::Snapshot(ticket, generation)) => {
                let Some(raw) = active_raw(owner.as_ref(), generation) else {
                    return;
                };
                let Some(packet) = session.packet(ticket) else {
                    return;
                };
                let _best_effort = timeout(Duration::from_secs(10), raw.snapshot(packet)).await;
                Event::Observed(ticket)
            }
            Some(Effect::Settle(ticket, generation, index)) => {
                let Some(raw) = active_raw(owner.as_ref(), generation) else {
                    return;
                };
                if index == 0 {
                    batch = session.packet(ticket).and_then(Batch::new);
                }
                let Some(current) = batch.as_ref() else {
                    return;
                };
                settled = timeout(Duration::from_secs(20), current.settle(raw, index))
                    .await
                    .ok()
                    .flatten();
                let storage = match &settled {
                    Some((copy, disposition)) => Storage::Proven(*copy, disposition),
                    None => Storage::Unknown,
                };
                Event::Stored(ticket, storage)
            }
            Some(Effect::Write(ticket, generation, reply)) => {
                if generation != owner.as_ref().map(Owner::generation) {
                    return;
                }
                if send_reply(&mut socket, owner.as_ref(), reply, start, &session).await {
                    Event::Written(ticket)
                } else {
                    Event::Cancel
                }
            }
            Some(Effect::Cancel(_) | Effect::Close(_)) => return,
        };
        effects = session.step(elapsed(), event);
    }
}

async fn send_reply(
    socket: &mut TcpStream,
    owner: Option<&impl Owner>,
    reply: Reply,
    start: Instant,
    session: &Session,
) -> bool {
    let generation = owner.map(Owner::generation);
    let mut reset = None;
    let control = match reply {
        Reply::Welcome(ok) if ok == generation.is_some() => ControlReply::Welcome(ok),
        Reply::Reset(request, decision) if generation.is_some() => {
            reset = Some((request, decision));
            ControlReply::Reset(request.acknowledgement(decision))
        }
        Reply::Pong(token) if generation.is_some() => ControlReply::Pong(token),
        Reply::Receipt {
            key,
            digest,
            quarantined,
        } if generation.is_some() => ControlReply::receipt(key, digest, quarantined),
        _ => return false,
    };
    let limit = Instant::now() + Duration::from_secs(5);
    let deadline = session
        .deadline()
        .map_or(limit, |ms| limit.min(start + Duration::from_millis(ms)));
    if Instant::now() >= deadline {
        return false;
    }
    let bytes = control.encode();
    let write = async {
        match owner {
            Some(active) => active.write(socket, reset, &bytes, deadline).await,
            None => tokio::io::AsyncWriteExt::write_all(socket, &bytes)
                .await
                .ok(),
        }
    };
    matches!(timeout_at(deadline, write).await, Ok(Some(())))
}
