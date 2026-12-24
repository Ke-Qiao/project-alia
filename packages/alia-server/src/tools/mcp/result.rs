use crate::tools::entry::{ToolContentPart, ToolImageMimeType, ToolPresentation};
use rmcp::model::{CallToolResult, ContentBlock};

/// Only protocol-typed images can enter the host's validation path. Never
/// dereference a resource or promote content nested in arbitrary JSON.
pub(super) fn presentation(result: CallToolResult) -> Result<ToolPresentation, &'static str> {
    if result.content.len() > 128 {
        return Err("too_many_parts");
    }
    let mut output = Vec::new();
    if let Some(value) = result.structured_content {
        output.push(ToolContentPart::json(value));
    }
    for content in result.content {
        output.push(match content {
            ContentBlock::Text(text) => ToolContentPart::text(text.text),
            ContentBlock::Image(image) => {
                let mime = ToolImageMimeType::from_mime_type(&image.mime_type)
                    .ok_or("unsupported_image")?;
                ToolContentPart::image_base64(image.data, mime)
            }
            ContentBlock::Audio(_) => return Err("unsupported_audio"),
            _ => {
                let value = serde_json::to_value(content).map_err(|_| "invalid_content")?;
                if value.pointer("/resource/blob").is_some() {
                    return Err("unsupported_resource");
                }
                ToolContentPart::json(value)
            }
        });
    }
    if output.is_empty() {
        output.push(ToolContentPart::text(""));
    }
    ToolPresentation::parts(output).map_err(|_| "invalid_content")
}
