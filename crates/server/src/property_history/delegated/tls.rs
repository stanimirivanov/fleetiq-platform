//! Dedicated local listener. The pinned peer and its issuing CA are both required.
use super::{Authority, Reader};
use axum::serve::Listener;
use std::{io, net::SocketAddr, sync::Arc, time::Duration};
use tokio::net::{TcpListener, TcpStream};
use tokio_rustls::{
    TlsAcceptor,
    rustls::{
        self, RootCertStore, ServerConfig,
        pki_types::{CertificateDer, PrivateKeyDer},
        server::WebPkiClientVerifier,
    },
    server::TlsStream,
};

struct PrivateSocket {
    tcp: TcpListener,
    tls: TlsAcceptor,
    broker: CertificateDer<'static>,
}
impl Listener for PrivateSocket {
    type Io = TlsStream<TcpStream>;
    type Addr = SocketAddr;
    async fn accept(&mut self) -> (Self::Io, Self::Addr) {
        loop {
            let (stream, address) = Listener::accept(&mut self.tcp).await;
            let Ok(Ok(stream)) =
                tokio::time::timeout(Duration::from_secs(2), self.tls.accept(stream)).await
            else {
                continue;
            };
            if stream
                .get_ref()
                .1
                .peer_certificates()
                .and_then(|chain| chain.first())
                == Some(&self.broker)
            {
                return (stream, address);
            }
        }
    }
    fn local_addr(&self) -> io::Result<Self::Addr> {
        self.tcp.local_addr()
    }
}

impl<A: Authority> Reader<A> {
    /// Serve the isolated pilot on a dedicated loopback socket with TLS 1.3.
    /// Trust only the supplied broker CA and exact leaf. Provide a server leaf
    /// signed directly by the service CA trusted by the broker.
    /// # Errors
    /// Rejects wildcard and non-loopback binds, invalid trust and TLS configuration.
    pub async fn serve(
        self,
        socket: TcpListener,
        certificate: CertificateDer<'static>,
        key: PrivateKeyDer<'static>,
        broker_ca: CertificateDer<'static>,
        broker: CertificateDer<'static>,
    ) -> io::Result<()> {
        if !socket.local_addr()?.ip().is_loopback() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Loopback listener required",
            ));
        }
        let mut roots = RootCertStore::empty();
        roots.add(broker_ca).map_err(io::Error::other)?;
        let provider = Arc::new(rustls::crypto::ring::default_provider());
        let verifier =
            WebPkiClientVerifier::builder_with_provider(Arc::new(roots), provider.clone())
                .build()
                .map_err(io::Error::other)?;
        let mut config = ServerConfig::builder_with_provider(provider)
            .with_protocol_versions(&[&rustls::version::TLS13])
            .map_err(io::Error::other)?
            .with_client_cert_verifier(verifier)
            .with_single_cert(vec![certificate], key)
            .map_err(io::Error::other)?;
        config.send_tls13_tickets = 0;
        let socket = PrivateSocket {
            tcp: socket,
            tls: TlsAcceptor::from(Arc::new(config)),
            broker,
        };
        axum::serve(socket, self.router()).await
    }
}
