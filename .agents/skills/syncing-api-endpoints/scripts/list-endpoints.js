#!/usr/bin/env node
"use strict";

const fs = require("fs");

const PREFIX = "/api/v1/public";
const METHODS = new Set(["get", "post", "put", "patch", "delete"]);

function readInput(arg) {
  if (arg === "-") return fs.readFileSync(0, "utf8");
  return fs.readFileSync(arg, "utf8");
}

function main() {
  const arg = process.argv[2] || "api/openapi.json";
  const spec = JSON.parse(readInput(arg));

  const lines = [];
  for (const [path, item] of Object.entries(spec.paths || {})) {
    const short = path.startsWith(PREFIX) ? path.slice(PREFIX.length) : path;
    for (const [method, op] of Object.entries(item)) {
      if (!METHODS.has(method.toLowerCase())) continue;
      const params = (op.parameters || [])
        .filter((p) => p.in === "query")
        .map((p) => p.name)
        .sort();
      const suffix = params.length ? `  [query: ${params.join(", ")}]` : "";
      lines.push(`${method.toUpperCase().padEnd(6)} ${short}${suffix}`);
    }
  }

  process.stdout.write(lines.sort().join("\n") + "\n");
}

main();
