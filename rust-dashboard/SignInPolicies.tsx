import { useEffect, useState } from "react";
import { rustAdminFetch } from "./api/browserClient";
import { Feedback, FieldLabel, SectionTitle, Surface, TextInput } from "./components";


type Policies = { require_login: boolean; oidc_jit_admin: boolean };

async function request(path: string, init?: RequestInit) {
  const response = await rustAdminFetch(path, init);
  const body = await response.json().catch(() => ({}));
  if (!response.ok) throw new Error(body?.error?.message || `Request failed (${response.status})`);
  return body;
}

/** The legacy `requireLogin` switch and the OIDC just-in-time admin binding. */
export default function SignInPolicies() {
  const [policies, setPolicies] = useState<Policies | null>(null);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const [notice, setNotice] = useState("");

  useEffect(() => {
    let active = true;
    request("/api/admin/global-settings")
      .then(({ global_settings }: { global_settings?: Record<string, unknown> }) => {
        if (!active) return;
        setPolicies({
          require_login: global_settings?.require_login !== false,
          oidc_jit_admin: global_settings?.oidc_jit_admin === true,
        });
      })
      .catch((cause) => {
        if (active) setError(cause instanceof Error ? cause.message : "Could not load settings.");
      });
    return () => {
      active = false;
    };
  }, []);

  async function change(key: keyof Policies, value: boolean) {
    setBusy(true);
    setError("");
    setNotice("");
    try {
      await request(`/api/admin/global-settings/${key}`, {
        method: "PUT",
        headers: { "Content-Type": "application/json" },
        body: JSON.stringify(value),
      });
      setPolicies((current) => (current ? { ...current, [key]: value } : current));
      setNotice("Sign-in policy saved.");
    } catch (cause) {
      setError(cause instanceof Error ? cause.message : "Could not save the sign-in policy.");
    } finally {
      setBusy(false);
    }
  }

  return (
    <Surface as="section" className="space-y-3 p-4">
      <SectionTitle>Sign-in policies</SectionTitle>
      {error && (
        <Feedback as="p" role="alert">
          {error}
        </Feedback>
      )}
      {notice && <p role="status">{notice}</p>}
      {policies && (
        <>
          <FieldLabel className="block">
            <TextInput
              type="checkbox"
              disabled={busy}
              checked={policies.require_login}
              onChange={(event) => void change("require_login", event.target.checked)}
            />{" "}
            Require login (tenant users may sign in to the tenant portal)
          </FieldLabel>
          <p className="text-ink-muted">
            Off, tenant sign-in and invitation acceptance are unavailable, as in the legacy router.
            The management API and this dashboard always stay authenticated.
          </p>
          <FieldLabel className="block">
            <TextInput
              type="checkbox"
              disabled={busy}
              checked={policies.oidc_jit_admin}
              onChange={(event) => void change("oidc_jit_admin", event.target.checked)}
            />{" "}
            Bind OIDC identities that pass the claim policy as instance administrators
          </FieldLabel>
          <p className="text-ink-muted">
            The legacy router admits every identity that passes the required claims or allowed
            subjects as the instance administrator. On, such an identity without a binding gets an
            administrator binding at its first sign-in; disable that binding to revoke it.
          </p>
        </>
      )}
    </Surface>
  );
}
