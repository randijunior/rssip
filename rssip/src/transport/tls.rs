//! TLS transport implementation for SIP.

use std::net::SocketAddr;

use tokio::io::{AsyncWriteExt, WriteHalf, split};
use tokio::net::TcpStream;
use tokio::sync::Mutex;

use crate::Result;
use crate::transport::{SipTransport, TransportHandle, TransportLayer, TransportProtocol};

#[cfg(feature = "native-tls")]
type TlsStream = tokio_native_tls::TlsStream<TcpStream>;
#[cfg(feature = "rustls-tls")]
type TlsStream = tokio_rustls::client::TlsStream<TcpStream>;

pub struct TlsTransport {
    /// Local address.
    bind_addr: SocketAddr,
    /// Connected remote address.
    remote_addr: SocketAddr,
    /// The tls writer.
    write_half: Mutex<WriteHalf<TlsStream>>,
}

#[async_trait::async_trait]
impl SipTransport for TlsTransport {
    async fn send_msg(&self, data: &[u8], _dest: &SocketAddr) -> Result<usize> {
        let mut mguard = self.write_half.lock().await;

        mguard.write_all(data).await?;
        mguard.flush().await?;

        drop(mguard);

        Ok(data.len())
    }

    fn remote_addr(&self) -> Option<SocketAddr> {
        Some(self.remote_addr)
    }

    fn protocol(&self) -> TransportProtocol {
        TransportProtocol::Tls
    }

    fn local_addr(&self) -> SocketAddr {
        self.bind_addr
    }

    fn is_reliable(&self) -> bool {
        true
    }

    fn is_secure(&self) -> bool {
        true
    }
}

impl TlsTransport {
    #[cfg(feature = "rustls-tls")]
    pub(super) async fn connect_rustls(
        socket_addr: SocketAddr,
        domain: &str,
        connector: &tokio_rustls::TlsConnector,
        transport_layer: &TransportLayer,
    ) -> Result<TransportHandle> {
        use std::io;

        use rustls::pki_types::ServerName;
        use tokio_util::codec::FramedRead;

        use crate::transport::decode::StreamingDecoder;

        let stream = TcpStream::connect(socket_addr).await?;

        let bind_addr = stream.local_addr()?;
        let remote_addr = stream.peer_addr()?;

        let dnsname = ServerName::try_from(domain)
            .map_err(io::Error::other)?
            .to_owned();
        let stream = connector.connect(dnsname, stream).await?;

        let (read_half, write_half) = split(stream);
        let decoder = StreamingDecoder::new();

        let read_half = FramedRead::new(read_half, decoder);
        let write_half = Mutex::new(write_half);

        let transport = TransportHandle::new(TlsTransport {
            bind_addr,
            remote_addr,
            write_half,
        });

        transport_layer.register_transport(transport.key(), transport.clone());

        let transports = transport_layer.clone();
        let tls = transport.clone();
        tokio::spawn(async move {
            use crate::transport::framing::framing_read;

            if let Err(err) = framing_read(read_half, remote_addr, tls, transports).await {
                log::warn!("An error occured; error = {:#}", err);
            }
        });
        Ok(transport)
    }

    #[cfg(feature = "native-tls")]
    pub(super) async fn connect_native_tls(
        socket_addr: SocketAddr,
        domain: &str,
        connector: &tokio_native_tls::TlsConnector,
        transport_layer: &TransportLayer,
    ) -> Result<TransportHandle> {
        use crate::transport::decode::StreamingDecoder;
        use std::io;
        use tokio_util::codec::FramedRead;

        let stream = TcpStream::connect(socket_addr).await?;

        let bind_addr = stream.local_addr()?;
        let remote_addr = stream.peer_addr()?;

        let stream = connector
            .connect(domain, stream)
            .await
            .map_err(io::Error::other)?;

        let (read_half, write_half) = split(stream);
        let decoder = StreamingDecoder::new();

        let read_half = FramedRead::new(read_half, decoder);
        let write_half = Mutex::new(write_half);

        let transport = TransportHandle::new(TlsTransport {
            bind_addr,
            remote_addr,
            write_half,
        });

        transport_layer.register_transport(transport.key(), transport.clone());

        let transports = transport_layer.clone();
        let tls = transport.clone();
        tokio::spawn(async move {
            use crate::transport::framing::framing_read;

            if let Err(err) = framing_read(read_half, remote_addr, tls, transports).await {
                log::warn!("An error occured; error = {:#}", err);
            }
        });
        Ok(transport)
    }
}
