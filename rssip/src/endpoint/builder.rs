use std::net::{SocketAddr, ToSocketAddrs};
use std::sync::{Arc, Weak};
use std::{io, mem};

use crate::endpoint::plugin::{Plugin, Plugins};
use crate::endpoint::{EndpointInner, WeakEndpointHandle};
use crate::message::headers::{Accept, Allow, Supported};
use crate::message::media_type::MediaType;
use crate::message::method::SipMethod;
use crate::transport::resolver::{DomainResolver, SipDomainResolver};
use crate::transport::tcp::TcpListener;
use crate::transport::udp::UdpTransport;
use crate::transport::ws::WebSocketListener;
use crate::transport::{SipTransport, TransportHandle, TransportLayerBuilder};
use crate::{Endpoint, Result};

/// Builder for creating a new SIP `Endpoint`.
pub struct EndpointBuilder {
    name: String,
    plugins: Plugins,
    resolver: Option<DomainResolver>,
    allow: Allow,
    accept: Accept,
    supported: Supported,
    tcpbindaddrs: Vec<Box<dyn AddressResolver>>,
    udpbindaddrs: Vec<Box<dyn AddressResolver>>,
    wsbindaddrs: Vec<Box<dyn AddressResolver>>,
    #[cfg(any(feature = "native-tls", feature = "rustls-tls"))]
    tlsbindaddrs: Vec<Box<dyn AddressResolver>>,
    #[cfg(feature = "native-tls")]
    native_tls_connector: Option<tokio_native_tls::TlsConnector>,
    #[cfg(feature = "rustls-tls")]
    rustls_connector: Option<tokio_rustls::TlsConnector>,
}

pub trait AddressResolver: Send + Sync {
    fn resolve(&self) -> io::Result<Vec<SocketAddr>>;
}

impl<T> AddressResolver for T
where
    T: ToSocketAddrs + Clone + Send + Sync + 'static,
{
    fn resolve(&self) -> io::Result<Vec<SocketAddr>> {
        self.to_socket_addrs().map(|iter| iter.collect())
    }
}

impl EndpointBuilder {
    pub fn new() -> Self {
        EndpointBuilder {
            name: String::new(),
            plugins: Plugins::default(),
            resolver: None,
            accept: Accept::default(),
            allow: Allow::default(),
            supported: Supported::default(),
            tcpbindaddrs: Default::default(),
            udpbindaddrs: Default::default(),
            wsbindaddrs: Default::default(),
            #[cfg(any(feature = "native-tls", feature = "rustls-tls"))]
            tlsbindaddrs: Default::default(),
            #[cfg(feature = "native-tls")]
            native_tls_connector: None,
            #[cfg(feature = "rustls-tls")]
            rustls_connector: None,
        }
    }

    pub fn with_tcp_addr<A>(mut self, addr: A) -> EndpointBuilder
    where
        A: AddressResolver + 'static,
    {
        self.tcpbindaddrs.push(Box::new(addr));

        self
    }

    pub fn with_udp_addr<A>(mut self, addr: A) -> EndpointBuilder
    where
        A: AddressResolver + 'static,
    {
        self.udpbindaddrs.push(Box::new(addr));
        self
    }

    pub fn with_ws_addr<A>(mut self, addr: A) -> EndpointBuilder
    where
        A: AddressResolver + 'static,
    {
        self.wsbindaddrs.push(Box::new(addr));
        self
    }

    pub fn with_name(mut self, name: String) -> EndpointBuilder {
        self.name = name;

        self
    }

    pub fn with_plugin<M: Plugin>(mut self, plugin: M) -> EndpointBuilder {
        self.plugins.add_plugin(plugin);

        self
    }

    #[cfg(feature = "native-tls")]
    pub fn with_native_tls_connector(
        mut self,
        connector: tokio_native_tls::TlsConnector,
    ) -> EndpointBuilder {
        self.native_tls_connector = Some(connector);
        self
    }

    #[cfg(feature = "rustls-tls")]
    pub fn with_rustls_connector(
        mut self,
        connector: tokio_rustls::TlsConnector,
    ) -> EndpointBuilder {
        self.rustls_connector = Some(connector);
        self
    }

    pub fn with_resolver(mut self, resolver: impl SipDomainResolver) -> EndpointBuilder {
        self.resolver = Some(resolver.into());
        self
    }

    pub fn insert_allow(&mut self, sip_method: SipMethod) {
        self.allow.push(sip_method);
    }

    pub fn insert_accept(&mut self, media_type: MediaType) {
        self.accept.push(media_type);
    }

    pub fn insert_supported(&mut self, tag: String) {
        self.supported.add_tag(tag);
    }

    /// Finalize the Builder into a `Endpoint`.
    pub async fn build(mut self) -> Result<Endpoint> {
        log::trace!("Creating endpoint...");

        let mut plugins = std::mem::take(&mut self.plugins);

        for plugin in plugins.iter_mut() {
            plugin.on_load(&mut self);
            log::debug!("Plugin {} loaded", format_args!("({})", plugin.name()));
        }

        let endpoint = {
            let inner = Arc::new_cyclic(|me: &Weak<EndpointInner>| {
                let mut builder = TransportLayerBuilder::default();

                builder.with_endpoint(WeakEndpointHandle(me.clone()));

                if let Some(domain_resolver) = self.resolver {
                    builder.with_domain_resolver(domain_resolver);
                }

                #[cfg(feature = "native-tls")]
                if let Some(connector) = self.native_tls_connector {
                    builder.with_native_tls_connector(connector);
                }

                #[cfg(feature = "rustls-tls")]
                if let Some(connector) = self.rustls_connector {
                    builder.with_rustls_connector(connector);
                }

                EndpointInner {
                    transport: builder.build(),
                    name: self.name,
                    allow: self.allow,
                    supported: self.supported,
                    accept: self.accept,
                    plugins,
                }
            });

            Endpoint { inner }
        };

        let mut tcp_resolvers = mem::take(&mut self.tcpbindaddrs);
        let mut udp_resolvers = mem::take(&mut self.udpbindaddrs);
        let mut ws_resolvers = mem::take(&mut self.wsbindaddrs);

        let transports = &endpoint.inner.transport;

        while let Some(resolver) = tcp_resolvers.pop() {
            for addr in resolver.resolve()? {
                let tcpbindaddrs = TcpListener::bind(addr).await?;
                log::info!(
                    "SIP TCP listener ready for incoming connections at: {}",
                    tcpbindaddrs.local_addr()
                );
                tokio::spawn(tcpbindaddrs.accept_clients(transports.clone()));
            }
        }

        while let Some(resolver) = udp_resolvers.pop() {
            for addr in resolver.resolve()? {
                let udpbindaddrs = UdpTransport::bind(addr).await?;
                log::info!(
                    "SIP UDP transport started, bound to: {}",
                    udpbindaddrs.local_addr()
                );
                transports.register_transport(
                    udpbindaddrs.key(),
                    TransportHandle::new(udpbindaddrs.clone()),
                );

                tokio::spawn(udpbindaddrs.receive_datagram(transports.clone()));
            }
        }

        while let Some(resolver) = ws_resolvers.pop() {
            for addr in resolver.resolve()? {
                let wsbindaddrs = WebSocketListener::bind(addr).await?;
                log::info!(
                    "SIP WS listener ready for incoming connections at: {}",
                    wsbindaddrs.local_addr()
                );
                tokio::spawn(wsbindaddrs.accept_clients(transports.clone()));
            }
        }

        Ok(endpoint)
    }
}

impl Default for EndpointBuilder {
    fn default() -> Self {
        Self::new()
    }
}
