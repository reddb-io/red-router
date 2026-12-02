import { useCallback, useEffect, useState, type FormEvent } from "react";
import type { RustTenant } from "./api/browserClient";
import {
  createTenantUser,
  deleteTenantUser,
  getTenantProfile,
  inviteTenantUser,
  listAccessUsers,
  saveTenantProfile,
  updateTenantUser,
  type AccessUser,
  type TenantProfile,
  type TenantRole,
} from "./api/tenantAccess";

const fieldClass = "w-full rounded border border-border bg-surface px-3 py-2 text-text-main";
const cellClass = "border-b border-border p-2";

function message(cause: unknown, fallback: string) {
  return cause instanceof Error ? cause.message : fallback;
}

type MetadataField = { name: string; value: string };

function fetchAccess(tenantId: string): Promise<[AccessUser[], TenantProfile]> {
  return Promise.all([listAccessUsers(tenantId), getTenantProfile(tenantId)]);
}

/** Tenant users, ownership and contacts (legacy tenant access and users pages). */
export default function TenantAccess({ tenants }: { tenants: RustTenant[] }) {
  const [tenantId, setTenantId] = useState(tenants[0]?.id ?? "");
  const [users, setUsers] = useState<AccessUser[]>([]);
  const [profile, setProfile] = useState<TenantProfile | null>(null);
  const [fields, setFields] = useState<MetadataField[]>([]);
  const [draft, setDraft] = useState({ email: "", displayName: "", role: "user" as TenantRole });
  const [invitation, setInvitation] = useState("");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const [notice, setNotice] = useState("");

  const show = useCallback(([nextUsers, nextProfile]: [AccessUser[], TenantProfile]) => {
    setError("");
    setUsers(nextUsers);
    setProfile(nextProfile);
    setFields(Object.entries(nextProfile.metadata).map(([name, value]) => ({ name, value })));
  }, []);

  useEffect(() => {
    if (!tenantId) return;
    let active = true;
    fetchAccess(tenantId)
      .then((access) => {
        if (active) show(access);
      })
      .catch((cause) => {
        if (active) setError(message(cause, "Could not load tenant access."));
      });
    return () => {
      active = false;
    };
  }, [tenantId, show]);

  function selectTenant(id: string) {
    setInvitation("");
    setNotice("");
    setTenantId(id);
  }

  async function run(action: () => Promise<string>) {
    setBusy(true);
    setError("");
    setNotice("");
    try {
      setNotice(await action());
      show(await fetchAccess(tenantId));
    } catch (cause) {
      setError(message(cause, "The change was not saved."));
    } finally {
      setBusy(false);
    }
  }

  function addUser(event: FormEvent<HTMLFormElement>) {
    event.preventDefault();
    void run(async () => {
      const user = await createTenantUser(tenantId, {
        email: draft.email.trim(),
        displayName: draft.displayName.trim() || undefined,
        role: draft.role,
      });
      setDraft({ email: "", displayName: "", role: "user" });
      return `User ${user.email} added.`;
    });
  }

  function saveProfile(event: FormEvent<HTMLFormElement>) {
    event.preventDefault();
    if (!profile) return;
    const names = fields.map((field) => field.name.trim());
    if (names.some((name) => !name) || new Set(names).size !== names.length) {
      setError("Metadata names must be unique and nonempty.");
      return;
    }
    void run(async () => {
      await saveTenantProfile(tenantId, {
        ...profile,
        metadata: Object.fromEntries(fields.map((field) => [field.name.trim(), field.value])),
      });
      return "Tenant profile saved.";
    });
  }

  if (tenants.length === 0) return null;
  const owners = users.filter((user) => user.role === "admin" && !user.disabled);

  return (
    <div className="space-y-4">
      <h2 className="text-lg font-semibold">Tenant users and ownership</h2>
      <label className="block max-w-sm">
        Organization
        <select
          className={fieldClass}
          value={tenantId}
          onChange={(event) => selectTenant(event.target.value)}
        >
          {tenants.map((tenant) => (
            <option key={tenant.id} value={tenant.id}>
              {tenant.name} ({tenant.id})
            </option>
          ))}
        </select>
      </label>
      {error && (
        <p role="alert" className="text-error">
          {error}
        </p>
      )}
      {notice && <p role="status">{notice}</p>}
      {invitation && (
        <p className="break-all">
          Invitation token (shown once; share it manually): <code>{invitation}</code>
        </p>
      )}

      <div className="overflow-x-auto">
        <table className="w-full border-collapse text-left">
          <thead>
            <tr>
              <th className={cellClass}>E-mail</th>
              <th className={cellClass}>Name</th>
              <th className={cellClass}>Role</th>
              <th className={cellClass}>Status</th>
              <th className={cellClass}>Last sign-in</th>
              <th className={cellClass}>Actions</th>
            </tr>
          </thead>
          <tbody>
            {users.length === 0 ? (
              <tr>
                <td className={cellClass} colSpan={6}>
                  No users in this organization.
                </td>
              </tr>
            ) : (
              users.map((user) => (
                <tr key={user.id}>
                  <td className={cellClass}>{user.email}</td>
                  <td className={cellClass}>{user.displayName ?? ""}</td>
                  <td className={cellClass}>
                    {user.isOwner ? "Owner" : user.role === "admin" ? "Admin" : "User"}
                  </td>
                  <td className={cellClass}>{user.disabled ? "Disabled" : "Active"}</td>
                  <td className={cellClass}>{user.lastLoginAt ?? "Never"}</td>
                  <td className={cellClass}>
                    <div className="flex flex-wrap gap-3">
                      <button
                        type="button"
                        disabled={busy || user.isOwner}
                        onClick={() =>
                          void run(async () => {
                            const role = user.role === "admin" ? "user" : "admin";
                            await updateTenantUser(tenantId, user.id, { role });
                            return `${user.email} is now ${role === "admin" ? "an admin" : "a user"}.`;
                          })
                        }
                      >
                        {user.role === "admin" ? "Make user" : "Make admin"}
                      </button>
                      <button
                        type="button"
                        disabled={busy || user.isOwner}
                        onClick={() =>
                          void run(async () => {
                            await updateTenantUser(tenantId, user.id, {
                              disabled: !user.disabled,
                            });
                            return `${user.email} ${user.disabled ? "enabled" : "disabled"}.`;
                          })
                        }
                      >
                        {user.disabled ? "Enable" : "Disable"}
                      </button>
                      <button
                        type="button"
                        disabled={busy || user.disabled}
                        onClick={() =>
                          void run(async () => {
                            const invite = await inviteTenantUser(tenantId, user.id);
                            setInvitation(invite.token);
                            return `Invitation for ${user.email} expires ${invite.expiresAt}.`;
                          })
                        }
                      >
                        Invite
                      </button>
                      <button
                        type="button"
                        disabled={busy || user.isOwner}
                        onClick={() => {
                          if (!window.confirm(`Remove ${user.email}?`)) return;
                          void run(async () => {
                            await deleteTenantUser(tenantId, user.id);
                            return `${user.email} removed.`;
                          });
                        }}
                      >
                        Remove
                      </button>
                    </div>
                  </td>
                </tr>
              ))
            )}
          </tbody>
        </table>
      </div>

      <div className="grid gap-6 lg:grid-cols-2">
        <form className="space-y-4 rounded border border-border p-4" onSubmit={addUser}>
          <h3 className="font-semibold">Add user</h3>
          <label className="block">
            E-mail
            <input
              className={fieldClass}
              type="email"
              required
              maxLength={254}
              value={draft.email}
              onChange={(event) => setDraft({ ...draft, email: event.target.value })}
            />
          </label>
          <label className="block">
            Display name
            <input
              className={fieldClass}
              maxLength={80}
              value={draft.displayName}
              onChange={(event) => setDraft({ ...draft, displayName: event.target.value })}
            />
          </label>
          <label className="block">
            Role
            <select
              className={fieldClass}
              value={draft.role}
              onChange={(event) => setDraft({ ...draft, role: event.target.value as TenantRole })}
            >
              <option value="user">User</option>
              <option value="admin">Admin</option>
            </select>
          </label>
          <button type="submit" disabled={busy || !tenantId}>
            Add user
          </button>
        </form>

        {profile && (
          <form className="space-y-4 rounded border border-border p-4" onSubmit={saveProfile}>
            <h3 className="font-semibold">Ownership and contacts</h3>
            <p className="text-text-muted">
              The owner is an active admin of this organization; ownership never grants
              instance-wide access, and the owner cannot be demoted, disabled or removed until
              ownership moves.
            </p>
            <label className="block">
              Tenant owner
              <select
                className={fieldClass}
                value={profile.ownerUserId ?? ""}
                onChange={(event) =>
                  setProfile({ ...profile, ownerUserId: event.target.value || null })
                }
              >
                <option value="">No owner assigned</option>
                {owners.map((user) => (
                  <option key={user.id} value={user.id}>
                    {user.email}
                  </option>
                ))}
              </select>
            </label>
            {(
              [
                ["ownerEmail", "Owner contact e-mail"],
                ["technicalEmail", "Technical contact e-mail"],
                ["billingEmail", "Billing contact e-mail"],
              ] as const
            ).map(([key, label]) => (
              <label key={key} className="block">
                {label}
                <input
                  className={fieldClass}
                  type="email"
                  maxLength={254}
                  value={profile[key]}
                  onChange={(event) => setProfile({ ...profile, [key]: event.target.value })}
                />
              </label>
            ))}
            <label className="block">
              Description
              <input
                className={fieldClass}
                maxLength={2000}
                value={profile.description}
                onChange={(event) => setProfile({ ...profile, description: event.target.value })}
              />
            </label>
            <fieldset className="space-y-2">
              <legend>Metadata</legend>
              {fields.map((field, index) => (
                <div key={index} className="flex gap-2">
                  <input
                    className={fieldClass}
                    aria-label={`Field ${index + 1} name`}
                    maxLength={80}
                    required
                    value={field.name}
                    onChange={(event) =>
                      setFields(
                        fields.map((value, at) =>
                          at === index ? { ...value, name: event.target.value } : value
                        )
                      )
                    }
                  />
                  <input
                    className={fieldClass}
                    aria-label={`Field ${index + 1} value`}
                    maxLength={500}
                    value={field.value}
                    onChange={(event) =>
                      setFields(
                        fields.map((value, at) =>
                          at === index ? { ...value, value: event.target.value } : value
                        )
                      )
                    }
                  />
                  <button
                    type="button"
                    onClick={() => setFields(fields.filter((_, at) => at !== index))}
                  >
                    Remove
                  </button>
                </div>
              ))}
              <button
                type="button"
                disabled={fields.length >= 20}
                onClick={() => setFields([...fields, { name: "", value: "" }])}
              >
                Add metadata field
              </button>
            </fieldset>
            <button type="submit" disabled={busy}>
              Save profile
            </button>
          </form>
        )}
      </div>
    </div>
  );
}
