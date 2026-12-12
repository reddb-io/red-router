import { useEffect, useState } from "react";
import { rustAdminFetch } from "./api/browserClient";
import { Button, Feedback, FieldLabel, SectionTitle, Surface, TextInput } from "./components";


type LegacyOidc = {
  enabled: boolean;
  issuer: string;
  client_id: string;
  has_client_secret: boolean;
  scopes: string[];
  redirect_path: string;
  allowed_subjects: string[];
  has_access_policy: boolean;
  disable_password_login: boolean;
  adopted: boolean;
};
type Adoption = { jit_admin: boolean; callback_uri: string; notices: string[] };

/** The legacy OIDC settings the cutover staged, adopted online. */
export default function LegacyOidcAdoption({ onAdopted }: { onAdopted: () => void }) {
  const [legacy, setLegacy] = useState<LegacyOidc | null>(null);
  const [origin, setOrigin] = useState(() => window.location.origin);
  const [jitAdmin, setJitAdmin] = useState(true);
  const [result, setResult] = useState<Adoption | null>(null);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");

  useEffect(() => {
    let active = true;
    rustAdminFetch("/api/admin/legacy-oidc")
      .then(async (response) => {
        // 404: nothing was staged by the cutover.
        if (!response.ok) return;
        const body = await response.json();
        if (active) setLegacy(body.legacy_oidc as LegacyOidc);
      })
      .catch(() => undefined);
    return () => {
      active = false;
    };
  }, []);

  async function adopt() {
    setBusy(true);
    setError("");
    try {
      const response = await rustAdminFetch("/api/admin/legacy-oidc/adopt", {
        method: "POST",
        headers: { "Content-Type": "application/json" },
        body: JSON.stringify({ public_origin: origin.trim(), jit_admin: jitAdmin }),
      });
      const body = await response.json().catch(() => ({}));
      if (!response.ok) {
        throw new Error(
          body?.reason ||
            body?.error?.message ||
            body?.error ||
            `Adoption failed (${response.status})`
        );
      }
      setResult(body as Adoption);
      setLegacy((current) => (current ? { ...current, adopted: true } : current));
      onAdopted();
    } catch (cause) {
      setError(cause instanceof Error ? cause.message : "Adoption failed.");
    } finally {
      setBusy(false);
    }
  }

  if (!legacy) return null;
  return (
    <Surface as="section" className="space-y-3 p-4">
      <SectionTitle>Legacy OIDC settings</SectionTitle>
      <p className="text-ink-muted">
        The cutover staged the legacy single sign-on settings: issuer {legacy.issuer || "(none)"},
        client {legacy.client_id || "(none)"}
        {legacy.has_client_secret ? " with a client secret" : " without a client secret"},{" "}
        {legacy.allowed_subjects.length} allowed subject(s)
        {legacy.has_access_policy ? "" : ", no access policy"}. Adopting runs discovery on the
        issuer and saves the native configuration.
      </p>
      {error && (
        <Feedback as="p" role="alert">
          {error}
        </Feedback>
      )}
      {legacy.adopted ? (
        <p role="status">The legacy OIDC settings are adopted.</p>
      ) : (
        <>
          <FieldLabel className="block">
            Public dashboard origin
            <TextInput
              type="url"
              value={origin}
              onChange={(event) => setOrigin(event.target.value)}
            />
          </FieldLabel>
          {legacy.has_access_policy && (
            <FieldLabel className="block">
              <TextInput
                type="checkbox"
                checked={jitAdmin}
                onChange={(event) => setJitAdmin(event.target.checked)}
              />{" "}
              Bind identities that pass the legacy policy as instance administrators (legacy
              behaviour)
            </FieldLabel>
          )}
          <Button variant="secondary" type="button" disabled={busy || !origin.trim()} onClick={() => void adopt()}>
            Adopt legacy OIDC settings
          </Button>
        </>
      )}
      {result && (
        <div className="space-y-1">
          <p>
            Register <code>{result.callback_uri}</code> as the callback with the identity provider.
          </p>
          {result.notices.map((notice) => (
            <p key={notice} className="text-ink-muted">
              {notice}
            </p>
          ))}
        </div>
      )}
    </Surface>
  );
}
