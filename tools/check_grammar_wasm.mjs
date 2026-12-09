// Validate the relocatable module contract used by Tree-sitter's WasmStore.
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";

const [path, symbol] = process.argv.slice(2);
assert(path && symbol, "usage: node check_grammar_wasm.mjs grammar.wasm tree_sitter_name");
const module = new WebAssembly.Module(readFileSync(path));
assert.equal(WebAssembly.Module.customSections(module, "dylink.0").length, 1, "missing dylink.0 side-module metadata");
assert(WebAssembly.Module.exports(module).some(entry => entry.kind === "function" && entry.name === symbol), "missing grammar entry point");
const allowed = new Set([
  "memory", "__indirect_function_table", "__stack_pointer", "__memory_base", "__table_base", "__assert_fail", "abort",
  "calloc", "free", "iswalnum", "iswalpha", "iswblank", "iswdigit", "iswlower", "iswpunct", "iswspace", "iswupper", "iswxdigit",
  "malloc", "memchr", "memcmp", "memcpy", "memmove", "memset", "realloc", "strcmp", "strlen", "strncat", "strncmp", "strncpy", "towlower", "towupper",
]);
for (const entry of WebAssembly.Module.imports(module)) {
  assert(entry.module === "env" && allowed.has(entry.name), `unsupported grammar import: ${entry.module}.${entry.name}`);
}
console.log(`${symbol}: valid relocatable Wasm, expected export and runtime-only imports`);
