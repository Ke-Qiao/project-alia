#!/usr/bin/env node
// Generate lib/api/generated/schema.ts from the exported alia-server OpenAPI document.
//
//   node scripts/generate-api-types.mjs [--input <openapi.json>] [--output <schema.ts>] [--check]
//
// Defaults read/write lib/api/generated/. The full pipeline (Rust export +
// generation) is scripts/generate-frontend-api-types.sh at the repository root.
import { readFileSync, writeFileSync, existsSync, mkdirSync } from 'node:fs';
import { dirname, relative, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';

import { generateTypes } from './openapi-to-ts.mjs';

const frontendRoot = resolve(dirname(fileURLToPath(import.meta.url)), '..');
const args = process.argv.slice(2);
let input = resolve(frontendRoot, 'lib/api/generated/openapi.json');
let output = resolve(frontendRoot, 'lib/api/generated/schema.ts');
let check = false;

for (let index = 0; index < args.length; index += 1) {
  const arg = args[index];
  if (arg === '--check') check = true;
  else if (arg === '--input') input = resolve(args[++index] ?? '');
  else if (arg === '--output') output = resolve(args[++index] ?? '');
  else {
    console.error(`unknown argument: ${arg}`);
    process.exit(2);
  }
}

if (!existsSync(input)) {
  console.error(`OpenAPI document not found: ${input}`);
  console.error('Export it first: bash scripts/generate-frontend-api-types.sh');
  process.exit(1);
}

const spec = JSON.parse(readFileSync(input, 'utf8'));
const generated = generateTypes(spec, { source: 'lib/api/generated/openapi.json' });

if (check) {
  const current = existsSync(output) ? readFileSync(output, 'utf8') : null;
  if (current !== generated) {
    console.error(`${relative(frontendRoot, output)} is stale.`);
    console.error('Run: bash scripts/generate-frontend-api-types.sh');
    process.exit(1);
  }
} else {
  mkdirSync(dirname(output), { recursive: true });
  writeFileSync(output, generated);
  const schemaCount = Object.keys(spec.components?.schemas ?? {}).length;
  console.log(`Wrote ${relative(frontendRoot, output)} (${schemaCount} schemas).`);
}
