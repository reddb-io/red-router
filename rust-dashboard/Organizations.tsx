import { useDashboardDialogs } from "./DashboardDialogs";
import { useEffect, useState, type FormEvent } from "react";
import {
  deleteRustIdentityBinding,
  listRustIdentityBindings,
  listRustTenants,
  replaceRustIdentityBinding,
  replaceRustTenant,
  type RustIdentityBinding,
  type RustIdentityRole,
  type RustTenant,
} from "./api/browserClient";
import TenantAccess from "./TenantAccess";
import {
  Button,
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


type TenantDraft = { id: string; slug: string; name: string; enabled: boolean };
type BindingDraft = {
  id: string;
  issuer: string;
  oidcSubject: string;
  storedSubject: string;
  tenantId: string;
  role: RustIdentityRole;
  enabled: boolean;
};

const emptyTenant: TenantDraft = { id: "", slug: "", name: "", enabled: true };
const emptyBinding: BindingDraft = {
  id: "",
  issuer: "",
  oidcSubject: "",
  storedSubject: "",
  tenantId: "red",
  role: "tenant-admin",
  enabled: true,
};

function message(cause: unknown, fallback: string) {
  return cause instanceof Error ? cause.message : fallback;
}

export default function Organizations() {
  const { askConfirmation } = useDashboardDialogs();
  const [tenants, setTenants] = useState<RustTenant[]>([]);
  const [bindings, setBindings] = useState<RustIdentityBinding[]>([]);
  const [tenantDraft, setTenantDraft] = useState<TenantDraft>(emptyTenant);
  const [bindingDraft, setBindingDraft] = useState<BindingDraft>(emptyBinding);
  const [loading, setLoading] = useState(true);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const [notice, setNotice] = useState("");

  useEffect(() => {
    let active = true;
    Promise.all([listRustTenants(), listRustIdentityBindings()])
      .then(([nextTenants, nextBindings]) => {
        if (!active) return;
        setTenants(nextTenants);
        setBindings(nextBindings);
        if (nextTenants.length && !nextTenants.some((tenant) => tenant.id === "red")) {
          setBindingDraft((current) => ({ ...current, tenantId: nextTenants[0].id }));
        }
      })
      .catch((cause) => {
        if (active) setError(message(cause, "Could not load organizations."));
      })
      .finally(() => {
        if (active) setLoading(false);
      });
    return () => {
      active = false;
    };
  }, []);

  async function saveTenant(event: FormEvent<HTMLFormElement>) {
    event.preventDefault();
    setBusy(true);
    setError("");
    setNotice("");
    try {
      const tenant = await replaceRustTenant(tenantDraft.id.trim(), {
        slug: tenantDraft.slug.trim(),
        name: tenantDraft.name.trim(),
        enabled: tenantDraft.id.trim() === "red" ? true : tenantDraft.enabled,
      });
      setTenants((current) =>
        [...current.filter((item) => item.id !== tenant.id), tenant].sort((a, b) =>
          a.name.localeCompare(b.name)
        )
      );
      setTenantDraft(emptyTenant);
      setNotice(`Organization ${tenant.name} saved.`);
    } catch (cause) {
      setError(message(cause, "Could not save organization."));
    } finally {
      setBusy(false);
    }
  }

  async function saveBinding(event: FormEvent<HTMLFormElement>) {
    event.preventDefault();
    setBusy(true);
    setError("");
    setNotice("");
    try {
      const identity = bindingDraft.storedSubject
        ? { subject: bindingDraft.storedSubject }
        : {
            oidc_issuer: bindingDraft.issuer.trim(),
            oidc_subject: bindingDraft.oidcSubject.trim(),
          };
      const binding = await replaceRustIdentityBinding(bindingDraft.id.trim(), {
        ...identity,
        tenant_id: bindingDraft.tenantId,
        role: bindingDraft.role,
        enabled: bindingDraft.enabled,
      });
      setBindings((current) =>
        [...current.filter((item) => item.id !== binding.id), binding].sort((a, b) =>
          a.id.localeCompare(b.id)
        )
      );
      setBindingDraft({ ...emptyBinding, tenantId: tenants[0]?.id ?? "red" });
      setNotice(`Identity binding ${binding.id} saved.`);
    } catch (cause) {
      setError(message(cause, "Could not save identity binding."));
    } finally {
      setBusy(false);
    }
  }

  async function removeBinding(binding: RustIdentityBinding) {
    if (!await askConfirmation(`Delete identity binding ${binding.id}?`)) return;
    setBusy(true);
    setError("");
    setNotice("");
    try {
      await deleteRustIdentityBinding(binding.id);
      setBindings((current) => current.filter((item) => item.id !== binding.id));
      if (bindingDraft.id === binding.id) setBindingDraft(emptyBinding);
      setNotice(`Identity binding ${binding.id} deleted.`);
    } catch (cause) {
      setError(message(cause, "Could not delete identity binding."));
    } finally {
      setBusy(false);
    }
  }

  const editingTenant = tenants.some((tenant) => tenant.id === tenantDraft.id);
  const editingBinding = Boolean(bindingDraft.storedSubject);

  return (
    <section className="mx-auto max-w-6xl space-y-8 p-6">
      <div>
        <PageTitle>Organizations and identities</PageTitle>
        <p className="mt-1 text-ink-muted">
          Isolate provider connections, routing policies, API keys and usage by organization, then
          map verified OIDC identities to an administrative role.
        </p>
      </div>
      {error && (
        <Feedback as="p" role="alert">
          {error}
        </Feedback>
      )}
      {notice && <p role="status">{notice}</p>}
      {loading ? (
        <LoadingStatus>Loading…</LoadingStatus>
      ) : (
        <>
          <div className="grid gap-6 lg:grid-cols-2">
            <form className="space-y-4 rounded border border-elevation-base-border p-4" onSubmit={saveTenant}>
              <SectionTitle>
                {editingTenant ? "Edit organization" : "Add organization"}
              </SectionTitle>
              <FieldLabel className="block">
                Organization ID
                <TextInput
                  required
                  disabled={editingTenant}
                  value={tenantDraft.id}
                  onChange={(event) =>
                    setTenantDraft((current) => ({ ...current, id: event.target.value }))
                  }
                />
              </FieldLabel>
              <FieldLabel className="block">
                Slug
                <TextInput
                  required
                  value={tenantDraft.slug}
                  onChange={(event) =>
                    setTenantDraft((current) => ({ ...current, slug: event.target.value }))
                  }
                />
              </FieldLabel>
              <FieldLabel className="block">
                Name
                <TextInput
                  required
                  value={tenantDraft.name}
                  onChange={(event) =>
                    setTenantDraft((current) => ({ ...current, name: event.target.value }))
                  }
                />
              </FieldLabel>
              <FieldLabel className="block">
                <TextInput
                  type="checkbox"
                  disabled={tenantDraft.id === "red"}
                  checked={tenantDraft.id === "red" || tenantDraft.enabled}
                  onChange={(event) =>
                    setTenantDraft((current) => ({ ...current, enabled: event.target.checked }))
                  }
                />{" "}
                Enabled
              </FieldLabel>
              <div className="flex gap-3">
                <Button type="submit" disabled={busy}>
                  Save organization
                </Button>
                {editingTenant && (
                  <Button variant="secondary" type="button" disabled={busy} onClick={() => setTenantDraft(emptyTenant)}>
                    Cancel
                  </Button>
                )}
              </div>
            </form>

            <form className="space-y-4 rounded border border-elevation-base-border p-4" onSubmit={saveBinding}>
              <SectionTitle>
                {editingBinding ? "Edit identity binding" : "Add identity binding"}
              </SectionTitle>
              <FieldLabel className="block">
                Binding ID
                <TextInput
                  required
                  disabled={editingBinding}
                  value={bindingDraft.id}
                  onChange={(event) =>
                    setBindingDraft((current) => ({ ...current, id: event.target.value }))
                  }
                />
              </FieldLabel>
              {editingBinding ? (
                <FieldLabel className="block">
                  Canonical subject
                  <TextInput readOnly value={bindingDraft.storedSubject} />
                </FieldLabel>
              ) : (
                <>
                  <FieldLabel className="block">
                    OIDC issuer
                    <TextInput
                      type="url"
                      required
                      value={bindingDraft.issuer}
                      onChange={(event) =>
                        setBindingDraft((current) => ({ ...current, issuer: event.target.value }))
                      }
                    />
                  </FieldLabel>
                  <FieldLabel className="block">
                    OIDC subject
                    <TextInput
                      required
                      value={bindingDraft.oidcSubject}
                      onChange={(event) =>
                        setBindingDraft((current) => ({
                          ...current,
                          oidcSubject: event.target.value,
                        }))
                      }
                    />
                  </FieldLabel>
                </>
              )}
              <FieldLabel className="block">
                Organization
                <SelectField
                  required
                  value={bindingDraft.tenantId}
                  onChange={(event) =>
                    setBindingDraft((current) => ({ ...current, tenantId: event.target.value }))
                  }
                >
                  {tenants
                    .filter((tenant) => tenant.enabled)
                    .map((tenant) => (
                      <option key={tenant.id} value={tenant.id}>
                        {tenant.name} ({tenant.id})
                      </option>
                    ))}
                </SelectField>
              </FieldLabel>
              <FieldLabel className="block">
                Role
                <SelectField
                  value={bindingDraft.role}
                  onChange={(event) =>
                    setBindingDraft((current) => ({
                      ...current,
                      role: event.target.value as RustIdentityRole,
                    }))
                  }
                >
                  <option value="tenant-admin">Tenant administrator</option>
                  <option value="issuer">API-key issuer</option>
                  <option value="user">Member (read-only)</option>
                  <option value="admin">Global administrator</option>
                </SelectField>
              </FieldLabel>
              <FieldLabel className="block">
                <TextInput
                  type="checkbox"
                  checked={bindingDraft.enabled}
                  onChange={(event) =>
                    setBindingDraft((current) => ({ ...current, enabled: event.target.checked }))
                  }
                />{" "}
                Enabled
              </FieldLabel>
              <div className="flex gap-3">
                <Button type="submit" disabled={busy || tenants.length === 0}>
                  Save identity binding
                </Button>
                {editingBinding && (
                  <Button variant="secondary"
                    type="button"
                    disabled={busy}
                    onClick={() => setBindingDraft(emptyBinding)}
                  >
                    Cancel
                  </Button>
                )}
              </div>
            </form>
          </div>

          <div className="space-y-3">
            <SectionTitle>Organizations</SectionTitle>
            {tenants.length === 0 ? (
              <p>No organizations configured.</p>
            ) : (
              <div className="overflow-x-auto">
                <DataTable className="w-full border-collapse text-left">
                  <TableHeader>
                    <TableRow>
                      <TableHeading className="border-b border-elevation-base-border p-2">Name</TableHeading>
                      <TableHeading className="border-b border-elevation-base-border p-2">ID</TableHeading>
                      <TableHeading className="border-b border-elevation-base-border p-2">Slug</TableHeading>
                      <TableHeading className="border-b border-elevation-base-border p-2">Status</TableHeading>
                      <TableHeading className="border-b border-elevation-base-border p-2">Action</TableHeading>
                    </TableRow>
                  </TableHeader>
                  <tbody>
                    {tenants.map((tenant) => (
                      <TableRow key={tenant.id}>
                        <TableCell className="border-b border-elevation-base-border p-2">{tenant.name}</TableCell>
                        <TableCell className="border-b border-elevation-base-border p-2">{tenant.id}</TableCell>
                        <TableCell className="border-b border-elevation-base-border p-2">{tenant.slug}</TableCell>
                        <TableCell className="border-b border-elevation-base-border p-2">
                          {tenant.enabled ? "Enabled" : "Disabled"}
                        </TableCell>
                        <TableCell className="border-b border-elevation-base-border p-2">
                          <Button variant="secondary"
                            type="button"
                            disabled={busy}
                            onClick={() =>
                              setTenantDraft({
                                id: tenant.id,
                                slug: tenant.slug,
                                name: tenant.name,
                                enabled: tenant.enabled,
                              })
                            }
                          >
                            Edit
                          </Button>
                        </TableCell>
                      </TableRow>
                    ))}
                  </tbody>
                </DataTable>
              </div>
            )}
          </div>

          <TenantAccess tenants={tenants} />

          <div className="space-y-3">
            <SectionTitle>OIDC identity bindings</SectionTitle>
            {bindings.length === 0 ? (
              <p>No identity bindings configured.</p>
            ) : (
              <div className="overflow-x-auto">
                <DataTable className="w-full border-collapse text-left">
                  <TableHeader>
                    <TableRow>
                      <TableHeading className="border-b border-elevation-base-border p-2">ID</TableHeading>
                      <TableHeading className="border-b border-elevation-base-border p-2">Subject</TableHeading>
                      <TableHeading className="border-b border-elevation-base-border p-2">Organization</TableHeading>
                      <TableHeading className="border-b border-elevation-base-border p-2">Role</TableHeading>
                      <TableHeading className="border-b border-elevation-base-border p-2">Status</TableHeading>
                      <TableHeading className="border-b border-elevation-base-border p-2">Actions</TableHeading>
                    </TableRow>
                  </TableHeader>
                  <tbody>
                    {bindings.map((binding) => (
                      <TableRow key={binding.id}>
                        <TableCell className="border-b border-elevation-base-border p-2">{binding.id}</TableCell>
                        <TableCell className="max-w-sm break-all border-b border-elevation-base-border p-2">
                          {binding.subject}
                        </TableCell>
                        <TableCell className="border-b border-elevation-base-border p-2">{binding.tenant_id}</TableCell>
                        <TableCell className="border-b border-elevation-base-border p-2">{binding.role}</TableCell>
                        <TableCell className="border-b border-elevation-base-border p-2">
                          {binding.enabled ? "Enabled" : "Disabled"}
                        </TableCell>
                        <TableCell className="border-b border-elevation-base-border p-2">
                          <div className="flex gap-3">
                            <Button variant="secondary"
                              type="button"
                              disabled={busy}
                              onClick={() =>
                                setBindingDraft({
                                  id: binding.id,
                                  issuer: "",
                                  oidcSubject: "",
                                  storedSubject: binding.subject,
                                  tenantId: binding.tenant_id,
                                  role: binding.role,
                                  enabled: binding.enabled,
                                })
                              }
                            >
                              Edit
                            </Button>
                            <Button variant="secondary"
                              type="button"
                              disabled={busy}
                              onClick={() => void removeBinding(binding)}
                            >
                              Delete
                            </Button>
                          </div>
                        </TableCell>
                      </TableRow>
                    ))}
                  </tbody>
                </DataTable>
              </div>
            )}
          </div>
        </>
      )}
    </section>
  );
}
