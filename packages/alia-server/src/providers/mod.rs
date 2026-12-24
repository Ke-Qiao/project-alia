pub mod adapter;
pub mod embedding;
pub mod llm;
pub mod realtime;
pub mod stt;
pub mod tts;

#[allow(unused_imports)]
pub use adapter::*;

/// Resolved once per instance. Rotation or removal invalidates the old instance
/// before its next request, including a continuation after waiting for a tool.
struct Credential {
    reference: String,
    value: String,
}

impl Credential {
    fn resolve(reference: &str) -> anyhow::Result<Self> {
        let value = if reference.is_empty() {
            // validate_provider restricts this case to a loopback endpoint.
            String::new()
        } else {
            let value = std::env::var(reference)
                .map_err(|_| anyhow::anyhow!("credential_env unavailable"))?;
            anyhow::ensure!(
                !value.is_empty()
                    && value.len() <= 8192
                    && value.bytes().all(|b| b.is_ascii_graphic()),
                "credential_env value is invalid"
            );
            value
        };
        Ok(Self {
            reference: reference.to_owned(),
            value,
        })
    }

    fn check(&self) -> anyhow::Result<()> {
        anyhow::ensure!(
            self.reference.is_empty()
                || std::env::var(&self.reference).is_ok_and(|current| current == self.value),
            "model credential changed or unavailable"
        );
        Ok(())
    }
}
