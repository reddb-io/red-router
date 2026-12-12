import { useDashboardDialogs } from "./DashboardDialogs";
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
import {
  Button,
  DataTable,
  Feedback,
  FieldGroup,
  FieldLabel,
  FieldLegend,
  SectionTitle,
  SelectField,
  TableCell,
  TableHeader,
  TableHeading,
  TableRow,
  TextInput,
} from "./components";
const cellClass = "border-b border-elevation-base-border p-2";

function message(cause: unknown, fallback: string) {
  return cause instanceof Error ? cause.message : fallback;
}

type MetadataField = { name: string; value: string };

function fetchAccess(tenantId: string): Promise<[AccessUser[], TenantProfile]> {
  return Promise.all([listAccessUsers(tenantId), getTenantProfile(tenantId)]);
}

/** Tenant users, ownership and contacts (legacy tenant access and users pages). */
export default function TenantAccess({ tenants }: { tenants: RustTenant[] }) {
  const { askConfirmation } = useDashboardDialogs();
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
      <SectionTitle>Tenant users and ownership</SectionTitle>
      <FieldLabel className="block max-w-sm">
        Organization
        <SelectField
          value={tenantId}
          onChange={(event) => selectTenant(event.target.value)}
        >
          {tenants.map((tenant) => (
            <option key={tenant.id} value={tenant.id}>
              {tenant.name} ({tenant.id})
            </option>
          ))}
        </SelectField>
      </FieldLabel>
      {error && (
        <Feedback as="p" role="alert">
          {error}
        </Feedback>
      )}
      {notice && <p role="status">{notice}</p>}
      {invitation && (
        <p className="break-all">
          Invitation token (shown once; share it manually): <code>{invitation}</code>
        </p>
      )}

      <div className="overflow-x-auto">
        <DataTable className="w-full border-collapse text-left">
          <TableHeader>
            <TableRow>
              <TableHeading className={cellClass}>E-mail</TableHeading>
              <TableHeading className={cellClass}>Name</TableHeading>
              <TableHeading className={cellClass}>Role</TableHeading>
              <TableHeading className={cellClass}>Status</TableHeading>
              <TableHeading className={cellClass}>Last sign-in</TableHeading>
              <TableHeading className={cellClass}>Actions</TableHeading>
            </TableRow>
          </TableHeader>
          <tbody>
            {users.length === 0 ? (
              <TableRow>
                <TableCell className={cellClass} colSpan={6}>
                  No users in this organization.
                </TableCell>
              </TableRow>
            ) : (
              users.map((user) => (
                <TableRow key={user.id}>
                  <TableCell className={cellClass}>{user.email}</TableCell>
                  <TableCell className={cellClass}>{user.displayName ?? ""}</TableCell>
                  <TableCell className={cellClass}>
                    {user.isOwner ? "Owner" : user.role === "admin" ? "Admin" : "User"}
                  </TableCell>
                  <TableCell className={cellClass}>{user.disabled ? "Disabled" : "Active"}</TableCell>
                  <TableCell className={cellClass}>{user.lastLoginAt ?? "Never"}</TableCell>
                  <TableCell className={cellClass}>
                    <div className="flex flex-wrap gap-3">
                      <Button variant="secondary"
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
                      </Button>
                      <Button variant="secondary"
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
                      </Button>
                      <Button variant="secondary"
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
                      </Button>
                      <Button variant="secondary"
                        type="button"
                        disabled={busy || user.isOwner}
                        onClick={async () => {
                          if (!await askConfirmation(`Remove ${user.email}?`)) return;
                          void run(async () => {
                            await deleteTenantUser(tenantId, user.id);
                            return `${user.email} removed.`;
                          });
                        }}
                      >
                        Remove
                      </Button>
                    </div>
                  </TableCell>
                </TableRow>
              ))
            )}
          </tbody>
        </DataTable>
      </div>

      <div className="grid gap-6 lg:grid-cols-2">
        <form className="space-y-4 rounded border border-elevation-base-border p-4" onSubmit={addUser}>
          <SectionTitle as="h3">Add user</SectionTitle>
          <FieldLabel className="block">
            E-mail
            <TextInput
              type="email"
              required
              maxLength={254}
              value={draft.email}
              onChange={(event) => setDraft({ ...draft, email: event.target.value })}
            />
          </FieldLabel>
          <FieldLabel className="block">
            Display name
            <TextInput
              maxLength={80}
              value={draft.displayName}
              onChange={(event) => setDraft({ ...draft, displayName: event.target.value })}
            />
          </FieldLabel>
          <FieldLabel className="block">
            Role
            <SelectField
              value={draft.role}
              onChange={(event) => setDraft({ ...draft, role: event.target.value as TenantRole })}
            >
              <option value="user">User</option>
              <option value="admin">Admin</option>
            </SelectField>
          </FieldLabel>
          <Button type="submit" disabled={busy || !tenantId}>
            Add user
          </Button>
        </form>

        {profile && (
          <form className="space-y-4 rounded border border-elevation-base-border p-4" onSubmit={saveProfile}>
            <SectionTitle as="h3">Ownership and contacts</SectionTitle>
            <p className="text-ink-muted">
              The owner is an active admin of this organization; ownership never grants
              instance-wide access, and the owner cannot be demoted, disabled or removed until
              ownership moves.
            </p>
            <FieldLabel className="block">
              Tenant owner
              <SelectField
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
              </SelectField>
            </FieldLabel>
            {(
              [
                ["ownerEmail", "Owner contact e-mail"],
                ["technicalEmail", "Technical contact e-mail"],
                ["billingEmail", "Billing contact e-mail"],
              ] as const
            ).map(([key, label]) => (
              <FieldLabel key={key} className="block">
                {label}
                <TextInput
                  type="email"
                  maxLength={254}
                  value={profile[key]}
                  onChange={(event) => setProfile({ ...profile, [key]: event.target.value })}
                />
              </FieldLabel>
            ))}
            <FieldLabel className="block">
              Description
              <TextInput
                maxLength={2000}
                value={profile.description}
                onChange={(event) => setProfile({ ...profile, description: event.target.value })}
              />
            </FieldLabel>
            <FieldGroup className="space-y-2">
              <FieldLegend>Metadata</FieldLegend>
              {fields.map((field, index) => (
                <div key={index} className="flex gap-2">
                  <TextInput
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
                  <TextInput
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
                  <Button variant="secondary"
                    type="button"
                    onClick={() => setFields(fields.filter((_, at) => at !== index))}
                  >
                    Remove
                  </Button>
                </div>
              ))}
              <Button variant="secondary"
                type="button"
                disabled={fields.length >= 20}
                onClick={() => setFields([...fields, { name: "", value: "" }])}
              >
                Add metadata field
              </Button>
            </FieldGroup>
            <Button type="submit" disabled={busy}>
              Save profile
            </Button>
          </form>
        )}
      </div>
    </div>
  );
}
