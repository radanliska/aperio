import { afterEach, describe, expect, it } from 'vitest';
import { loadManualForm, saveManualForm } from './prefs';
import { storage } from './storage';

afterEach(() => storage.remove('ap.manualConnect'));

describe('the Connect form memory', () => {
  it('starts with the default account check', () => {
    expect(loadManualForm().account_check).toBe('authenticate');
  });

  it('remembers the account check with the form', () => {
    saveManualForm({ url: 'https://es:9200', insecure: false, ca_bundle: '', account_check: 'root' });
    expect(loadManualForm()).toEqual({ url: 'https://es:9200', insecure: false, ca_bundle: '', account_check: 'root' });
  });

  it('ignores a form saved before the choice existed or with an unknown value', () => {
    storage.setJson('ap.manualConnect', { url: 'https://old:9200', insecure: true, ca_bundle: '' });
    expect(loadManualForm().account_check).toBe('authenticate');
    storage.setJson('ap.manualConnect', { url: 'x', account_check: 'bogus' });
    expect(loadManualForm().account_check).toBe('authenticate');
  });
});
