use std::net::SocketAddr;

use tokio::io::{AsyncRead, AsyncWrite, ReadHalf};
use tokio_stream::StreamExt;
use tokio_util::codec::FramedRead;

use super::decode::{FramedMessage, StreamingDecoder};
use crate::Result;
use crate::transport::message::{Packet, TransportMessage};
use crate::transport::{KEEPALIVE_RESPONSE, TransportHandle, TransportLayer};

pub async fn read<S>(
    mut framed: FramedRead<ReadHalf<S>, StreamingDecoder>,
    peer: SocketAddr,
    transport: TransportHandle,
    transports: TransportLayer,
) -> Result<()>
where
    S: AsyncRead + AsyncWrite,
{
    loop {
        match framed.next().await {
            Some(Ok(FramedMessage::Complete(data))) => {
                let transport_msg = TransportMessage {
                    transport: transport.clone(),
                    packet: Packet::new(data, peer),
                };
                transports.receive_message(transport_msg);
            }
            Some(Ok(FramedMessage::KeepaliveRequest)) => {
                transport.send_msg(KEEPALIVE_RESPONSE, &peer).await?;
            }
            Some(Ok(FramedMessage::KeepaliveResponse)) => (),
            Some(Err(err)) => {
                return Err(err.into());
            }
            None => {
                log::info!(
                    "{} connection disconnected: {}",
                    transport.protocol().as_upper_case(),
                    peer
                );
                transports.remove_transport(&transport.key());
                break;
            }
        };
    }

    Ok(())
}
