import { useDashboardDialogs } from "./DashboardDialogs";
import { useCallback, useEffect, useState } from "react";
import {
  createRustCliToken,
  listRustCliTokens,
  revokeRustCliToken,
  type RustCliToken,
  type RustCliTokenScope,
} from "./api/browserClient";
import {
  Button,
  DataTable,
  Feedback,
  FieldLabel,
  LoadingStatus,
  PageTitle,
  SectionTitle,
  SelectField,
  Surface,
  TableCell,
  TableHeader,
  TableHeading,
  TableRow,
  TextInput,
} from "./components";


const scopeLabels: Record<RustCliTokenScope, string> = {
  read: "Read: inspect only",
  write: "Write: read and change configuration",
  admin: "Admin: everything, including keys, tokens, identity and settings",
};

function when(value: string | null): string {
  if (!value) return "never";
  const date = new Date(value);
  return Number.isNaN(date.getTime()) ? value : date.toLocaleString();
}

function status(token: RustCliToken, now: number): string {
  if (token.revokedAt) return "revoked";
  if (token.expiresAt) {
    const expires = new Date(token.expiresAt).getTime();
    if (Number.isFinite(expires) && expires <= now) return "expired";
  }
  return "active";
}

export default function AccessTokens() {
  const { askConfirmation } = useDashboardDialogs();
  const [tokens, setTokens] = useState<RustCliToken[]>([]);
  const [loading, setLoading] = useState(true);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const [notice, setNotice] = useState("");
  const [secret, setSecret] = useState("");
  const [name, setName] = useState("");
  const [scope, setScope] = useState<RustCliTokenScope>("read");
  const [expiresInDays, setExpiresInDays] = useState("");
  const [now] = useState(() => Date.now());

  const reload = useCallback(async () => setTokens(await listRustCliTokens()), []);

  useEffect(() => {
    let active = true;
    void listRustCliTokens()
      .then((rows) => {
        if (active) setTokens(rows);
      })
      .catch((cause) => {
        if (active) setError(cause instanceof Error ? cause.message : "Cannot load access tokens");
      })
      .finally(() => {
        if (active) setLoading(false);
      });
    return () => {
      active = false;
    };
  }, []);

  const run = async (action: () => Promise<void>, failure: string) => {
    setBusy(true);
    setError("");
    setNotice("");
    try {
      await action();
    } catch (cause) {
      setError(cause instanceof Error ? cause.message : failure);
    } finally {
      setBusy(false);
    }
  };

  const create = () =>
    run(async () => {
      const trimmed = name.trim();
      if (!trimmed) throw new Error("Enter a name for the token.");
      const days = expiresInDays.trim();
      const parsedDays = days ? Number(days) : undefined;
      if (
        parsedDays !== undefined &&
        (!Number.isInteger(parsedDays) || parsedDays < 1 || parsedDays > 3650)
      ) {
        throw new Error("Expiry must be a whole number of days from 1 to 3650.");
      }
      setSecret("");
      const created = await createRustCliToken({
        name: trimmed,
        scope,
        ...(parsedDays !== undefined ? { expiresInDays: parsedDays } : {}),
      });
      setSecret(created.secret);
      setName("");
      setExpiresInDays("");
      setNotice("Access token created.");
      await reload();
    }, "Cannot create the access token");

  const revoke = async (token: RustCliToken) => {
    if (!await askConfirmation(`Revoke the access token “${token.name}”? It stops working at once.`)) {
      return;
    }
    void run(async () => {
      await revokeRustCliToken(token.id);
      setNotice("Access token revoked.");
      await reload();
    }, "Cannot revoke the access token");
  };

  if (loading) return <main className="p-6"><LoadingStatus>Loading access tokens…</LoadingStatus></main>;
  return (
    <main className="space-y-6 p-4 md:p-6" id="main-content">
      <header>
        <PageTitle>CLI access tokens</PageTitle>
        <p className="mt-1 max-w-3xl text-sm text-ink-muted">
          Scoped credentials for the command line and automation against the management API. Send
          one as <code>Authorization: Bearer oma_live_…</code>. A <em>read</em> token can only
          inspect, <em>write</em> can also change configuration, and <em>admin</em> also reaches
          client keys, tokens, identity, instance settings and legacy adoption. Only a hash of each
          token is stored.
        </p>
      </header>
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
      {secret && (
        <Feedback tone="warning" role="status" className="space-y-2">
          <p className="text-sm font-medium">Token: copy it now, it is not shown again.</p>
          <code className="block break-all rounded bg-muted/50 p-2 text-sm">{secret}</code>
        </Feedback>
      )}

      <Surface as="section" className="space-y-4 p-4">
        <SectionTitle>Create a token</SectionTitle>
        <div className="grid gap-3 md:grid-cols-3">
          <FieldLabel className="text-sm">
            Name
            <TextInput
              value={name}
              maxLength={100}
              placeholder="ci-runner"
              onChange={(event) => setName(event.target.value)}
            />
          </FieldLabel>
          <FieldLabel className="text-sm">
            Scope
            <SelectField
              value={scope}
              onChange={(event) => setScope(event.target.value as RustCliTokenScope)}
            >
              {(Object.keys(scopeLabels) as RustCliTokenScope[]).map((value) => (
                <option key={value} value={value}>
                  {scopeLabels[value]}
                </option>
              ))}
            </SelectField>
          </FieldLabel>
          <FieldLabel className="text-sm">
            Expires after (days)
            <TextInput
              inputMode="numeric"
              value={expiresInDays}
              placeholder="Never"
              onChange={(event) => setExpiresInDays(event.target.value)}
            />
          </FieldLabel>
        </div>
        <Button
          type="button"
          disabled={busy}
          onClick={() => void create()}
        >
          Create token
        </Button>
      </Surface>

      <section className="space-y-3">
        <SectionTitle>Tokens</SectionTitle>
        {tokens.length === 0 ? (
          <p className="text-sm text-ink-muted">No access tokens yet.</p>
        ) : (
          <div className="overflow-x-auto rounded-xl border border-elevation-base-border">
            <DataTable className="w-full text-left text-sm">
              <TableHeader className="bg-muted/40 text-xs uppercase text-ink-muted">
                <TableRow>
                  <TableHeading className="px-3 py-2">Name</TableHeading>
                  <TableHeading className="px-3 py-2">Token</TableHeading>
                  <TableHeading className="px-3 py-2">Scope</TableHeading>
                  <TableHeading className="px-3 py-2">Status</TableHeading>
                  <TableHeading className="px-3 py-2">Created</TableHeading>
                  <TableHeading className="px-3 py-2">Last used</TableHeading>
                  <TableHeading className="px-3 py-2">Expires</TableHeading>
                  <TableHeading className="px-3 py-2" />
                </TableRow>
              </TableHeader>
              <tbody>
                {tokens.map((token) => {
                  const state = status(token, now);
                  return (
                    <TableRow key={token.id} className="border-t border-elevation-base-border">
                      <TableCell className="px-3 py-2">{token.name}</TableCell>
                      <TableCell className="px-3 py-2">
                        <code>{token.tokenPrefix}…</code>
                      </TableCell>
                      <TableCell className="px-3 py-2">{token.scope}</TableCell>
                      <TableCell className="px-3 py-2">{state}</TableCell>
                      <TableCell className="px-3 py-2">{when(token.createdAt)}</TableCell>
                      <TableCell className="px-3 py-2">{when(token.lastUsedAt)}</TableCell>
                      <TableCell className="px-3 py-2">
                        {token.expiresAt ? when(token.expiresAt) : "never"}
                      </TableCell>
                      <TableCell className="px-3 py-2 text-right">
                        {state === "active" && (
                          <Button variant="danger"
                            type="button"
                            disabled={busy}
                            onClick={() => revoke(token)}
                          >
                            Revoke
                          </Button>
                        )}
                      </TableCell>
                    </TableRow>
                  );
                })}
              </tbody>
            </DataTable>
          </div>
        )}
      </section>
    </main>
  );
}
