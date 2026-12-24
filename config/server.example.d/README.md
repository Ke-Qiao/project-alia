# Example Server Config Fragments

Copy `server.example.toml` to `server.toml`, and copy this directory to
`server.d/` when creating a runtime config from the example.

ServerConfig merges the fragments in sorted order after loading the base file.
Keep model selection, request options, provider endpoints and credential
references together in the base file under `[deployment]`. A fragment containing
a deployment is rejected, even if it agrees with the base.

- `policies/` configures runtime behavior such as affect, regulation, expression, cache, and tools.
- `profiles/` configures named user-facing profiles such as voices and expression styles.
- `resources/` configures local resource locations, resource policies, optional dialogue policy overrides, and language-scoped appraisal lexicons with source/license metadata.
- `plugins/` is reserved for future plugin-owned fragments.
