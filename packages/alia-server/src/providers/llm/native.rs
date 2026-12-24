//! Bind media to the original user item even after tool results have been appended.
use crate::media::{NativePart, current_parts};
use anyhow::{Context, Result};
use rig_core::{
    completion::CompletionRequest,
    message::{
        Audio, AudioMediaType, Document, DocumentMediaType, DocumentSourceKind, Image,
        ImageMediaType, Message, UserContent, Video, VideoMediaType,
    },
};

pub(crate) fn attach(request: &mut CompletionRequest, gemini: bool) -> Result<()> {
    if let Some(projection) = crate::modules::interaction::graph_run::projection() {
        // Each converter sees only its own authorized part. The summarizer
        // sees only ordered derived text, including on tool continuation.
        if let Some(ordinal) = projection {
            let parts = current_parts().context("missing converter input")?;
            let part = parts.get(ordinal).context("missing source ordinal")?;
            crate::media::check_native_ranges(std::slice::from_ref(part))?;
            let Some(Message::User { content }) = request.chat_history.iter_mut().next_back()
            else {
                anyhow::bail!("missing converter request")
            };
            *content = vec![encode(part, gemini)?];
        }
        return Ok(());
    }
    let current = current_parts();
    let prior = crate::media::prior_parts();
    if current.is_none() && prior.iter().all(Option::is_none) {
        return Ok(());
    }
    let mut users = request
        .chat_history
        .iter_mut()
        .rev()
        .filter_map(|message| match message {
            Message::User { content } if matches!(content.as_slice(), [UserContent::Text(_)]) => {
                Some(content)
            }
            _ => None,
        });
    for parts in std::iter::once(current).chain(prior) {
        let original = users
            .next()
            .context("ordered input has no admitted user message")?;
        let Some(parts) = parts else { continue };
        crate::media::check_native_ranges(&parts)?;
        let text = crate::media::project_text(&parts);
        anyhow::ensure!(
            matches!(&original[0], UserContent::Text(t) if t.text == text),
            "media does not belong to this model request"
        );
        *original = parts
            .iter()
            .map(|part| encode(part, gemini))
            .collect::<Result<_>>()?;
    }
    Ok(())
}

fn encode(part: &NativePart, gemini: bool) -> Result<UserContent> {
    use DocumentSourceKind::Base64;
    Ok(match part {
        // Rig drops whitespace-only UserContent::Text while shaping history.
        // Gemini's literal-string branch encodes an exact native text part.
        NativePart::Text { text } if text.trim().is_empty() => {
            anyhow::ensure!(gemini, "protocol cannot preserve a blank text boundary");
            UserContent::Document(Document {
                data: DocumentSourceKind::String(text.clone()),
                media_type: Some(DocumentMediaType::TXT),
                additional_params: None,
            })
        }
        NativePart::Text { text } => UserContent::text(text),
        NativePart::Image { data, mime_type } => UserContent::Image(Image {
            data: Base64(data.clone()),
            media_type: Some(match mime_type.as_str() {
                "image/png" => ImageMediaType::PNG,
                "image/jpeg" => ImageMediaType::JPEG,
                "image/webp" => ImageMediaType::WEBP,
                _ => anyhow::bail!("unsupported image"),
            }),
            detail: None,
            native: None,
        }),
        NativePart::Audio {
            data, mime_type, ..
        } => UserContent::Audio(Audio {
            data: Base64(data.clone()),
            media_type: Some(match mime_type.as_str() {
                "audio/wav" => AudioMediaType::WAV,
                "audio/mpeg" => AudioMediaType::MP3,
                _ => anyhow::bail!("unsupported audio"),
            }),
        }),
        NativePart::Office { mime_type, data } => {
            anyhow::ensure!(
                gemini && crate::media::office::supported(mime_type),
                "unsupported document"
            );
            UserContent::Document(Document {
                data: Base64(data.clone()),
                media_type: Some(DocumentMediaType::PDF),
                additional_params: Some(serde_json::json!({"mime_type":mime_type})),
            })
        }
        NativePart::Document { data, .. } => UserContent::Document(Document {
            data: Base64(data.clone()),
            media_type: Some(DocumentMediaType::PDF),
            additional_params: None,
        }),
        NativePart::Video { data, .. } => UserContent::Video(Video {
            data: Base64(data.clone()),
            media_type: Some(VideoMediaType::MP4),
            additional_params: None,
        }),
    })
}

// Rig's document enum lacks OOXML and ODF. Keep them as binary documents
// internally. Only this wire translates the closed MIME extension, before
// any HTTP request is sent. Require a one-to-one match with original bytes.
use rig_core::{
    error::EncodeError,
    providers::gemini::completion::GenerateContent,
    wire::{Body, Descriptor, Encoded, Mode, Wire},
};
#[derive(Clone)]
pub(super) struct DocumentWire {
    pub(super) inner: GenerateContent,
    pub(super) office: bool,
}
impl Wire for DocumentWire {
    type Op = <GenerateContent as Wire>::Op;
    type Payload = Encoded;
    type Frame = <GenerateContent as Wire>::Frame;
    type Decoder<'id> = <GenerateContent as Wire>::Decoder<'id>;
    type Reassembler = <GenerateContent as Wire>::Reassembler;
    fn describe(&self) -> Descriptor<'_> {
        self.inner.describe()
    }
    fn decoder<'id>(&self) -> Self::Decoder<'id> {
        self.inner.decoder()
    }
    fn encode(
        &self,
        mut request: CompletionRequest,
        mode: Mode,
    ) -> std::result::Result<Encoded, EncodeError> {
        let invalid =
            || EncodeError::request("unsupported inline document or changed document order");
        let mut documents = std::collections::VecDeque::new();
        for message in &mut request.chat_history {
            let Message::User { content } = message else {
                continue;
            };
            for part in content {
                let UserContent::Document(doc) = part else {
                    continue;
                };
                let DocumentSourceKind::Base64(data) = &doc.data else {
                    continue;
                };
                let mime = match (&doc.media_type, &doc.additional_params) {
                    (Some(DocumentMediaType::PDF), None) => "application/pdf",
                    (Some(DocumentMediaType::PDF), Some(extra)) if self.office => {
                        extra["mime_type"]
                            .as_str()
                            .filter(|m| crate::media::office::supported(m))
                            .ok_or_else(invalid)?
                    }
                    _ => return Err(invalid()),
                };
                documents.push_back((mime.to_owned(), data.clone()));
                // Rig's sole lossless binary document carrier. No transmitted
                // MIME can be inherited from it for an Office document.
                doc.media_type = Some(DocumentMediaType::PDF);
                doc.additional_params = None;
            }
        }
        let mut encoded = self.inner.encode(request, mode)?;
        if documents.is_empty() {
            return Ok(encoded);
        }
        let Body::Bytes(bytes) = encoded.request.body_mut() else {
            return Err(invalid());
        };
        let mut value: serde_json::Value = serde_json::from_slice(bytes)?;
        for message in value["contents"].as_array_mut().ok_or_else(invalid)? {
            if message["role"] != "user" {
                continue;
            }
            for part in message["parts"].as_array_mut().ok_or_else(invalid)? {
                if part["inlineData"]["mimeType"] != "application/pdf" {
                    continue;
                }
                let (mime, expected) = documents.pop_front().ok_or_else(invalid)?;
                if part["inlineData"]["data"] != expected {
                    return Err(invalid());
                }
                part["inlineData"]["mimeType"] = mime.into();
            }
        }
        if !documents.is_empty() {
            return Err(invalid());
        }
        *bytes = serde_json::to_vec(&value)?;
        Ok(encoded)
    }
}
