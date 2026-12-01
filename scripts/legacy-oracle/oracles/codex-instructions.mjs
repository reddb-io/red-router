// The legacy Codex default instructions (open-sse/config/codexInstructions.ts),
// which the translated Codex request sends when the client gave none. The
// module has no imports, so Node's own type stripping loads it.
import { writeFileSync } from "node:fs";
const m = await import(process.argv[2]);
writeFileSync(
  process.argv[3],
  JSON.stringify({ default: m.CODEX_DEFAULT_INSTRUCTIONS, chat: m.CODEX_CHAT_DEFAULT_INSTRUCTIONS })
);
console.log("ok", m.CODEX_DEFAULT_INSTRUCTIONS.length);
