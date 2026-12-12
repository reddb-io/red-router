// Execute the original job definition in isolation, without starting the app or any exporters.
import { readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { runInNewContext } from "node:vm";
import ts from "typescript";
import { CronExpressionParser } from "cron-parser";

const source = readFileSync(join(process.argv[2], "src/lib/jobs/logExportJob.ts"), "utf8");
const { outputText } = ts.transpileModule(source, {
  compilerOptions: { target: ts.ScriptTarget.ES2022, module: ts.ModuleKind.CommonJS },
});
const env = {};
const api = {};
const summary = { exported: 7, failures: 2, destinations: [
  { destinationName: "ok", success: true },
  { destinationName: "retry", success: false, error: "unavailable" },
  { destinationName: "other", success: false },
] };
runInNewContext(outputText, {
  exports: api,
  require(name) {
    if (name !== "@/lib/logExport/runner") throw new Error(name);
    return { runAllLogExports: async () => summary };
  },
  process: { env },
  console: { log() {} },
});
let registered;
api.registerLogExportJob({ register(job) { registered = job; } });
const currentDate = "2024-02-28T23:59:40.500Z";
const cases = [null, "  ", "  */15 * * * * ", "*/15 * * * * *", "30 8 * * MON-FRI",
  "0 0 29 FEB *", "@daily", "0 5 1 * 0", "0 0 L * *", "70 * * * *", "not-a-cron"].map(raw => {
  env.OMNIROUTE_LOG_EXPORT_CRON = raw;
  const cron = registered.cronGetter();
  let next = null;
  try {
    next = CronExpressionParser.parse(cron, { currentDate, tz: registered.config.timezone }).next().getTime();
  } catch { /* A parse failure is a fixture too. */ }
  return { raw, cron, next };
});
const failed = await registered.handler();
summary.destinations = summary.destinations.slice(0, 1);
summary.failures = 0;
const success = await registered.handler();
writeFileSync(process.argv[3], JSON.stringify({
  id: registered.id, timezone: registered.config.timezone, now: Date.parse(currentDate), cases, failed, success
}, null, 2) + "\n");
