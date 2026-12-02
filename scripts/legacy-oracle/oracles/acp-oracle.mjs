// ACP agents (src/lib/acp/registry.ts: the built-in agent definitions, the
// version command tokenizer and the version probe allowlist), pinned for
// rust/red-routerd/src/acp.rs.
//
// The registry imports child_process and path; the imports are dropped, the
// probe never runs, and `path` is the POSIX flavor the server runs with.
import { readFileSync, writeFileSync } from "node:fs";
import { createRequire } from "node:module";
import { dirname, join, posix } from "node:path";
import { fileURLToPath } from "node:url";

const here = dirname(fileURLToPath(import.meta.url));
const require = createRequire(join(here, "..", "legacy-deps", "package.json"));
const ts = require("typescript");
const root = process.argv[2];

let source = readFileSync(join(root, "src/lib/acp/registry.ts"), "utf8").replace(/\r\n/g, "\n");
source = source.replace(/^import[\s\S]*?;\n/gm, "");
const js = ts.transpileModule(source, {
  compilerOptions: { target: ts.ScriptTarget.ES2022, module: ts.ModuleKind.CommonJS },
}).outputText;
const registry = {};
new Function(
  "exports",
  "process",
  "path",
  "execFileSync",
  `${js}\nexports.AGENT_DEFINITIONS = AGENT_DEFINITIONS; exports.tokenizeVersionCommand = tokenizeVersionCommand;`
)(registry, { platform: "linux", env: {} }, posix, () => {
  throw new Error("probe must not run");
});

const commands = [
  "codex --version",
  "  claude   --version  ",
  "",
  "   ",
  "q --version",
  "node -e 'require(1)'",
  "node -e \"x\"",
  "a;b",
  "a && b",
  "a | b",
  "a > b",
  "a `b`",
  "a $HOME",
  "a\nb",
  "'unterminated",
  "\"spaced bin\" --version",
  "esc\\ aped --version",
  "trail\\",
  "mixed'quo'ted -v",
  "tab\tseparated\t-V",
];
const tokens = commands.map((command) => [command, registry.tokenizeVersionCommand(command)]);

const probes = [
  ["codex", "codex --version", false],
  ["codex", "codex --version", true],
  ["codex", "codex", true],
  ["codex", "codex -v", true],
  ["codex", "codex version", true],
  ["codex", "codex --ver", true],
  ["codex", "codex -version", true],
  ["codex", "codex --help", true],
  ["codex", "codex --version extra", true],
  ["codex", "other --version", true],
  ["codex", "other --version", false],
  ["/usr/local/bin/codex", "codex --version", true],
  ["/usr/local/bin/codex", "/usr/local/bin/codex --version", true],
  ["/usr/local/bin/codex", "/usr/local/bin/../bin/codex --version", true],
  ["./tools/agent", "tools/agent -V", true],
  ["Codex", "CODEX --version", true],
  ["node", "node -e 'x'", true],
  ["python", "python -c x", true],
  ["node", "node --version", true],
  ["agent", "agent;rm -rf / --version", true],
  ["agent", "", true],
  ["C:\\tools\\agent.exe", "C:\\tools\\agent.exe --version", true],
].map(([binary, command, strict]) => [binary, command, strict, registry.resolveVersionProbe(binary, command, strict)]);

writeFileSync(
  process.argv[3],
  `${JSON.stringify({ agents: registry.AGENT_DEFINITIONS, tokens, probes }, null, 2)}\n`
);
