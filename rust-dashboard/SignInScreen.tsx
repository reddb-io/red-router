import { useState, type FormEvent } from "react";
import { Card } from "@reddb-io/design-system/base";
import { heroSection } from "@reddb-io/design-system/marketing/recipes";
import { pageHeading } from "@reddb-io/design-system/app/recipes";
import { createRustAdminSession, setUpRustAdmin, type RustAuthConfig } from "./api/browserClient";
import { redRouterLogo } from "./brand";
import { Button, Feedback, FieldLabel, TextInput } from "./components";

const introduction = heroSection();
const heading = pageHeading();
const primaryAction = "min-h-11 bg-on-primary text-primary focus-visible:ring-on-primary";
const secondaryAction =
  "min-h-11 border-on-primary text-on-primary hover:border-on-primary focus-visible:ring-on-primary";
const passwordField = "min-h-11 text-base focus-visible:ring-on-primary sm:text-sm";

export function SignInScreen({
  config,
  onSignedIn,
}: {
  config: RustAuthConfig;
  onSignedIn: () => void;
}) {
  const [adminKey, setAdminKey] = useState("");
  const [confirmation, setConfirmation] = useState("");
  const [signingIn, setSigningIn] = useState(false);
  const setup = config.local_setup_required === true;
  const [error, setError] = useState("");

  const signIn = async (event: FormEvent<HTMLFormElement>) => {
    event.preventDefault();
    setError("");
    if (setup && adminKey !== confirmation) {
      setError("The passwords do not match.");
      return;
    }
    setSigningIn(true);
    try {
      await (setup ? setUpRustAdmin(adminKey) : createRustAdminSession(adminKey));
      onSignedIn();
    } catch (cause) {
      setError(cause instanceof Error ? cause.message : "Unable to sign in.");
    } finally {
      setSigningIn(false);
    }
  };

  return (
    <main className="grid min-h-dvh place-items-center bg-elevation-sunken-surface px-4 py-6 sm:px-8">
      <div className="grid w-full max-w-[54rem] gap-4 md:grid-cols-[1fr_1.08fr]">
        <Card
          role="region"
          aria-labelledby="login-product"
          padding="none"
          className="min-w-0 p-6 sm:p-8 md:p-10 [&_[data-card-body]]:flex [&_[data-card-body]]:flex-col [&_[data-card-body]]:justify-between [&_[data-card-body]]:gap-8 md:[&_[data-card-body]]:min-h-[20rem]"
        >
          <img
            src={redRouterLogo}
            width={56}
            height={56}
            alt=""
            className="relative z-10 size-14 shrink-0"
          />
          <div className={introduction.content({ class: "mx-0 text-left" })}>
            <h1 id="login-product" className={introduction.headline({ class: "md:text-4xl" })}>
              RedRouter
            </h1>
            <p className={introduction.lede({ class: "mt-3 max-w-[23ch] text-base" })}>
              Manage model providers, routing, and API keys in one place.
            </p>
          </div>
        </Card>

        <Card
          role="region"
          aria-labelledby="login-heading"
          raised
          padding="none"
          className="min-w-0 justify-center bg-primary text-on-primary [&_[data-card-body]]:text-on-primary [&_[data-card-body]]:flex-none p-6 sm:p-8 md:p-10"
        >
          <h2 id="login-heading" className={heading.title({ class: "text-on-primary" })}>
            {setup ? "Set up RedRouter" : "Sign in"}
          </h2>
          <div className="mt-6 grid gap-4">
            {config.password_login || setup ? (
              <form className="grid gap-5" onSubmit={signIn}>
                <div className="grid gap-2">
                  <FieldLabel className="text-sm font-medium" htmlFor="admin-key">
                    {setup ? "Administrator password" : "Administrator key"}
                  </FieldLabel>
                  <TextInput
                    id="admin-key"
                    className={passwordField}
                    type="password"
                    autoComplete={setup ? "new-password" : "current-password"}
                    aria-describedby={error ? "admin-key-hint admin-key-error" : "admin-key-hint"}
                    aria-invalid={error ? true : undefined}
                    required
                    value={adminKey}
                    onChange={(event) => {
                      setAdminKey(event.target.value);
                      setError("");
                    }}
                  />
                  <p id="admin-key-hint" className="text-sm">
                    {setup
                      ? "Choose the password you’ll use to access this dashboard."
                      : "Paste the full RedRouter administrator key."}
                  </p>
                  {error && (
                    <Feedback as="p" id="admin-key-error" role="alert">
                      {error}
                    </Feedback>
                  )}
                </div>
                {setup && (
                  <div className="grid gap-2">
                    <FieldLabel className="text-sm font-medium" htmlFor="admin-confirmation">
                      Confirm password
                    </FieldLabel>
                    <TextInput
                      id="admin-confirmation"
                      type="password"
                      autoComplete="new-password"
                      className={passwordField}
                      required
                      value={confirmation}
                      onChange={(event) => {
                        setConfirmation(event.target.value);
                        setError("");
                      }}
                    />
                  </div>
                )}
                <Button
                  className={primaryAction}
                  type="submit"
                  size="lg"
                  fullWidth
                  loading={signingIn}
                >
                  {setup
                    ? signingIn
                      ? "Setting up…"
                      : "Create administrator password"
                    : signingIn
                      ? "Signing in…"
                      : "Sign in locally"}
                </Button>
              </form>
            ) : null}
            {!setup && config.oidc_browser_login ? (
              <Button
                variant={config.password_login ? "secondary" : "primary"}
                size="lg"
                fullWidth
                className={config.password_login ? secondaryAction : primaryAction}
                onClick={() => window.location.assign("/api/auth/oidc/login")}
              >
                Sign in with OpenID Connect
              </Button>
            ) : null}
            {!setup && !config.password_login && !config.oidc_browser_login && (
              <p className="text-sm">Configure a management login to use this dashboard.</p>
            )}
          </div>
        </Card>
      </div>
    </main>
  );
}
