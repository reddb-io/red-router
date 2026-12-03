import { connect } from "@reddb-io/client-bun";
import { readFileSync, writeFileSync } from "node:fs";
import { randomUUID } from "node:crypto";

const address = process.env.REDDB_WIRE ?? "127.0.0.1:5050";
const evidenceFile = process.env.REDDB_EVIDENCE ?? "reddb-commit-race-evidence.json";
const mode = process.argv[2] ?? "write";
const table = "reddb_concurrent_commit_repro";
const clients = await Promise.all([connect(address), connect(address), connect(address)]);
const [first, second, reader] = clients;

async function query(client: (typeof clients)[number], sql: string, params: unknown[] = []) {
  const response = await client.queryParsed(sql, params);
  return {
    affected: response.affected_rows ?? null,
    rows: response.result?.records?.map((record) => record.values) ?? [],
    ok: response.ok ?? null,
  };
}

async function commit(client: (typeof clients)[number]) {
  try {
    return await query(client, "COMMIT");
  } catch (error) {
    return { error: String(error) };
  }
}

async function observe(id: string) {
  return {
    indexed: await query(reader, `SELECT id, revision, rid FROM ${table} WHERE id=$1`, [id]),
    all: await query(reader, `SELECT id, revision, rid FROM ${table}`),
    count: await query(reader, `SELECT COUNT(*) AS n FROM ${table} WHERE id=$1`, [id]),
  };
}

try {
  if (mode === "verify") {
    const before = JSON.parse(readFileSync(evidenceFile, "utf8"));
    const after = await observe(before.id);
    console.log(JSON.stringify({ before, afterRestart: after }, null, 2));
  } else if (mode === "write") {
    await query(reader, `CREATE TABLE IF NOT EXISTS ${table} (id TEXT PRIMARY KEY, revision INTEGER NOT NULL)`);
    const id = randomUUID();
    await query(reader, `INSERT INTO ${table} (id, revision) VALUES ($1, 0)`, [id]);
    const begin = await Promise.all([query(first, "BEGIN"), query(second, "BEGIN")]);
    const reads = await Promise.all([query(first, `SELECT revision FROM ${table} WHERE id=$1`, [id]),
      query(second, `SELECT revision FROM ${table} WHERE id=$1`, [id])]);
    const updates = await Promise.all([query(first, `UPDATE ${table} SET revision=revision+1 WHERE id=$1`, [id]),
      query(second, `UPDATE ${table} SET revision=revision+1 WHERE id=$1`, [id])]);
    const commits = await Promise.all([commit(first), commit(second)]);
    const evidence = { id, begin, reads, updates, commits, afterCommit: await observe(id) };
    writeFileSync(evidenceFile, JSON.stringify(evidence, null, 2));
    console.log(JSON.stringify(evidence, null, 2));
  } else {
    throw new Error("Use write or verify");
  }
} finally {
  for (const client of clients) client.close();
}
