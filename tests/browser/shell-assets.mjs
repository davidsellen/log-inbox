import { readFile } from "node:fs/promises";

// The shared frame (header, rail, footer) every page loads. Specs add these to
// their mocked asset maps so the real shell code runs in each test.
const read = (name) =>
  readFile(new URL(`../../crates/mcp-server/assets/${name}`, import.meta.url), "utf8");

export async function shellFiles() {
  return {
    "/assets/shell.js": ["text/javascript", await read("shell.js")],
    "/assets/shell.css": ["text/css", await read("shell.css")],
    "/assets/daily.css": ["text/css", await read("daily.css")],
  };
}
