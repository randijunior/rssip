use crate::error::{Error, Result};
use crate::sdp::{Attribute, MediaDescription, SessionDescription};

pub enum Role {
    Offerer,
    Answerer,
}

#[derive(Default)]
pub enum Negotiator {
    #[default]
    Idle,
    RemoteOffered {
        offer: SessionDescription,
    },
    LocalOffered {
        offer: SessionDescription,
    },
    Complete {
        offer: SessionDescription,
        answer: SessionDescription,
        role: Role,
    },
}

impl Negotiator {
    pub fn new() -> Self {
        Self::Idle
    }

    // RFC 3264 5 - Generating the Initial Offer
    pub fn generate_offer(&mut self, offer: SessionDescription) -> Result<&SessionDescription> {
        if !matches!(self, Self::Idle) {
            return Err(Error::ErrInvalidNegoState);
        }

        *self = Negotiator::LocalOffered { offer };

        let Self::LocalOffered { offer } = &*self else {
            unreachable!()
        };

        Ok(offer)
    }

    // RFC 3264 6 - Generating the Answer
    pub fn generate_answer(&mut self, local: &SessionDescription) -> Result<&SessionDescription> {
        let Self::RemoteOffered { offer: remote } = &self else {
            return Err(Error::ErrInvalidNegoState);
        };

        let mut media: Vec<MediaDescription> = vec![];

        for (local, remote) in local.media.iter().zip(remote.media.iter()) {
            if local.media_type != remote.media_type {
                todo!("return err");
            }

            if local.proto != remote.proto {
                todo!("return err");
            }

            if remote.port == 0 || local.port == 0 {
                continue;
            }

            let local_dir = local
                .attributes
                .iter()
                .find(|attr| {
                    let name = attr.name.as_str();
                    matches!(name, "recvonly" | "sendrecv" | "sendonly" | "inactive")
                })
                .map(|attr| attr.name.as_str());

            let remote_dir = remote
                .attributes
                .iter()
                .find(|attr| {
                    let name = attr.name.as_str();
                    matches!(name, "recvonly" | "sendrecv" | "sendonly" | "inactive")
                })
                .map(|attr| attr.name.as_str());

            let answer_dir = match remote_dir {
                Some("sendonly") => match local_dir {
                    Some("sendrecv") | Some("recvonly") => Some("recvonly".to_owned()),
                    _ => Some("inactive".to_owned()),
                },
                Some("inactive") => Some("inactive".to_owned()),
                Some("recvonly") => match local_dir {
                    Some("sendrecv") | Some("sendonly") => Some("sendonly".to_owned()),
                    _ => Some("inactive".to_owned()),
                },
                Some("sendrecv") => Some("sendrecv".to_owned()),
                Some(_unknow) => todo!("return err"),
                None => None,
            };

            let attributes = if let Some(media_direction) = answer_dir {
                let mut media_attrs: Vec<_> = local
                    .attributes
                    .iter()
                    .filter(|attr| {
                        let name = attr.name.as_str();
                        !matches!(name, "recvonly" | "sendrecv" | "sendonly" | "inactive")
                    })
                    .map(ToOwned::to_owned)
                    .collect();

                media_attrs.push(Attribute {
                    name: media_direction,
                    value: None,
                });
                media_attrs
            } else {
                local.attributes.clone()
            };

            let mut media_formats = vec![];

            for media_format in &local.media_formats {
                let payload_type: u8 = media_format.parse::<u8>()?;

                if payload_type < 96 {
                    if remote.media_formats.contains(&media_format) {
                        media_formats.push(media_format.to_owned());
                    } else {
                        // ignoring no matched codec
                        continue;
                    }
                } else {
                    // TODO: dynamic payload type
                    unimplemented!("dynamic payload type");
                }
            }
            // TODO: if media format is empty return err?

            media.push(MediaDescription {
                media_formats,
                attributes,
                ..local.clone()
            });
        }

        let answer = SessionDescription {
            media,
            time: remote.time.clone(),
            ..local.clone()
        };

        let Self::RemoteOffered { offer } = std::mem::take(self) else {
            unreachable!()
        };

        *self = Negotiator::Complete {
            offer,
            answer,
            role: Role::Answerer,
        };

        let Self::Complete { answer, .. } = &*self else {
            unreachable!()
        };

        Ok(answer)
    }

    // RFC 3264 7 - Offerer Processing of the Answer
    pub fn receive_answer(&mut self, answer: SessionDescription) -> Result<()> {
        let Self::LocalOffered { offer } = self else {
            return Err(Error::ErrInvalidNegoState);
        };
        // TODO: Return accepted Streams?

        for (local, remote) in offer.media.iter().zip(answer.media.iter()) {
            // Just check if have matched codecs
            if local.media_type != remote.media_type {
                todo!("return err");
            }

            if local.proto != remote.proto {
                todo!("return err");
            }

            if remote.port == 0 || local.port == 0 {
                continue;
            }
        }

        let Self::LocalOffered { offer } = std::mem::take(self) else {
            unreachable!()
        };

        *self = Self::Complete {
            offer,
            answer,
            role: Role::Offerer,
        };

        Ok(())
    }

    pub fn local_sdp(&self) -> Option<&SessionDescription> {
        match self {
            Self::LocalOffered { offer, .. } => Some(offer),
            Self::Complete {
                offer,
                role: Role::Offerer,
                ..
            } => Some(offer),
            Self::Complete {
                answer,
                role: Role::Answerer,
                ..
            } => Some(answer),
            _ => None,
        }
    }

    pub fn remote_sdp(&self) -> Option<&SessionDescription> {
        match self {
            Self::RemoteOffered { offer, .. } => Some(offer),
            Self::Complete {
                offer,
                role: Role::Answerer,
                ..
            } => Some(offer),
            Self::Complete {
                answer,
                role: Role::Offerer,
                ..
            } => Some(answer),
            _ => None,
        }
    }

    pub fn answer(&self) -> Option<&SessionDescription> {
        match self {
            Self::Complete { answer, .. } => Some(answer),
            _ => None,
        }
    }
}
