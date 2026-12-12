import { useCallback, useEffect, useState } from "react";
import {
  listMcpTools,
  queryMcpAudit,
  readMcpSettings,
  readMcpStatus,
  restartMcp,
  saveMcpSettings,
  type McpAuditPage,
  type McpSettings,
  type McpStatus,
  type McpTool,
  type McpTransport,
} from "./api/browserClient";
import {
  Button,
  Card,
  DataTable,
  Feedback,
  FieldLabel,
  LoadingStatus,
  PageTitle,
  SectionTitle,
  SelectField,
  TableCell,
  TableHeader,
  TableHeading,
  TableRow,
  TextInput,
} from "./components";
const pageSize = 20;
const emptyFilter = { tool: "", success: "", apiKeyId: "" };

function message(error: unknown) {
  return error instanceof Error ? error.message : String(error);
}

export default function Mcp() {
  const [settings, setSettings] = useState<McpSettings>();
  const [status, setStatus] = useState<McpStatus>();
  const [tools, setTools] = useState<McpTool[]>([]);
  const [working, setWorking] = useState(false);
  const [notice, setNotice] = useState("");
  const [error, setError] = useState("");
  const [auditError, setAuditError] = useState("");
  const [audit, setAudit] = useState<McpAuditPage>();
  const [filters, setFilters] = useState(emptyFilter);
  const [applied, setApplied] = useState(emptyFilter);
  const [offset, setOffset] = useState(0);
  const [revision, setRevision] = useState(0);

  const refresh = useCallback(async () => {
    const [config, live, catalog] = await Promise.allSettled([
      readMcpSettings(),
      readMcpStatus(),
      listMcpTools(),
    ]);
    if (config.status === "fulfilled") setSettings(config.value);
    if (live.status === "fulfilled") setStatus(live.value);
    if (catalog.status === "fulfilled") setTools(catalog.value);
    const failures = [config, live, catalog].flatMap((result) =>
      result.status === "rejected" ? [message(result.reason)] : []
    );
    setError([...new Set(failures)].join(" "));
  }, []);

  useEffect(() => {
    void refresh();
  }, [refresh]);

  useEffect(() => {
    let active = true;
    setAuditError("");
    const query = new URLSearchParams({ limit: String(pageSize), offset: String(offset) });
    for (const [key, value] of Object.entries(applied)) {
      if (value.trim()) query.set(key, value.trim());
    }
    void queryMcpAudit(query).then(
      (page) => {
        if (active) setAudit(page);
      },
      (failure: unknown) => {
        if (active) {
          setAudit(undefined);
          setAuditError(message(failure));
        }
      }
    );
    return () => {
      active = false;
    };
  }, [applied, offset, revision]);

  async function change(action: () => Promise<unknown>, success: string) {
    setWorking(true);
    setNotice("");
    setError("");
    try {
      await action();
      setNotice(success);
      await refresh();
    } catch (failure) {
      setError(message(failure));
    } finally {
      setWorking(false);
    }
  }

  const transport = status?.transport ?? settings?.transport;
  const endpoint =
    transport === "stdio"
      ? "red-routerd mcp-stdio"
      : transport === "sse"
        ? "/api/mcp/sse"
        : "/api/mcp/stream";

  return (
    <div className="space-y-5">
      <div className="flex items-center justify-between gap-4">
        <PageTitle>MCP</PageTitle>
        <Button
          variant="secondary"
          onClick={() => {
            void refresh();
            setRevision((n) => n + 1);
          }}
        >
          Refresh
        </Button>
      </div>
      {error && (
        <Feedback as="p" role="alert">
          {error}
        </Feedback>
      )}
      {notice && (
        <Feedback as="p" tone="success" role="status">
          {notice}
        </Feedback>
      )}
      <Card
        title="Server"
        subtitle={status ? (status.online ? "Online" : "Offline") : undefined}
      >
        {!status && !error && <LoadingStatus>Loading status…</LoadingStatus>}
        {settings && (
          <form
            className="space-y-4"
            onSubmit={(event) => {
              event.preventDefault();
              void change(() => saveMcpSettings(settings), "MCP settings saved.");
            }}
          >
            <div className="flex flex-wrap items-center gap-4">
              <FieldLabel className="flex items-center gap-2">
                <TextInput
                  type="checkbox"
                  checked={settings.enabled}
                  onChange={(event) => setSettings({ ...settings, enabled: event.target.checked })}
                />
                Enabled
              </FieldLabel>
              <FieldLabel className="flex items-center gap-2">
                Transport
                <SelectField
                  value={settings.transport}
                  onChange={(event) =>
                    setSettings({ ...settings, transport: event.target.value as McpTransport })
                  }
                >
                  <option value="stdio">stdio</option>
                  <option value="sse">SSE</option>
                  <option value="streamable-http">Streamable HTTP</option>
                </SelectField>
              </FieldLabel>
              <FieldLabel className="flex items-center gap-2">
                <TextInput
                  type="checkbox"
                  checked={settings.enforceScopes}
                  onChange={(event) =>
                    setSettings({ ...settings, enforceScopes: event.target.checked })
                  }
                />
                Enforce tool scopes
              </FieldLabel>
            </div>
            <p className="text-sm text-ink-muted">
              Client endpoint <code>{endpoint}</code>
            </p>
            <div className="flex flex-wrap gap-2">
              <Button type="submit" loading={working}>
                Save settings
              </Button>
              <Button
                variant="outline"
                disabled={working || !status?.enabled || transport === "stdio"}
                onClick={() =>
                  void change(restartMcp, "HTTP sessions restarted. Clients can reconnect.")
                }
              >
                Restart HTTP sessions
              </Button>
            </div>
          </form>
        )}
      </Card>
      <Card title="Tools" subtitle={`${tools.length} available`}>
        <ul className="grid gap-3 sm:grid-cols-2">
          {tools.map((tool) => (
            <li key={tool.name} className="rounded border border-elevation-base-border p-3">
              <SectionTitle as="h3" className="break-all">{tool.name}</SectionTitle>
              <p className="text-sm text-ink-muted">{tool.description}</p>
              {tool.scopes.length > 0 && <p className="mt-1 text-xs">{tool.scopes.join(", ")}</p>}
            </li>
          ))}
        </ul>
      </Card>
      <Card title="Activity">
        {status && (
          <p className="mb-3 text-sm text-ink-muted">
            {status.activity.totalCalls24h} calls in 24 hours ·{" "}
            {Math.round(status.activity.successRate * 100)}% successful ·{" "}
            {Math.round(status.activity.avgDurationMs)} ms average
          </p>
        )}
        <form
          className="mb-4 flex flex-wrap items-end gap-2"
          onSubmit={(event) => {
            event.preventDefault();
            setOffset(0);
            setApplied({ ...filters });
          }}
        >
          <FieldLabel className="flex flex-col gap-1 text-sm">
            Tool
            <TextInput
              value={filters.tool}
              list="mcp-audit-tools"
              onChange={(event) => setFilters({ ...filters, tool: event.target.value })}
            />
            <datalist id="mcp-audit-tools">
              {tools.map((tool) => (
                <option key={tool.name} value={tool.name} />
              ))}
            </datalist>
          </FieldLabel>
          <FieldLabel className="flex flex-col gap-1 text-sm">
            Result
            <SelectField
              value={filters.success}
              onChange={(event) => setFilters({ ...filters, success: event.target.value })}
            >
              <option value="">All results</option>
              <option value="true">Succeeded</option>
              <option value="false">Failed</option>
            </SelectField>
          </FieldLabel>
          <FieldLabel className="flex flex-col gap-1 text-sm">
            API key ID
            <TextInput
              value={filters.apiKeyId}
              onChange={(event) => setFilters({ ...filters, apiKeyId: event.target.value })}
            />
          </FieldLabel>
          <Button type="submit" variant="secondary">
            Apply filters
          </Button>
        </form>
        {auditError && (
          <Feedback as="p" role="alert">
            {auditError}
          </Feedback>
        )}
        {!auditError && !audit && <LoadingStatus>Loading activity…</LoadingStatus>}
        {audit &&
          (audit.entries.length === 0 ? (
            <p>No matching tool calls.</p>
          ) : (
            <div className="overflow-x-auto">
              <DataTable className="w-full text-left text-sm">
                <TableHeader>
                  <TableRow>
                    <TableHeading scope="col">Time (UTC)</TableHeading>
                    <TableHeading scope="col">Tool</TableHeading>
                    <TableHeading scope="col">API key</TableHeading>
                    <TableHeading scope="col">Result</TableHeading>
                    <TableHeading scope="col">Duration</TableHeading>
                    <TableHeading scope="col">Output</TableHeading>
                  </TableRow>
                </TableHeader>
                <tbody>
                  {audit.entries.map((entry) => (
                    <TableRow className="border-t border-elevation-base-border" key={entry.id}>
                      <TableCell className="py-2 pr-3">{entry.createdAt}</TableCell>
                      <TableCell className="py-2 pr-3">{entry.toolName}</TableCell>
                      <TableCell className="py-2 pr-3">{entry.apiKeyId ?? "Admin"}</TableCell>
                      <TableCell className="py-2 pr-3">
                        {entry.success ? "Succeeded" : (entry.errorCode ?? "Failed")}
                      </TableCell>
                      <TableCell className="py-2">{entry.durationMs} ms</TableCell>
                      <TableCell className="max-w-72 break-words py-2 pl-3">
                        {entry.outputSummary || "—"}
                      </TableCell>
                    </TableRow>
                  ))}
                </tbody>
              </DataTable>
            </div>
          ))}
        {audit && audit.total > pageSize && (
          <div className="mt-3 flex items-center gap-2">
            <Button
              variant="outline"
              disabled={offset === 0}
              onClick={() => setOffset(offset - pageSize)}
            >
              Previous
            </Button>
            <span className="text-sm">
              Page {offset / pageSize + 1} of {Math.ceil(audit.total / pageSize)}
            </span>
            <Button
              variant="outline"
              disabled={offset + pageSize >= audit.total}
              onClick={() => setOffset(offset + pageSize)}
            >
              Next
            </Button>
          </div>
        )}
      </Card>
    </div>
  );
}
