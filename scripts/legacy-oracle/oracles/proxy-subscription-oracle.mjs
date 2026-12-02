import { mkdirSync, readFileSync, writeFileSync } from "node:fs";
import { pathToFileURL } from "node:url";
import { resolve } from "node:path";

// Proxy subscriptions: the subscription parser (src/lib/proxySubscription/parse.ts)
// without its YAML branch (js-yaml is not in legacy-deps; a YAML body reads as
// unknown here and the Rust YAML subset is pinned by unit tests instead), the
// fetch guard (fetchGuard.ts), the due rule (due.ts) and the URL redaction (url.ts).
const root = process.argv[2];
const rootUrl = pathToFileURL(root).href.replace(/\/?$/, "/");
const at = (path) => new URL(path, rootUrl).href;
const parse = readFileSync(`${root}/src/lib/proxySubscription/parse.ts`, "utf8");
const start = parse.indexOf("export type DirectProxyType");
if (start < 0) throw new Error("parse slice marker not found");
const cache = resolve(process.cwd(), ".cache");
mkdirSync(cache, { recursive: true });
const target = resolve(cache, "proxy-subscription-parse.ts");
writeFileSync(
  target,
  `import { decodeUserinfo } from "${at("src/shared/utils/decodeUserinfo.ts")}";
const yaml = { load: (_text: string): unknown => { throw new Error("yaml is not available to the oracle"); } };
${parse.slice(start)}`
);
const { parseSubscription, redactedNodeSummary } = await import(pathToFileURL(target).href);
const guard = await import(at("src/lib/proxySubscription/fetchGuard.ts"));
const { isSubscriptionDue } = await import(at("src/lib/proxySubscription/due.ts"));
const { redactSubscriptionUrl } = await import(at("src/lib/proxySubscription/url.ts"));

const b64 = (text) => Buffer.from(text, "utf8").toString("base64");
const vmess = b64(JSON.stringify({ v: "2", add: "vm.example", port: "443", id: "uuid" }));
const lines = [
  "socks5://user:pa%40ss@1.2.3.4:1080#Node%20A",
  "http://h.example:8080",
  "https://u@secure.example:443#default-port",
  "https://u:p@secure.example:8443#S",
  "HTTP://Upper.Example:3128",
  "socks5://[2001:db8::1]:1081#v6",
  "ss://YWVzLTI1Ni1nY206cGFzcw@ss.example:8388#SS%20node",
  "trojan://secret@t.example:443#T",
  "vless://id@vl.example:443?security=tls#VL",
  "hysteria2://pw@hy.example:8443",
  "tuic://u:p@tu.example:10443",
  "wireguard://key@wg.example:51820",
  "snell://psk@sn.example:6333",
  "ssr://abc",
  "unknown://x.example:1",
  "socks5://noport.example",
  "not a uri",
];
const bodies = [
  "",
  "   \n  ",
  lines.join("\n"),
  lines.slice(0, 3).join("\r\n"),
  b64(lines.join("\n")),
  b64(lines.slice(0, 2).join("\n")).replace(/=+$/, ""),
  `vmess://${vmess}#vm-tag`,
  `vmess://${vmess}`,
  "vmess://not-base64",
  JSON.stringify(["socks5://a.example:1080#A", "trojan://p@b.example:443", 5, null]),
  JSON.stringify({ proxies: [
    { name: "C1", type: "SOCKS5", server: "c1.example", port: "1080", username: "u", password: "p" },
    { name: "C2", type: "http", server: "c2.example", port: 8080, username: "", password: 7 },
    { name: "C3", type: "ss", server: "c3.example", port: 8388, cipher: "aes" },
    { name: "C4", type: "vmess", server: "c4.example", port: 443 },
    { name: "", type: "http", server: "x.example", port: 1 },
    { name: "C6", type: "http", server: "c6.example", port: "abc" },
    { name: "C7", type: "mystery", server: "c7.example", port: 1 },
    "https://c8.example:8443#C8",
  ] }),
  JSON.stringify({ outbounds: [{ name: "O1", type: "socks5", server: "o1.example", port: 1080 }] }),
  JSON.stringify({ other: true }),
  "{ not json",
  "just some words",
  "aGVsbG8gd29ybGQgaGVsbG8gd29ybGQ=",
  "proxies:\n  - {name: Y, type: socks5, server: y.example, port: 1080}",
];
const parsed = bodies.map((body) => {
  const result = parseSubscription(body);
  return [body, result, redactedNodeSummary(result)];
});

const fetchUrls = [
  "https://sub.example/path?token=x",
  "http://sub.example",
  "ftp://sub.example/x",
  "file:///etc/passwd",
  "not a url",
  "http://127.0.0.1/sub",
  "http://10.1.2.3/sub",
  "http://172.16.0.1/sub",
  "http://192.168.1.1/sub",
  "http://169.254.169.254/latest",
  "http://0.0.0.0/",
  "http://[::1]/",
  "http://[::]/",
  "http://[fe80::1]/",
  "http://[fd00::1]/",
  "http://[::ffff:169.254.169.254]/",
  "http://[::ffff:127.0.0.1]/",
  "http://[2001:db8::1]/",
  "http://8.8.8.8/",
];
const guards = fetchUrls.map((url) => [
  url,
  guard.isSubscriptionFetchUrlAllowed(url, { allowLocal: true }),
  guard.isSubscriptionFetchUrlAllowed(url, { allowLocal: false }),
]);

const NOW = 1_700_000_000_000;
const dueCases = [
  [false, null, 60],
  [true, null, 60],
  [true, "garbage", 60],
  [true, new Date(NOW - 59 * 60_000).toISOString(), 60],
  [true, new Date(NOW - 60 * 60_000).toISOString(), 60],
  [true, new Date(NOW - 1).toISOString(), 0],
  [true, new Date(NOW - 1).toISOString(), -5],
].map(([enabled, lastFetchedAt, updateIntervalMinutes]) => [
  enabled,
  lastFetchedAt,
  updateIntervalMinutes,
  isSubscriptionDue({ enabled, lastFetchedAt, updateIntervalMinutes }, NOW),
]);

const redactions = [
  "https://user:pass@sub.example/path?token=x",
  "https://sub.example/path",
  "https://user@sub.example/",
  "not a url",
].map((url) => [url, redactSubscriptionUrl(url)]);

writeFileSync(process.argv[3], JSON.stringify({ parsed, guards, dueNow: NOW, due: dueCases, redactions }));
console.log("ok", parsed.length, "bodies");
