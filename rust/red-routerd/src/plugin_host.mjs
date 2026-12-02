// red-router plugin host: loads one plugin module in its own Node process
// and answers hook calls (the legacy src/lib/plugins/loader.ts host script).
//
// The legacy IPC messages ({type:"ready",hooks}, {type:"call",id,hook,payload},
// {type:"result",id,result|error}) travel as JSON lines: calls on stdin,
// answers on stdout. The plugin's own stdout writes are relayed as
// {type:"stdout",data} frames so they never mix with the answers; stderr is
// left to the daemon as is. Closing stdin ends the process.
import { pathToFileURL } from "node:url";
import { createInterface } from "node:readline";

const write = process.stdout.write.bind(process.stdout);
const send = (message) => write(`${JSON.stringify(message)}\n`);

process.stdout.write = (chunk, encoding, callback) => {
  const data = typeof chunk === "string" ? chunk : Buffer.from(chunk).toString("utf-8");
  send({ type: "stdout", data });
  const done = typeof encoding === "function" ? encoding : callback;
  if (typeof done === "function") done();
  return true;
};

// pathToFileURL: a bare Windows path ("C:\...") is not an import specifier.
let exports = null;
try {
  const plugin = await import(pathToFileURL(process.argv[2]).href);
  exports = plugin.default || plugin;
} catch (err) {
  // Nothing else keeps the process alive: it exits once the frame is out.
  send({ type: "load_error", error: String(err && err.message ? err.message : err) });
  process.exitCode = 1;
}

if (exports) serve(exports);

function serve(exports) {
  send({ type: "ready", hooks: Object.keys(exports).filter((key) => typeof exports[key] === "function") });

  const lines = createInterface({ input: process.stdin, crlfDelay: Infinity });
  lines.on("line", async (line) => {
    let msg;
    try {
      msg = JSON.parse(line);
    } catch {
      return;
    }
    if (!msg || msg.type !== "call") return;
    try {
      const handler = exports[msg.hook];
      if (typeof handler !== "function") {
        send({ type: "result", id: msg.id, error: "Hook not found" });
        return;
      }
      const result = await handler(msg.payload);
      send({ type: "result", id: msg.id, result });
    } catch (err) {
      send({ type: "result", id: msg.id, error: err && err.message });
    }
  });
  lines.on("close", () => process.exit(0));
}
