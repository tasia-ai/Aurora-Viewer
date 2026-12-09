// Local, static-only test server. It is not an account or WebSocket service.
import { createServer } from "node:http";
import { readFile } from "node:fs/promises";
import { basename, dirname, extname, join } from "node:path";
import { fileURLToPath } from "node:url";

const root = dirname(fileURLToPath(import.meta.url));
const types = { ".html": "text/html", ".mjs": "text/javascript", ".js": "text/javascript", ".css": "text/css" };
const server = createServer(async (request, response) => {
  const path = new URL(request.url, "http://localhost").pathname;
  const name = decodeURIComponent(path.slice(1));
  if (request.method !== "GET" || !name || basename(name) !== name || !types[extname(name)]) {
    response.writeHead(404).end();
    return;
  }
  try {
    const body = await readFile(join(root, name));
    response.writeHead(200, { "Content-Type": types[extname(name)], "Cache-Control": "no-store" }).end(body);
  } catch {
    response.writeHead(404).end();
  }
});
server.listen(0, "127.0.0.1", () => {
  console.log(`http://127.0.0.1:${server.address().port}/synthetic-account-browser.html`);
});
