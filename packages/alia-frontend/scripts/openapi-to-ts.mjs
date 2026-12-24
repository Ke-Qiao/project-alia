// Zero-dependency OpenAPI 3.x -> TypeScript type generator for alia-server.
//
// It covers the schema shapes utoipa 5 emits (OpenAPI 3.1): $ref, type arrays
// with "null", enum/const, oneOf/anyOf/allOf, objects with required fields and
// additionalProperties, arrays/tuples, plus OpenAPI 3.0 `nullable`. Anything it
// cannot express becomes `unknown` rather than a guessed type.

const REF_PREFIX = '#/components/schemas/';
const METHODS = ['get', 'put', 'post', 'delete', 'patch', 'head', 'options'];
const IDENTIFIER = /^[A-Za-z_$][A-Za-z0-9_$]*$/;

export function typeName(name) {
  const cleaned = String(name).replace(/[^A-Za-z0-9_$]/g, '_');
  return /^[0-9]/.test(cleaned) ? `_${cleaned}` : cleaned;
}

function propertyKey(key) {
  return IDENTIFIER.test(key) ? key : JSON.stringify(key);
}

function indent(text, depth) {
  const pad = '  '.repeat(depth);
  return text
    .split('\n')
    .map((line) => (line ? pad + line : line))
    .join('\n');
}

function docComment(schema) {
  const parts = [];
  if (schema && typeof schema === 'object') {
    if (typeof schema.description === 'string' && schema.description.trim()) {
      parts.push(schema.description.trim());
    }
    if (schema.deprecated) parts.push('@deprecated');
  }
  if (!parts.length) return '';
  const body = parts
    .join('\n')
    .replace(/\*\//g, '*\\/')
    .split('\n')
    .map((line) => (line ? ` * ${line}` : ' *'));
  return ['/**', ...body, ' */'].join('\n') + '\n';
}

function union(types) {
  const unique = [...new Set(types)];
  if (unique.includes('unknown')) return 'unknown';
  if (!unique.length) return 'never';
  return unique.length === 1 ? unique[0] : unique.map(wrapForUnion).join(' | ');
}

function wrapForUnion(type) {
  // Function-like or conditional types never appear here; intersections need parens.
  return / & /.test(type) && !type.startsWith('(') ? `(${type})` : type;
}

function wrapForArray(type) {
  return /^[A-Za-z0-9_$.]+$/.test(type) || /^".*"$/.test(type) ? type : `(${type})`;
}

function literal(value) {
  if (value === null) return 'null';
  if (typeof value === 'string' || typeof value === 'number' || typeof value === 'boolean') {
    return JSON.stringify(value);
  }
  return 'unknown';
}

function objectType(schema) {
  const properties = schema.properties && typeof schema.properties === 'object' ? schema.properties : {};
  const required = new Set(Array.isArray(schema.required) ? schema.required : []);
  const lines = [];
  for (const key of Object.keys(properties)) {
    const property = properties[key];
    const optional = required.has(key) ? '' : '?';
    lines.push(`${docComment(property)}${propertyKey(key)}${optional}: ${schemaToType(property)};`);
  }
  const extra = schema.additionalProperties;
  if (extra === true || (extra && typeof extra === 'object' && !Object.keys(extra).length)) {
    lines.push('[key: string]: unknown;');
  } else if (extra && typeof extra === 'object') {
    const value = schemaToType(extra);
    lines.push(`[key: string]: ${lines.length ? `${value} | undefined` : value};`);
  } else if (extra === undefined && !lines.length) {
    lines.push('[key: string]: unknown;');
  }
  if (!lines.length) return 'Record<string, never>';
  return `{\n${indent(lines.join('\n'), 1)}\n}`;
}

export function schemaToType(schema) {
  if (schema === true || schema === undefined) return 'unknown';
  if (schema === false) return 'never';
  if (!schema || typeof schema !== 'object') return 'unknown';

  let type = baseType(schema);
  if (schema.nullable === true && type !== 'unknown') type = union([type, 'null']);
  return type;
}

function baseType(schema) {
  if (typeof schema.$ref === 'string') {
    if (!schema.$ref.startsWith(REF_PREFIX)) return 'unknown';
    return typeName(decodeURIComponent(schema.$ref.slice(REF_PREFIX.length)));
  }
  if ('const' in schema) return literal(schema.const);
  if (Array.isArray(schema.enum)) return union(schema.enum.map(literal));
  if (Array.isArray(schema.oneOf)) return union(schema.oneOf.map(schemaToType));
  if (Array.isArray(schema.anyOf)) return union(schema.anyOf.map(schemaToType));
  if (Array.isArray(schema.allOf)) {
    const parts = schema.allOf.map(schemaToType).filter((part) => part !== 'unknown');
    const own = schema.properties || schema.additionalProperties ? [objectType(schema)] : [];
    const all = [...new Set([...parts, ...own])];
    if (!all.length) return 'unknown';
    return all.length === 1 ? all[0] : all.map(wrapForUnion).join(' & ');
  }

  const types = Array.isArray(schema.type) ? schema.type : schema.type ? [schema.type] : [];
  if (!types.length) {
    if (schema.properties || schema.additionalProperties !== undefined) return objectType(schema);
    if (schema.items || schema.prefixItems) return arrayType(schema);
    return 'unknown';
  }
  return union(types.map((kind) => primitive(kind, schema)));
}

function arrayType(schema) {
  if (Array.isArray(schema.prefixItems)) {
    return `[${schema.prefixItems.map(schemaToType).join(', ')}]`;
  }
  return `${wrapForArray(schemaToType(schema.items))}[]`;
}

function primitive(kind, schema) {
  switch (kind) {
    case 'string':
      return 'string';
    case 'integer':
    case 'number':
      return 'number';
    case 'boolean':
      return 'boolean';
    case 'null':
      return 'null';
    case 'array':
      return arrayType(schema);
    case 'object':
      return objectType(schema);
    default:
      return 'unknown';
  }
}

function jsonSchemaOf(content) {
  if (!content || typeof content !== 'object') return undefined;
  const json = content['application/json'] ?? Object.values(content)[0];
  return json?.schema;
}

function resolveParameter(spec, parameter) {
  if (parameter && typeof parameter.$ref === 'string') {
    const prefix = '#/components/parameters/';
    if (parameter.$ref.startsWith(prefix)) {
      return spec.components?.parameters?.[parameter.$ref.slice(prefix.length)];
    }
    return undefined;
  }
  return parameter;
}

function parameterObject(parameters) {
  if (!parameters.length) return 'never';
  const lines = parameters.map(
    (parameter) =>
      `${docComment(parameter)}${propertyKey(parameter.name)}${parameter.required ? '' : '?'}: ${schemaToType(parameter.schema)};`
  );
  return `{\n${indent(lines.join('\n'), 1)}\n}`;
}

function successResponse(responses) {
  const codes = Object.keys(responses ?? {})
    .filter((code) => /^2\d\d$/.test(code))
    .sort();
  if (!codes.length) return 'unknown';
  const types = codes.map((code) => {
    const schema = jsonSchemaOf(responses[code]?.content);
    return schema === undefined ? (code === '204' ? 'void' : 'unknown') : schemaToType(schema);
  });
  return union(types);
}

function operationEntries(spec) {
  const entries = [];
  const paths = spec.paths ?? {};
  for (const path of Object.keys(paths).sort()) {
    const item = paths[path] ?? {};
    const shared = Array.isArray(item.parameters) ? item.parameters : [];
    for (const method of METHODS) {
      const operation = item[method];
      if (!operation) continue;
      const parameters = [...shared, ...(operation.parameters ?? [])]
        .map((parameter) => resolveParameter(spec, parameter))
        .filter(Boolean);
      const byLocation = (location) => parameters.filter((parameter) => parameter.in === location);
      const bodySchema = jsonSchemaOf(operation.requestBody?.content);
      const body =
        bodySchema === undefined
          ? 'never'
          : operation.requestBody?.required
            ? schemaToType(bodySchema)
            : union([schemaToType(bodySchema), 'undefined']);
      const fields = [
        `path: ${parameterObject(byLocation('path'))};`,
        `query: ${parameterObject(byLocation('query'))};`,
        `body: ${body};`,
        `response: ${successResponse(operation.responses)};`,
      ];
      const doc = docComment({
        description: [operation.summary, operation.description].filter(Boolean).join('\n\n'),
        deprecated: operation.deprecated,
      });
      entries.push(
        `${doc}${JSON.stringify(`${method.toUpperCase()} ${path}`)}: {\n${indent(fields.join('\n'), 1)}\n};`
      );
    }
  }
  return entries;
}

export function generateTypes(spec, { source = 'openapi.json' } = {}) {
  if (!spec || typeof spec !== 'object' || typeof spec.openapi !== 'string') {
    throw new Error('Input is not an OpenAPI document (missing "openapi" version field).');
  }
  const schemas = spec.components?.schemas ?? {};
  const names = Object.keys(schemas).sort();
  const seen = new Map();
  for (const name of names) {
    const identifier = typeName(name);
    if (seen.has(identifier)) {
      throw new Error(`Schemas "${seen.get(identifier)}" and "${name}" map to the same type name.`);
    }
    seen.set(identifier, name);
  }

  const title = spec.info?.title ?? 'API';
  const version = spec.info?.version ?? 'unknown';
  const out = [
    '// GENERATED FILE - do not edit by hand.',
    `// Source: ${source} (${title} ${version}, OpenAPI ${spec.openapi}).`,
    '// Regenerate with: bash scripts/generate-frontend-api-types.sh',
    '/* eslint-disable */',
    '',
  ];

  for (const name of names) {
    const schema = schemas[name];
    const doc = docComment(schema);
    out.push(`${doc}export type ${typeName(name)} = ${schemaToType(schema)};`, '');
  }

  out.push(
    '/** Every component schema, keyed by its OpenAPI name. */',
    names.length
      ? `export type Schemas = {\n${indent(names.map((name) => `${propertyKey(name)}: ${typeName(name)};`).join('\n'), 1)}\n};`
      : 'export type Schemas = Record<string, never>;',
    ''
  );

  const operations = operationEntries(spec);
  out.push(
    '/** Documented operations keyed by "METHOD /path". Only 2xx bodies are typed. */',
    operations.length
      ? `export type ApiOperations = {\n${indent(operations.join('\n'), 1)}\n};`
      : 'export type ApiOperations = Record<string, never>;',
    '',
    'export type ApiOperationKey = keyof ApiOperations;',
    'export type ApiResponse<K extends ApiOperationKey> = ApiOperations[K]["response"];',
    'export type ApiRequestBody<K extends ApiOperationKey> = ApiOperations[K]["body"];',
    'export type ApiPathParams<K extends ApiOperationKey> = ApiOperations[K]["path"];',
    'export type ApiQuery<K extends ApiOperationKey> = ApiOperations[K]["query"];',
    ''
  );
  return out.join('\n');
}
