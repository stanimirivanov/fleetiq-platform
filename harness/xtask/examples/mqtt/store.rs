use rumqttc::{PersistedSession, SessionStore, SessionStoreError, SessionStoreKey};
use std::{
    fs::{self, File},
    io::{self, Read, Write},
    path::PathBuf,
    pin::Pin,
};

type Operation<'a, T> = Pin<Box<dyn Future<Output = Result<T, SessionStoreError>> + Send + 'a>>;
const MAX: usize = 4096;

pub(crate) fn bounded(bytes: Vec<u8>) -> io::Result<Vec<u8>> {
    if bytes.len() > MAX {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "oversize checkpoint",
        ));
    }
    Ok(bytes)
}

// One dedicated, private, per-run directory per broker. Keep the directory
// lock across atomic file replacement and until the event loop is dropped.
#[derive(Debug)]
pub(crate) struct Store {
    directory: File,
    path: PathBuf,
}

impl Store {
    pub(crate) fn open(path: PathBuf) -> io::Result<Self> {
        let directory = File::open(&path)?;
        directory.try_lock()?;
        Ok(Self { directory, path })
    }

    fn checkpoint(&self, key: &SessionStoreKey) -> Result<PathBuf, SessionStoreError> {
        if key.client_id() != "probe" || key.scope() != "lab" {
            return Err("wrong session key".into());
        }
        Ok(self.path.join("checkpoint"))
    }
}

impl SessionStore for Store {
    fn load<'a>(&'a self, key: &'a SessionStoreKey) -> Operation<'a, Option<PersistedSession>> {
        Box::pin(async move {
            let file = match File::open(self.checkpoint(key)?) {
                Ok(file) => file,
                Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
                Err(error) => return Err(error.into()),
            };
            let mut bytes = Vec::new();
            file.take(MAX as u64 + 1).read_to_end(&mut bytes)?;
            Ok(Some(PersistedSession::decode(&bounded(bytes)?)?))
        })
    }

    fn save<'a>(
        &'a self,
        key: &'a SessionStoreKey,
        session: &'a PersistedSession,
    ) -> Operation<'a, ()> {
        Box::pin(async move {
            let path = self.checkpoint(key)?;
            let bytes = bounded(session.encode()?)?;
            let temp = path.with_extension("tmp");
            let mut file = File::create(&temp)?;
            file.write_all(&bytes)?;
            file.sync_all()?;
            fs::rename(temp, path)?;
            self.directory.sync_all()?;
            Ok(())
        })
    }

    fn clear<'a>(&'a self, key: &'a SessionStoreKey) -> Operation<'a, ()> {
        Box::pin(async move {
            match fs::remove_file(self.checkpoint(key)?) {
                Ok(()) => self.directory.sync_all()?,
                Err(error) if error.kind() == io::ErrorKind::NotFound => (),
                Err(error) => return Err(error.into()),
            }
            Ok(())
        })
    }
}
