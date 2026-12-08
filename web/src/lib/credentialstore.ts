type PasswordCredentialCtor = new (data: { id: string; password: string; name: string }) => Credential;

/**
 * Offers a successful sign-in to the browser's password manager. The sign-in forms submit with
 * `fetch`, so the browser never sees a form submission; where the Credential Management API has
 * `PasswordCredential` (Chromium) this asks it to save the entry. Elsewhere it does nothing. It never
 * throws, never logs, and never keeps the password.
 */
export async function offerCredentialSave(id: string, password: string, name: string): Promise<void> {
  try {
    const Ctor = (globalThis as { PasswordCredential?: PasswordCredentialCtor }).PasswordCredential;
    const store = typeof navigator !== 'undefined' ? navigator.credentials?.store : undefined;
    if (!Ctor || typeof store !== 'function' || !id || !password) return;
    await navigator.credentials.store(new Ctor({ id, password, name }));
  } catch {
    // Declined, unsupported, or blocked by policy: signing in has worked either way.
  }
}
