import { afterEach, describe, expect, it, vi } from 'vitest';
import { offerCredentialSave } from './credentialstore';

const g = globalThis as Record<string, unknown>;

afterEach(() => {
  delete g['PasswordCredential'];
  vi.unstubAllGlobals();
});

function stubNavigator(store: unknown) {
  vi.stubGlobal('navigator', { credentials: { store } });
}

describe('offerCredentialSave', () => {
  it('stores a PasswordCredential with the username as typed and the label as name', async () => {
    const made: unknown[] = [];
    g['PasswordCredential'] = class {
      constructor(data: unknown) {
        made.push(data);
      }
    };
    const store = vi.fn().mockResolvedValue(undefined);
    stubNavigator(store);
    await offerCredentialSave(' Alice ', 'secret', 'prod');
    expect(made).toEqual([{ id: ' Alice ', password: 'secret', name: 'prod' }]);
    expect(store).toHaveBeenCalledTimes(1);
  });

  it('does nothing without PasswordCredential', async () => {
    const store = vi.fn();
    stubNavigator(store);
    await expect(offerCredentialSave('a', 'b', 'c')).resolves.toBeUndefined();
    expect(store).not.toHaveBeenCalled();
  });

  it('does nothing without navigator.credentials', async () => {
    g['PasswordCredential'] = class {};
    vi.stubGlobal('navigator', {});
    await expect(offerCredentialSave('a', 'b', 'c')).resolves.toBeUndefined();
  });

  it('ignores a rejected store and a throwing constructor', async () => {
    g['PasswordCredential'] = class {};
    stubNavigator(vi.fn().mockRejectedValue(new Error('denied')));
    await expect(offerCredentialSave('a', 'b', 'c')).resolves.toBeUndefined();
    g['PasswordCredential'] = class {
      constructor() {
        throw new Error('bad');
      }
    };
    await expect(offerCredentialSave('a', 'b', 'c')).resolves.toBeUndefined();
  });
});
