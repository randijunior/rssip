//! Transport layer.
//!
//! This module defines different transport protocols used to
//! exchange SIP messages between entities.
//!
//! All transports implement the [`SipTransport`] trait and expose a
//! common interface for sending and receiving SIP messages.
//!
//! The [`Transport`] struct is a wrapper around any transport implementation
//! that allows for easy management of different transport types.
//!
//! # Available TransportLayer
//!
//! - [`udp`]: SIP over UDP transport implementation.
//! - [`tcp`]: SIP over TCP transport implementation.
//! - [`ws`]:  SIP over WebSocket transport implementation.

use std::net::{IpAddr, SocketAddr};
use std::ops;
use std::result::Result as StdResult;
use std::str::FromStr;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;

use self::message::TransportMessage;
use self::message::{IncomingInfo, IncomingRequest, IncomingResponse, MandatoryHeaders};
use self::resolver::{DefaultResolver, DomainResolver, LookupAddress, SipHost};
use self::tcp::TcpTransport;
use self::ws::WebSocketTransport;
use crate::endpoint::{Endpoint, WeakEndpointHandle};
use crate::error::{Error, Result};
use crate::message::SipMessage;
use crate::message::uri::{HostPort, Scheme, Uri};
use crate::parser::SipParser;
#[cfg(any(feature = "native-tls", feature = "rustls-tls"))]
use crate::transport::tls::TlsTransport;

pub mod message;
pub mod resolver;
pub mod tcp;
#[cfg(any(feature = "native-tls", feature = "rustls-tls"))]
pub mod tls;
pub mod udp;
pub mod ws;

/// Keep-alive Request.
pub const KEEPALIVE_REQUEST: &[u8] = b"\r\n\r\n";

/// Keep-alive Response.
pub const KEEPALIVE_RESPONSE: &[u8] = b"\r\n";

/// Marks the end of headers in a SIP message.
pub const MSG_HEADERS_END: &[u8] = b"\r\n\r\n";

type TransportMap = rustc_hash::FxHashMap<TransportKey, TransportHandle>;

/// Trait for all SIP transport implementations.
#[async_trait]
pub trait SipTransport: Send + Sync + 'static {
    /// Sends data on the socket to the given address. On success, returns the
    /// number of bytes written.
    async fn send_msg(&self, buf: &[u8], address: &SocketAddr) -> Result<usize>;

    /// Get transport type.
    fn protocol(&self) -> TransportProtocol;

    /// Get the local socket address addr to this transport.
    fn local_addr(&self) -> SocketAddr;

    /// Get the remote socket address addr to this transport (if any).
    fn remote_addr(&self) -> Option<SocketAddr>;

    /// Returns `true` if the transport is reliable.
    fn is_reliable(&self) -> bool;

    /// Returns `true` if the transport is unreliable.
    fn is_unreliable(&self) -> bool {
        !self.is_reliable()
    }

    /// Returns `true` if the transport is secure.
    fn is_secure(&self) -> bool;

    /// Get the key that uniquely identifies this transport.
    fn key(&self) -> TransportKey {
        TransportKey::from(self)
    }
}

/// A wrapper around a SIP transport implementation.
#[derive(Clone)]
pub struct TransportHandle {
    /// Shared transport instance.
    shared: Arc<dyn SipTransport>,
}

#[derive(Clone)]
pub struct TransportLayer {
    endpoint: WeakEndpointHandle,
    resolver: DomainResolver,
    transports: Arc<Mutex<TransportMap>>,
    #[cfg(feature = "rustls-tls")]
    rustls_connector: Option<tokio_rustls::TlsConnector>,
    #[cfg(feature = "native-tls")]
    native_tls_connector: Option<tokio_native_tls::TlsConnector>,
}

#[derive(Default)]
pub(crate) struct TransportLayerBuilder {
    transports: TransportMap,
    endpoint: Option<WeakEndpointHandle>,
    resolver: Option<DomainResolver>,
    #[cfg(feature = "rustls-tls")]
    rustls_connector: Option<tokio_rustls::TlsConnector>,
    #[cfg(feature = "native-tls")]
    native_tls_connector: Option<tokio_native_tls::TlsConnector>,
}

/// Unique key for a transport instance.
#[derive(Debug, Copy, Clone, Eq, PartialEq, Hash)]
pub struct TransportKey {
    /// The destination address of the transport.
    pub socket_addr: SocketAddr,
    /// The transport type (e.g., UDP, TCP, TLS).
    pub protocol: TransportProtocol,
}

/// Represents the type of transport.
#[derive(Default, Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TransportProtocol {
    /// Udp.
    #[default]
    Udp,
    /// Tcp.
    Tcp,
    /// WebSocket.
    Ws,
    /// Websocket with tls.
    Wss,
    /// Tcp with tls
    Tls,
    /// Sctp.
    Sctp,
}

impl TransportLayer {
    // RFC 3263 Section 4
    pub(crate) async fn aquire_transport(
        &self,
        uri: &Uri,
    ) -> Result<(TransportHandle, SocketAddr)> {
        let host = uri.maddr_param.as_ref().unwrap_or(&uri.host_port.host);
        let transport = match uri.transport_param {
            Some(transport) => transport,
            None => TransportProtocol::from_scheme(uri.scheme),
        };
        let host_port = HostPort {
            host: host.to_owned(),
            port: uri.host_port.port,
        };

        let sip_host = SipHost {
            host_port,
            protocol: Some(transport),
        };

        for addr in self.resolver.resolve(&sip_host).await? {
            let LookupAddress {
                socket_addr,
                protocol,
            } = addr;

            let key = TransportKey {
                socket_addr,
                protocol,
            };

            if let Some(transport) = self.get_transport(&key) {
                return Ok((transport, socket_addr));
            }

            let result = match protocol {
                TransportProtocol::Tcp => TcpTransport::connect(socket_addr, self).await,
                TransportProtocol::Ws | TransportProtocol::Wss => {
                    let scheme = if protocol == TransportProtocol::Wss {
                        "wss"
                    } else {
                        "ws"
                    };
                    let url = format!("{scheme}://{}", sip_host.host_port.host);
                    WebSocketTransport::connect(url, Duration::from_secs(1), self).await
                }
                TransportProtocol::Tls => {
                    #[cfg(any(feature = "native-tls", feature = "rustls-tls"))]
                    'tls: {
                        let server_name = host.to_string();

                        #[cfg(feature = "rustls-tls")]
                        if let Some(connector) = &self.rustls_connector {
                            break 'tls TlsTransport::connect_rustls(
                                socket_addr,
                                &server_name,
                                connector,
                                self,
                            )
                            .await;
                        }

                        #[cfg(feature = "native-tls")]
                        if let Some(connector) = &self.native_tls_connector {
                            break 'tls TlsTransport::connect_native_tls(
                                socket_addr,
                                &server_name,
                                connector,
                                self,
                            )
                            .await;
                        }

                        Err(Error::UnsupportedTransport)
                    }

                    #[cfg(not(any(feature = "native-tls", feature = "rustls-tls")))]
                    Err(Error::UnsupportedTransport)
                }
                _ => break,
            };

            match result {
                Ok(t) => return Ok((t, socket_addr)),
                Err(err) => {
                    log::error!("{err:#?}");
                    continue;
                }
            }
        }
        Err(Error::Transport(format!(
            "No transport found for : {}",
            uri
        )))
    }

    /// Add a new transport to the transports.
    pub(crate) fn register_transport(&self, key: TransportKey, value: TransportHandle) {
        let mut map = self.transports.lock().expect("Lock failed");

        map.insert(key, value);
    }

    /// Remove a transport by its key.
    pub(crate) fn remove_transport(&self, key: &TransportKey) {
        let mut map = self.transports.lock().expect("Lock failed");

        map.remove(key);
    }

    pub(crate) fn get_transport(&self, key: &TransportKey) -> Option<TransportHandle> {
        let map = self.transports.lock().expect("Lock failed");

        if let Some(transport) = map.get(key) {
            return Some(transport.clone());
        }

        if key.protocol.is_unreliable() {
            let target_ip = key.socket_addr.ip();
            let target_proto = key.protocol;

            let existing = map.values().find(|transport| {
                let ip = transport.local_addr().ip();

                transport.protocol() == target_proto
                    && matches!(
                        (ip, target_ip),
                        (IpAddr::V4(_), IpAddr::V4(_)) | (IpAddr::V6(_), IpAddr::V6(_))
                    )
            });

            if let Some(transport) = existing {
                return Some(transport.clone());
            }
        }

        None
    }

    pub fn find_transport_by_protocol(&self, proto: TransportProtocol) -> Option<TransportHandle> {
        self.transports
            .lock()
            .expect("Lock failed")
            .values()
            .find(|transport| transport.protocol() == proto)
            .cloned()
    }

    pub(self) fn receive_message(&self, message: TransportMessage) {
        let Some(endpoint) = self.endpoint.upgrade() else {
            return;
        };
        tokio::spawn(Self::process_message(endpoint, message));
    }

    pub(self) async fn process_message(endpoint: Endpoint, message: TransportMessage) {
        let TransportMessage { transport, packet } = &message;
        let sip_message = match SipParser::parse(&packet.data) {
            Ok(parsed) => parsed,
            Err(err) => {
                log::warn!(
                    "Ignoring {} bytes packet from {} {} : {}\n{}-- end of packet.",
                    packet.data.len(),
                    transport.protocol().as_upper_case(),
                    packet.source,
                    err,
                    String::from_utf8_lossy(&packet.data)
                );
                return;
            }
        };

        let mut mandatory_headers = match MandatoryHeaders::try_from(sip_message.headers()) {
            Ok(headers) => headers,
            Err(err) => {
                log::error!("{err}");
                return;
            }
        };

        mandatory_headers.via.received = Some(packet.source.ip());

        let incoming_info = Box::new(IncomingInfo {
            mandatory_headers,
            transport_msg: message,
        });

        match sip_message {
            SipMessage::Request(request) => {
                endpoint
                    .on_request(IncomingRequest {
                        request,
                        incoming_info,
                    })
                    .await;
            }
            SipMessage::Response(response) => {
                endpoint
                    .on_response(IncomingResponse {
                        response,
                        incoming_info,
                    })
                    .await;
            }
        }
    }

    pub fn resolver(&self) -> &DomainResolver {
        &self.resolver
    }
}

impl TransportHandle {
    /// Creates a new `Transport` instance with the given implementation.
    pub fn new(transport: impl SipTransport) -> Self {
        Self {
            shared: Arc::new(transport),
        }
    }
}

impl ops::Deref for TransportHandle {
    type Target = dyn SipTransport;

    fn deref(&self) -> &Self::Target {
        &*self.shared
    }
}

impl TransportProtocol {
    pub fn is_reliable(self) -> bool {
        matches!(
            self,
            Self::Tcp | Self::Tls | Self::Sctp | Self::Wss | Self::Ws
        )
    }

    pub fn is_unreliable(self) -> bool {
        !self.is_reliable()
    }

    pub const fn as_lower_case(self) -> &'static str {
        match self {
            Self::Udp => "udp",
            Self::Tcp => "tcp",
            Self::Ws => "ws",
            Self::Wss => "wss",
            Self::Tls => "tls",
            Self::Sctp => "sctp",
        }
    }

    pub const fn as_upper_case(self) -> &'static str {
        match self {
            Self::Udp => "UDP",
            Self::Tcp => "TCP",
            Self::Tls => "TLS",
            Self::Sctp => "SCTP",
            Self::Ws => "WS",
            Self::Wss => "WSS",
        }
    }

    pub(crate) fn from_scheme(scheme: Scheme) -> Self {
        match scheme {
            Scheme::Sip => Self::Udp,
            Scheme::Sips => Self::Tcp,
        }
    }

    /// Returns true if the transport is secure.
    pub fn is_secure(self) -> bool {
        matches!(self, Self::Tls | Self::Wss)
    }

    /// Returns the default port number associated with the transport.
    #[inline]
    pub const fn default_port(&self) -> u16 {
        match self {
            Self::Udp | Self::Tcp | Self::Sctp => 5060,
            Self::Tls => 5061,
            Self::Ws | Self::Wss => 80,
        }
    }
}

impl FromStr for TransportProtocol {
    type Err = ();

    fn from_str(s: &str) -> StdResult<Self, Self::Err> {
        match s {
            s if s.eq_ignore_ascii_case("udp") => Ok(Self::Udp),
            s if s.eq_ignore_ascii_case("tcp") => Ok(Self::Tcp),
            s if s.eq_ignore_ascii_case("ws") => Ok(Self::Ws),
            s if s.eq_ignore_ascii_case("wss") => Ok(Self::Wss),
            s if s.eq_ignore_ascii_case("tls") => Ok(Self::Tls),
            s if s.eq_ignore_ascii_case("sctp") => Ok(Self::Sctp),
            _ => Err(()),
        }
    }
}

impl TryFrom<&str> for TransportProtocol {
    type Error = ();

    fn try_from(s: &str) -> StdResult<Self, Self::Error> {
        Self::from_str(s)
    }
}

impl<T> From<&T> for TransportKey
where
    T: SipTransport + ?Sized,
{
    fn from(transport: &T) -> Self {
        let socket_addr = transport.local_addr();
        let protocol = transport.protocol();

        Self {
            socket_addr,
            protocol,
        }
    }
}

impl TransportLayerBuilder {
    pub fn with_endpoint(&mut self, endpoint: WeakEndpointHandle) {
        self.endpoint = Some(endpoint);
    }
    pub fn with_domain_resolver(&mut self, resolver: DomainResolver) {
        self.resolver = Some(resolver);
    }
    #[cfg(feature = "rustls-tls")]
    pub fn with_rustls_connector(&mut self, connector: tokio_rustls::TlsConnector) {
        self.rustls_connector = Some(connector);
    }
    #[cfg(feature = "native-tls")]
    pub fn with_native_tls_connector(&mut self, connector: tokio_native_tls::TlsConnector) {
        self.native_tls_connector = Some(connector);
    }

    pub fn build(self) -> TransportLayer {
        TransportLayer {
            transports: Arc::new(Mutex::new(self.transports)),
            endpoint: self.endpoint.unwrap_or_default(),
            resolver: self.resolver.unwrap_or(DefaultResolver.into()),
            #[cfg(feature = "native-tls")]
            native_tls_connector: self.native_tls_connector,
            #[cfg(feature = "rustls-tls")]
            rustls_connector: self.rustls_connector,
        }
    }
}

#[cfg(test)]
pub(crate) mod mock {
    use std::net::{IpAddr, SocketAddr};
    use std::sync::{Arc, Mutex};

    use crate::Result;
    use crate::message::{Request, SipMessage};
    use crate::parser::SipParser;
    use crate::transport::{SipTransport, TransportProtocol};

    /// A mock transport, for testing purposes
    #[derive(Clone)]
    pub struct MockTransport {
        sent: Arc<Mutex<Vec<(Vec<u8>, SocketAddr)>>>,
        addr: SocketAddr,
        protocol: TransportProtocol,
        fail_at: Option<usize>,
    }

    #[async_trait::async_trait]
    impl SipTransport for MockTransport {
        async fn send_msg(&self, buf: &[u8], address: &SocketAddr) -> Result<usize> {
            let current_count = self.push_msg((buf.to_vec(), *address));

            if let Some(fail_at) = self.fail_at
                && fail_at == current_count
            {
                return Err(crate::Error::Transport("Simulated failure".into()));
            }

            Ok(buf.len())
        }

        fn remote_addr(&self) -> Option<SocketAddr> {
            None
        }

        fn protocol(&self) -> TransportProtocol {
            self.protocol
        }

        fn local_addr(&self) -> SocketAddr {
            self.addr
        }

        fn is_reliable(&self) -> bool {
            self.protocol.is_reliable()
        }

        fn is_secure(&self) -> bool {
            self.protocol.is_secure()
        }
    }

    impl MockTransport {
        pub fn with_protocol(protocol: TransportProtocol) -> Self {
            use std::net::Ipv4Addr;

            let ip = IpAddr::V4(Ipv4Addr::LOCALHOST);
            let port = protocol.default_port();
            let mock = Self {
                sent: Default::default(),
                addr: SocketAddr::new(ip, port),
                protocol,
                fail_at: None,
            };

            mock
        }

        pub fn new_udp() -> Self {
            Self::with_protocol(TransportProtocol::Udp)
        }

        pub fn new_tcp() -> Self {
            Self::with_protocol(TransportProtocol::Tcp)
        }

        pub fn new_tls() -> Self {
            Self::with_protocol(TransportProtocol::Tls)
        }

        pub fn last_request(&self) -> Option<Request> {
            self.last_message().map(|msg| {
                if let SipMessage::Request(req) = msg {
                    Some(req)
                } else {
                    None
                }
            })?
        }

        pub fn sent_count(&self) -> usize {
            self.sent.lock().unwrap().len()
        }

        pub fn last_message(&self) -> Option<SipMessage> {
            let guard = self.sent.lock().unwrap();
            guard
                .last()
                .map(|(buff, _)| buff)
                .cloned()
                .map(|b| SipParser::parse(&b).unwrap())
        }

        fn push_msg(&self, (buf_vec, address): (Vec<u8>, SocketAddr)) -> usize {
            let mut guard = self.sent.lock().unwrap();
            guard.push((buf_vec, address));
            guard.len()
        }
    }
}
