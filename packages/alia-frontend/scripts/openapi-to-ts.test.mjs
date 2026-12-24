import assert from 'node:assert/strict';
import { test } from 'node:test';

import { generateTypes, schemaToType } from './openapi-to-ts.mjs';

test('maps utoipa 3.1 schema shapes without guessing', () => {
  assert.equal(schemaToType({ type: 'string' }), 'string');
  assert.equal(schemaToType({ type: ['string', 'null'] }), 'string | null');
  assert.equal(schemaToType({ type: 'integer', format: 'int64' }), 'number');
  assert.equal(schemaToType({ type: 'string', nullable: true }), 'string | null');
  assert.equal(schemaToType({ enum: ['a', 'b'] }), '"a" | "b"');
  assert.equal(schemaToType({ const: 'ok' }), '"ok"');
  assert.equal(schemaToType({ $ref: '#/components/schemas/EffectKey' }), 'EffectKey');
  assert.equal(schemaToType({ type: 'array', items: { type: 'string' } }), 'string[]');
  assert.equal(
    schemaToType({ type: 'array', items: { oneOf: [{ type: 'string' }, { type: 'null' }] } }),
    '(string | null)[]'
  );
  assert.equal(schemaToType({}), 'unknown');
  assert.equal(schemaToType({ $ref: 'https://example.com/x' }), 'unknown');
  assert.equal(
    schemaToType({ type: 'object', additionalProperties: { type: 'integer' } }),
    '{\n  [key: string]: number;\n}'
  );
  assert.equal(schemaToType({ type: 'object' }), '{\n  [key: string]: unknown;\n}');
});

test('objects keep required/optional fields and quote non-identifier keys', () => {
  const type = schemaToType({
    type: 'object',
    required: ['preferred_tools'],
    properties: {
      preferred_tools: { type: 'array', items: { type: 'string' } },
      'x-label': { type: ['string', 'null'] },
    },
  });
  assert.equal(type, '{\n  preferred_tools: string[];\n  "x-label"?: string | null;\n}');
});

test('tagged enums from oneOf with allOf references become unions', () => {
  const type = schemaToType({
    oneOf: [
      {
        type: 'object',
        required: ['status', 'receipt'],
        properties: { status: { type: 'string', enum: ['succeeded'] }, receipt: {} },
      },
      { allOf: [{ $ref: '#/components/schemas/Base' }, { type: 'object', properties: { x: { type: 'number' } } }] },
    ],
  });
  assert.match(type, /status: "succeeded";/);
  assert.match(type, /receipt: unknown;/);
  assert.match(type, /Base & \{/);
});

test('generates deterministic schemas and operation index', () => {
  const spec = {
    openapi: '3.1.0',
    info: { title: 'Alia Server API', version: '0.1.0' },
    paths: {
      '/api/v1/skills/{name}': {
        get: {
          summary: 'Get skill',
          parameters: [{ name: 'name', in: 'path', required: true, schema: { type: 'string' } }],
          responses: {
            200: { content: { 'application/json': { schema: { $ref: '#/components/schemas/SkillResponse' } } } },
            404: { description: 'missing' },
          },
        },
      },
      '/api/v1/auth/refresh': {
        post: {
          requestBody: {
            required: true,
            content: { 'application/json': { schema: { $ref: '#/components/schemas/RefreshRequest' } } },
          },
          responses: { 200: { content: { 'application/json': { schema: { $ref: '#/components/schemas/TokenResponse' } } } } },
        },
      },
    },
    components: {
      schemas: {
        TokenResponse: {
          type: 'object',
          required: ['access_token', 'refresh_token'],
          properties: { access_token: { type: 'string' }, refresh_token: { type: 'string' } },
        },
        SkillResponse: {
          type: 'object',
          description: 'A skill */ with comment terminator',
          required: ['name'],
          properties: { name: { type: 'string' } },
        },
        RefreshRequest: {
          type: 'object',
          required: ['refresh_token'],
          properties: { refresh_token: { type: 'string' } },
        },
      },
    },
  };
  const first = generateTypes(spec);
  assert.equal(first, generateTypes(structuredClone(spec)));
  assert.ok(first.indexOf('export type RefreshRequest') < first.indexOf('export type SkillResponse'));
  assert.match(first, /\* A skill \*\\\/ with comment terminator/);
  assert.match(first, /"GET \/api\/v1\/skills\/\{name\}": \{\n {4}path: \{\n {6}name: string;\n {4}\};\n {4}query: never;\n {4}body: never;\n {4}response: SkillResponse;/);
  assert.match(first, /"POST \/api\/v1\/auth\/refresh": \{[\s\S]*body: RefreshRequest;[\s\S]*response: TokenResponse;/);
  assert.match(first, /export type Schemas = \{/);
});

test('rejects non-OpenAPI input and colliding type names', () => {
  assert.throws(() => generateTypes({}), /not an OpenAPI document/);
  assert.throws(
    () => generateTypes({ openapi: '3.1.0', components: { schemas: { 'a.b': {}, a_b: {} } } }),
    /same type name/
  );
});
