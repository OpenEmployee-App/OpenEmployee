//! Per-client, in-memory trust for isolated loopback test servers only.
use std::{net::SocketAddr, sync::Arc};
use tokio::net::{TcpListener, TcpStream};
use tokio_rustls::{
    TlsAcceptor,
    rustls::{
        ServerConfig,
        pki_types::{CertificateDer, PrivatePkcs8KeyDer},
    },
    server::TlsStream,
};

pub(super) struct Endpoint {
    pub(super) address: SocketAddr,
    pub(super) certificate: CertificateDer<'static>,
}

pub(super) struct Server {
    listener: TcpListener,
    acceptor: TlsAcceptor,
}

impl Server {
    pub(super) async fn start(name: &str) -> (Endpoint, Self) {
        let identity = rcgen::generate_simple_self_signed(vec![name.into()]).unwrap();
        let certificate = identity.cert.der().clone();
        let key = PrivatePkcs8KeyDer::from(identity.signing_key.serialize_der());
        #[expect(deprecated, reason = "Match the connector client's TLS provider")]
        let provider = tokio_rustls::rustls::crypto::ring::default_provider();
        let config = ServerConfig::builder_with_provider(Arc::new(provider))
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_no_client_auth()
            .with_single_cert(vec![certificate.clone()], key.into())
            .unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = Endpoint {
            address: listener.local_addr().unwrap(),
            certificate,
        };
        (
            endpoint,
            Self {
                listener,
                acceptor: TlsAcceptor::from(Arc::new(config)),
            },
        )
    }

    pub(super) async fn accept(&self) -> std::io::Result<TlsStream<TcpStream>> {
        let (socket, address) = self.listener.accept().await?;
        assert!(address.ip().is_loopback());
        self.acceptor.accept(socket).await
    }
}
