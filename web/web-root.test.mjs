import { test } from "node:test";
import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import { resolve, dirname, relative } from "node:path";
import { fileURLToPath } from "node:url";

test("account static module graph is entirely under the documented web root", async () => {
  const root = dirname(fileURLToPath(import.meta.url)), seen = new Set();
  async function visit(file) {
    assert.ok(!relative(root, file).startsWith(".."));
    if (seen.has(file)) return;
    seen.add(file);
    const source = await readFile(file, "utf8");
    for (const match of source.matchAll(/(?:import|export)\s+(?:[^"']*?\s+from\s+)?["'](\.[^"']+)["']/g)) {
      await visit(resolve(dirname(file), match[1]));
    }
  }
  await visit(resolve(root, "account.mjs"));
  assert.ok(seen.has(resolve(root, "control-client.mjs")));
});
