//! One executable catalog entry. Agent runners translate model
//! calls and presentation at their boundary; Alia owns tool definitions,
//! schema admission, identity, and durable execution evidence.
use std::sync::Arc;

use async_trait::async_trait;
use futures::future::BoxFuture;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::providers::adapter::{ToolContext, ToolResult};

pub fn compile_schema(schema: &Value) -> anyhow::Result<CompiledSchema> {
    anyhow::ensure!(
        serde_json::to_vec(schema)?.len() <= MAX_TOOL_SCHEMA_BYTES,
        "schema byte budget"
    );
    check_json_depth(schema, 0)?;
    if let Some(dialect) = schema.get("$schema") {
        anyhow::ensure!(
            dialect.as_str() == Some("https://json-schema.org/draft/2020-12/schema"),
            "unsupported tool schema dialect"
        );
    }
    let mut expanded_nodes = 0usize;
    schema_budget(schema, schema, &mut Vec::new(), &mut expanded_nodes)?;
    let validator = jsonschema::options()
        .with_draft(jsonschema::Draft::Draft202012)
        .with_pattern_options(
            jsonschema::PatternOptions::regex()
                .size_limit(256 * 1024)
                .dfa_size_limit(256 * 1024),
        )
        .offline()
        .build(schema)?;
    Ok(CompiledSchema {
        validator,
        expanded_nodes,
    })
}

/// jsonschema owns validation semantics. Admission restricts the graph before
/// compilation; the crate has no configurable total evaluation fuel.
pub struct CompiledSchema {
    validator: jsonschema::Validator,
    expanded_nodes: usize,
}
impl CompiledSchema {
    pub fn validate(&self, value: &Value) -> anyhow::Result<()> {
        check_json_depth(value, 0)?;
        let bytes = serde_json::to_vec(value)?.len().max(1);
        anyhow::ensure!(
            self.expanded_nodes.saturating_mul(bytes) <= 4 * 1024 * 1024,
            "tool schema evaluation work budget exceeded"
        );
        self.validator
            .validate(value)
            .map_err(|e| anyhow::anyhow!("invalid tool arguments: {e}"))
    }
    #[cfg(test)]
    fn is_valid(&self, value: &Value) -> bool {
        self.validate(value).is_ok()
    }
}

fn schema_budget(
    root: &Value,
    value: &Value,
    stack: &mut Vec<usize>,
    nodes: &mut usize,
) -> anyhow::Result<()> {
    *nodes += 1;
    anyhow::ensure!(
        *nodes <= 2048 && stack.len() < 64,
        "tool schema expanded graph budget exceeded"
    );
    let identity = value as *const Value as usize;
    anyhow::ensure!(
        !stack.contains(&identity),
        "recursive tool schemas are unsupported"
    );
    stack.push(identity);
    match value {
        Value::Object(map) => {
            for key in [
                "$id",
                "$anchor",
                "$dynamicRef",
                "$dynamicAnchor",
                "$recursiveRef",
                "$recursiveAnchor",
            ] {
                anyhow::ensure!(
                    !map.contains_key(key),
                    "tool schema keyword {key} is unsupported; use acyclic local JSON Pointer references"
                );
            }
            if let Some(reference) = map.get("$ref") {
                let reference = reference
                    .as_str()
                    .ok_or_else(|| anyhow::anyhow!("schema $ref must be a string"))?;
                anyhow::ensure!(
                    reference == "#" || reference.starts_with("#/"),
                    "only local JSON Pointer schema references are supported"
                );
                let target = root
                    .pointer(&reference[1..])
                    .ok_or_else(|| anyhow::anyhow!("unresolved local schema reference"))?;
                anyhow::ensure!(
                    target.is_object() || target.is_boolean(),
                    "schema reference target must be a schema"
                );
                schema_budget(root, target, stack, nodes)?;
            }
            for child in map.values() {
                schema_budget(root, child, stack, nodes)?;
            }
        }
        Value::Array(values) => {
            for child in values {
                schema_budget(root, child, stack, nodes)?;
            }
        }
        _ => {}
    }
    stack.pop();
    Ok(())
}

pub const MAX_TOOL_ARGUMENT_BYTES: usize = 256 * 1024;
pub const MAX_TOOL_SCHEMA_BYTES: usize = 128 * 1024;

pub fn validate_tool_name(name: &str) -> anyhow::Result<()> {
    anyhow::ensure!(
        !name.is_empty()
            && name.len() <= 64
            && name
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-'),
        "tool name must use 1..64 portable ASCII characters"
    );
    Ok(())
}

/// Framework-neutral function signature shared across runners and catalogs.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, utoipa::ToSchema)]
pub struct ToolFunctionDefinition {
    pub name: String,
    pub description: String,
    pub parameters: Value,
}

impl ToolFunctionDefinition {
    pub fn new(
        name: impl Into<String>,
        description: impl Into<String>,
        parameters: Value,
    ) -> anyhow::Result<Self> {
        let name = name.into();
        validate_tool_name(&name)?;
        Ok(Self {
            name,
            description: description.into(),
            parameters,
        })
    }
}

/// Function definition plus host policy. There is only one copy of the schema.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, utoipa::ToSchema)]
pub struct ToolDefinition {
    #[serde(flatten)]
    pub function: ToolFunctionDefinition,
    #[serde(default)]
    pub routing_hints: Vec<String>,
    pub source: String,
    pub require_confirmation: bool,
    pub required_role: Option<String>,
}

impl std::ops::Deref for ToolDefinition {
    type Target = ToolFunctionDefinition;
    fn deref(&self) -> &Self::Target {
        &self.function
    }
}

impl std::ops::DerefMut for ToolDefinition {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.function
    }
}

impl ToolDefinition {
    pub fn new(
        name: &str,
        description: impl Into<String>,
        parameters: Value,
        source: impl Into<String>,
    ) -> anyhow::Result<Self> {
        Ok(Self {
            function: ToolFunctionDefinition::new(name, description, parameters)?,
            routing_hints: Vec::new(),
            source: source.into(),
            require_confirmation: false,
            required_role: None,
        })
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub enum ToolImageMimeType {
    #[serde(rename = "image/png")]
    Png,
    #[serde(rename = "image/jpeg")]
    Jpeg,
    #[serde(rename = "image/gif")]
    Gif,
    #[serde(rename = "image/webp")]
    Webp,
    #[serde(rename = "image/heic")]
    Heic,
    #[serde(rename = "image/heif")]
    Heif,
    #[serde(rename = "image/svg+xml")]
    Svg,
}

impl ToolImageMimeType {
    pub fn from_mime_type(mime: &str) -> Option<Self> {
        match mime.trim().to_ascii_lowercase().as_str() {
            "image/png" => Some(Self::Png),
            "image/jpeg" | "image/jpg" => Some(Self::Jpeg),
            "image/gif" => Some(Self::Gif),
            "image/webp" => Some(Self::Webp),
            "image/heic" => Some(Self::Heic),
            "image/heif" => Some(Self::Heif),
            "image/svg+xml" => Some(Self::Svg),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Png => "image/png",
            Self::Jpeg => "image/jpeg",
            Self::Gif => "image/gif",
            Self::Webp => "image/webp",
            Self::Heic => "image/heic",
            Self::Heif => "image/heif",
            Self::Svg => "image/svg+xml",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ToolContentPart {
    Text {
        text: String,
    },
    Json {
        value: Value,
    },
    ImageBase64 {
        data: String,
        mime_type: ToolImageMimeType,
    },
}

impl ToolContentPart {
    pub fn text(text: impl Into<String>) -> Self {
        Self::Text { text: text.into() }
    }

    pub fn json(value: Value) -> Self {
        Self::Json { value }
    }

    pub fn image_base64(data: impl Into<String>, mime_type: ToolImageMimeType) -> Self {
        Self::ImageBase64 {
            data: data.into(),
            mime_type,
        }
    }
}

/// Host-constructed model-visible tool presentation, distinct from foreign JSON.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolPresentation {
    parts: Vec<ToolContentPart>,
}

impl ToolPresentation {
    pub fn text(text: impl Into<String>) -> Self {
        Self {
            parts: vec![ToolContentPart::text(text)],
        }
    }

    pub fn json(value: Value) -> Self {
        Self {
            parts: vec![ToolContentPart::json(value)],
        }
    }

    pub fn parts(parts: Vec<ToolContentPart>) -> anyhow::Result<Self> {
        anyhow::ensure!(!parts.is_empty(), "tool presentation cannot be empty");
        Ok(Self { parts })
    }

    pub fn as_parts(&self) -> &[ToolContentPart] {
        &self.parts
    }

    pub fn into_parts(self) -> Vec<ToolContentPart> {
        self.parts
    }

    pub fn as_json(&self) -> Option<&Value> {
        match self.parts.as_slice() {
            [ToolContentPart::Json { value }] => Some(value),
            _ => None,
        }
    }
}

impl ToolResult {
    pub fn model_presentation(&self) -> ToolPresentation {
        self.presentation
            .clone()
            .unwrap_or_else(|| ToolPresentation::json(self.output.clone()))
    }
}

pub fn parameters<T: schemars::JsonSchema>() -> Value {
    serde_json::to_value(
        schemars::generate::SchemaSettings::draft2020_12()
            .for_deserialize()
            .into_generator()
            .into_root_schema_for::<T>(),
    )
    .expect("schema serializes")
}

/// Framework-independent typed tool contract for Rust tool implementations.
#[async_trait]
pub trait AliaTool: Send + Sync {
    const NAME: &'static str;
    type Args: serde::de::DeserializeOwned + schemars::JsonSchema + Send + 'static;

    fn description(&self) -> String;

    fn parameters(&self) -> Value {
        parameters::<Self::Args>()
    }

    /// Read-only check, before admitting any call in the batch. Tools with a
    /// mutable target must also resolve it again at the actual I/O boundary.
    async fn check_target(&self, _args: Self::Args, _ctx: &ToolContext) -> anyhow::Result<()> {
        Ok(())
    }

    async fn call(&self, args: Self::Args, ctx: &ToolContext) -> anyhow::Result<ToolResult>;
}

// Permits may validate the typed target, never invoke the tool itself.
type TargetValidator =
    dyn Fn(ToolContext, Value) -> BoxFuture<'static, anyhow::Result<()>> + Send + Sync;

#[derive(Clone)]
pub(crate) struct TargetCheck(Arc<TargetValidator>);

impl TargetCheck {
    pub(crate) async fn check(&self, context: &ToolContext, args: &Value) -> anyhow::Result<()> {
        (self.0)(context.clone(), args.clone()).await
    }
}

impl std::fmt::Debug for TargetCheck {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("TargetCheck")
    }
}

impl PartialEq for TargetCheck {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}
impl Eq for TargetCheck {}

type DynamicToolHandler = Arc<
    dyn Fn(&ToolContext, Value) -> BoxFuture<'static, anyhow::Result<ToolResult>> + Send + Sync,
>;

/// Framework-independent dynamic tool adapter for WASM, MCP, Embodiment, and test probes.
pub struct DynamicTool {
    definition: ToolFunctionDefinition,
    handler: DynamicToolHandler,
    target_check: Option<TargetCheck>,
    liveness: Option<Arc<dyn Fn() -> bool + Send + Sync>>,
}

impl DynamicTool {
    pub fn new<F>(
        name: impl Into<String>,
        description: impl Into<String>,
        parameters: Value,
        handler: F,
    ) -> anyhow::Result<Self>
    where
        F: Fn(&ToolContext, Value) -> BoxFuture<'static, anyhow::Result<ToolResult>>
            + Send
            + Sync
            + 'static,
    {
        Ok(Self {
            definition: ToolFunctionDefinition::new(name, description, parameters)?,
            handler: Arc::new(handler),
            target_check: None,
            liveness: None,
        })
    }

    pub fn with_liveness(mut self, probe: impl Fn() -> bool + Send + Sync + 'static) -> Self {
        self.liveness = Some(Arc::new(probe));
        self
    }

    pub fn definition(&self) -> ToolFunctionDefinition {
        self.definition.clone()
    }

    pub fn is_live(&self) -> bool {
        self.liveness.as_ref().is_none_or(|probe| probe())
    }

    pub(crate) async fn execute(
        &self,
        context: &ToolContext,
        arguments: Value,
    ) -> anyhow::Result<ToolResult> {
        (self.handler)(context, arguments).await
    }
}

pub struct ToolEntry {
    definition: ToolDefinition,
    tool: DynamicTool,
    validator: CompiledSchema,
    revision: String,
    principal: Option<uuid::Uuid>,
    definitive_rejection: Option<Arc<dyn Fn(&ToolResult) -> bool + Send + Sync>>,
    /// Optional extra metadata included in the immutable implementation identity.
    pub identity: Value,
}

impl ToolEntry {
    pub fn from_tool<T: AliaTool + 'static>(
        tool: T,
        source: impl Into<String>,
        revision: impl Into<String>,
        require_confirmation: bool,
        required_role: Option<String>,
    ) -> anyhow::Result<Arc<Self>> {
        let description = tool.description();
        let schema = tool.parameters();
        let tool = Arc::new(tool);
        let validator = tool.clone();
        let mut dynamic = DynamicTool::new(T::NAME, description, schema, move |context, args| {
            let tool = tool.clone();
            let context = context.clone();
            Box::pin(async move {
                let args = serde_json::from_value::<T::Args>(args)
                    .map_err(|e| anyhow::anyhow!("invalid tool arguments: {e}"))?;
                tool.call(args, &context).await
            })
        })?;
        dynamic.target_check = Some(TargetCheck(Arc::new(move |context, args| {
            let tool = validator.clone();
            Box::pin(async move {
                let args = serde_json::from_value::<T::Args>(args)?;
                tool.check_target(args, &context).await
            })
        })));
        Self::dynamic(
            dynamic,
            source,
            revision,
            require_confirmation,
            required_role,
            Value::Null,
        )
    }

    pub fn dynamic(
        tool: DynamicTool,
        source: impl Into<String>,
        revision: impl Into<String>,
        require_confirmation: bool,
        required_role: Option<String>,
        identity: Value,
    ) -> anyhow::Result<Arc<Self>> {
        let revision = revision.into();
        anyhow::ensure!(
            !revision.trim().is_empty(),
            "tool implementation revision is required"
        );
        let function = tool.definition();
        validate_tool_name(&function.name)?;
        anyhow::ensure!(
            serde_json::to_vec(&function)?.len() <= MAX_TOOL_SCHEMA_BYTES,
            "tool definition exceeds byte budget"
        );
        check_json_depth(&function.parameters, 0)?;
        anyhow::ensure!(
            function.parameters.is_object(),
            "tool schema must be an object"
        );
        let validator = compile_schema(&function.parameters)?;
        Ok(Arc::new(Self {
            definition: ToolDefinition {
                function,
                routing_hints: Vec::new(),
                source: source.into(),
                require_confirmation,
                required_role,
            },
            tool,
            validator,
            revision,
            principal: None,
            definitive_rejection: None,
            identity,
        }))
    }

    pub fn with_definitive_rejection(
        mut self: Arc<Self>,
        policy: impl Fn(&ToolResult) -> bool + Send + Sync + 'static,
    ) -> Arc<Self> {
        Arc::get_mut(&mut self)
            .expect("unpublished tool entry")
            .definitive_rejection = Some(Arc::new(policy));
        self
    }
    pub fn with_routing_hints(mut self: Arc<Self>, hints: Vec<String>) -> Arc<Self> {
        Arc::get_mut(&mut self)
            .expect("unpublished tool entry")
            .definition
            .routing_hints = hints;
        self
    }
    pub fn principal(&self) -> Option<uuid::Uuid> {
        self.principal
    }
    pub fn allows_user(&self, user: uuid::Uuid) -> bool {
        self.principal.is_none_or(|id| id == user)
    }
    pub fn for_user(mut self: Arc<Self>, principal: uuid::Uuid) -> Arc<Self> {
        Arc::get_mut(&mut self)
            .expect("unpublished tool entry")
            .principal = Some(principal);
        self
    }
    pub fn authorize(&self, context: &ToolContext) -> anyhow::Result<()> {
        anyhow::ensure!(
            self.principal.is_none_or(|id| id == context.user_id),
            "tool credentials belong to another principal"
        );
        Ok(())
    }
    pub(crate) fn target_check(&self) -> Option<TargetCheck> {
        self.tool.target_check.clone()
    }
    pub(crate) async fn check_target(
        &self,
        context: &ToolContext,
        args: &Value,
    ) -> anyhow::Result<()> {
        if let Some(check) = &self.tool.target_check {
            check.check(context, args).await?;
        }
        Ok(())
    }
    pub fn definition(&self) -> ToolDefinition {
        self.definition.clone()
    }
    pub fn implementation_revision(&self) -> &str {
        &self.revision
    }
    pub fn is_live(&self) -> bool {
        self.tool.is_live()
    }
    pub fn validate(&self, arguments: &Value) -> anyhow::Result<()> {
        anyhow::ensure!(self.is_live(), "tool owner is unavailable");
        anyhow::ensure!(arguments.is_object(), "tool arguments must be an object");
        anyhow::ensure!(
            serde_json::to_vec(arguments)?.len() <= MAX_TOOL_ARGUMENT_BYTES,
            "tool arguments exceed byte budget"
        );
        self.validator.validate(arguments)
    }

    pub(crate) async fn execute(
        &self,
        arguments: Value,
        context: &ToolContext,
    ) -> anyhow::Result<ToolResult> {
        self.authorize(context)?;
        self.validate(&arguments)?;
        self.tool.execute(context, arguments).await
    }

    /// A remote/domain failure can follow partial effects. Only pre-dispatch
    /// validation failures are definitive, and those never call this method.
    pub fn failure_is_definitive(&self, result: &ToolResult) -> bool {
        self.definitive_rejection
            .as_ref()
            .is_some_and(|policy| policy(result))
    }
}

fn check_json_depth(value: &Value, depth: usize) -> anyhow::Result<()> {
    anyhow::ensure!(depth <= 32, "tool JSON nesting exceeds budget");
    match value {
        Value::Array(values) => {
            for value in values {
                check_json_depth(value, depth + 1)?;
            }
        }
        Value::Object(values) => {
            for value in values.values() {
                check_json_depth(value, depth + 1)?;
            }
        }
        _ => {}
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn schema_uses_one_dto_and_offline_full_validation() {
        #[derive(schemars::JsonSchema)]
        #[serde(deny_unknown_fields)]
        struct Args {
            #[schemars(range(min = 1, max = 3))]
            count: u32,
        }
        let validator = compile_schema(&parameters::<Args>()).unwrap();
        assert!(validator.is_valid(&json!({"count":2})));
        assert!(!validator.is_valid(&json!({"count":4})));
        assert!(!validator.is_valid(&json!({"count":2,"extra":true})));
        assert!(!validator.is_valid(&Value::Null));
        assert!(compile_schema(&json!({"$ref":"https://invalid.invalid/schema"})).is_err());
        assert!(
            compile_schema(&json!({"$schema":"http://json-schema.org/draft-07/schema#"})).is_err()
        );
    }
    #[test]
    fn schema_rejects_cycles_and_exponential_reference_expansion_before_compile() {
        assert!(compile_schema(&json!({"$ref":"#"})).is_err());
        assert!(compile_schema(&json!({"$defs":{"A":{"allOf":[{"$ref":"#/$defs/B"}]} ,"B":{"$ref":"#/$defs/A"}},"$ref":"#/$defs/A"})).is_err());
        assert!(compile_schema(&json!({"$dynamicRef":"#node","$dynamicAnchor":"node"})).is_err());
        let mut defs = serde_json::Map::new();
        defs.insert("n0".into(), json!({"type":"string"}));
        for i in 1..13 {
            defs.insert(
                format!("n{i}"),
                json!({"allOf":[{"$ref":format!("#/$defs/n{}",i-1)},{"$ref":format!("#/$defs/n{}",i-1)}]}),
            );
        }
        assert!(compile_schema(&json!({"$defs":defs,"$ref":"#/$defs/n12"})).is_err());
        let valid = compile_schema(&json!({"$defs":{"name":{"type":"string","minLength":1}},"type":"object","properties":{"name":{"$ref":"#/$defs/name"}},"required":["name"]})).unwrap();
        assert!(valid.is_valid(&json!({"name":"Alia"})));
        assert!(!valid.is_valid(&json!({"name":""})));
        let costly = compile_schema(&json!({"allOf":vec![json!({"type":"string"});64]})).unwrap();
        assert!(costly.is_valid(&json!("small")));
        assert!(
            costly
                .validate(&json!("x".repeat(64 * 1024)))
                .unwrap_err()
                .to_string()
                .contains("work budget")
        );
    }
    #[test]
    fn foreign_json_cannot_construct_or_serialize_native_presentation() {
        let foreign = json!({"parts":[
            {"kind":"text","text":"caption"},
            {"kind":"image_base64","data":"AQID","mime_type":"image/png"},
            {"kind":"image","media_id":uuid::Uuid::new_v4()},
            {"type":"image","data":{"type":"url","value":"https://example.invalid/image"}}
        ]});
        let mut result: ToolResult = serde_json::from_value(json!({
            "call_id":"original", "success":true, "display":null,
            "output":foreign,"presentation":foreign
        }))
        .unwrap();
        assert!(result.presentation.is_none());
        assert_eq!(result.model_presentation().as_json(), Some(&foreign));
        result.presentation = Some(ToolPresentation::text("native"));
        assert!(
            serde_json::to_value(result)
                .unwrap()
                .get("presentation")
                .is_none()
        );
    }
}
