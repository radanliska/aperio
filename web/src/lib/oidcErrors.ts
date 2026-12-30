/**
 * What the login screen says when a single sign-on attempt came back with `#/login?error=<code>`.
 * The codes are the stable ones of the server (`docs/CONFIGURATION.md`, "Single sign-on error
 * codes"); the server log carries the same code with the detail that is not safe to show here.
 * A code that is not listed gets the generic message, so an older web app still works with a
 * newer server.
 */

export interface OidcErrorText {
  /** One short sentence: what happened. */
  title: string;
  /** One line: what to do or check. */
  hint: string;
}

export const OIDC_ERRORS: Record<string, OidcErrorText> = {
  discovery_failed: {
    title: 'The sign-in service could not be read.',
    hint: 'Ask an administrator to check auth.oidc.issuer and that the provider answers from the Aperio server.',
  },
  issuer_mismatch: {
    title: 'The sign-in service is not the one Aperio is set up for.',
    hint: 'An administrator has to copy auth.oidc.issuer exactly as the provider announces it (Entra ID v1 versus v2, trailing slash).',
  },
  token_exchange_failed: {
    title: 'The provider refused to complete the sign-in.',
    hint: 'An administrator should check the client id and secret and that the client allows the authorization code flow with PKCE. Try again from this page.',
  },
  invalid_signature: {
    title: 'The sign-in answer could not be verified.',
    hint: 'The signature does not match the provider’s keys. Try again; if it repeats, an administrator should check the provider’s key set.',
  },
  invalid_token: {
    title: 'The sign-in answer is not valid.',
    hint: 'The identity token is malformed, uses an unsupported algorithm, or lacks a required claim. An administrator should check the provider settings.',
  },
  audience_mismatch: {
    title: 'The sign-in answer was issued for another application.',
    hint: 'An administrator should check that auth.oidc.client_id is the client registered for Aperio.',
  },
  nonce_mismatch: {
    title: 'The sign-in answer does not belong to this attempt.',
    hint: 'Start again from this page.',
  },
  state_mismatch: {
    title: 'The sign-in could not be matched to this browser.',
    hint: 'Start again from this page. Keep cookies enabled and use one address for Aperio from start to finish.',
  },
  expired_token: {
    title: 'The sign-in answer has already expired.',
    hint: 'Try again. If it repeats, the clock of the Aperio server is ahead of the provider’s: an administrator should check the server time.',
  },
  clock_skew: {
    title: 'The clocks of Aperio and the provider differ too much.',
    hint: 'An administrator should fix the time on the Aperio server (NTP) or raise auth.oidc.clock_skew_secs slightly.',
  },
  missing_username_claim: {
    title: 'The provider did not tell Aperio who you are.',
    hint: 'The identity token has no usable user name. An administrator should set auth.oidc.username_claim or the requested scopes.',
  },
  missing_groups_claim: {
    title: 'The provider did not send your groups.',
    hint: 'Access is limited to groups, but the provider sent too many groups for the identity token. An administrator should assign groups to the application or use app roles.',
  },
  not_in_allowed_groups: {
    title: 'You are not allowed to sign in to Aperio.',
    hint: 'Your account is not in a group that has access. Ask an administrator to add you. If everybody is refused, an administrator should check auth.oidc.groups_claim and the groups mapper.',
  },
  redirect_uri_mismatch: {
    title: 'The provider does not accept this application’s address.',
    hint: 'An administrator should register <Aperio address>/api/auth/oidc/callback as a redirect URI of the client.',
  },
  idp_unreachable_tls: {
    title: 'The Aperio server does not trust the provider’s certificate.',
    hint: 'An administrator should add the provider’s CA with auth.oidc.ca_file.',
  },
  idp_unreachable: {
    title: 'The Aperio server could not reach the provider.',
    hint: 'Try again shortly. If it repeats, an administrator should check the network and the issuer URL.',
  },
  access_denied: {
    title: 'The sign-in was cancelled or denied.',
    hint: 'Try again from this page, or ask an administrator if you should have access.',
  },
  idp_error: {
    title: 'The provider reported an error.',
    hint: 'Try again. If it repeats, an administrator can find the provider’s error code in the Aperio log.',
  },
  bad_callback: {
    title: 'The provider’s answer was incomplete.',
    hint: 'Start again from this page.',
  },
};

const GENERIC: OidcErrorText = {
  title: 'The sign-in did not work.',
  hint: 'Try again. If it repeats, an administrator can find the reason in the Aperio log.',
};

/** Only a code of the shape the server uses ever gets shown or looked up. */
export function parseOidcErrorCode(raw: string | null | undefined): string | undefined {
  return raw && /^[a-z_]{1,40}$/.test(raw) ? raw : undefined;
}

export function oidcErrorText(code: string): OidcErrorText & { code: string } {
  return { code, ...(OIDC_ERRORS[code] ?? GENERIC) };
}
