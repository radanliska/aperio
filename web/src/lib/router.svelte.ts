import { parseHash, type Route } from './route';

class Router {
  route = $state.raw<Route>(parseHash(typeof location === 'undefined' ? '' : location.hash));

  constructor() {
    if (typeof window !== 'undefined') {
      window.addEventListener('hashchange', () => {
        this.route = parseHash(location.hash);
      });
    }
  }

  get hash(): string {
    return typeof location === 'undefined' ? '' : location.hash;
  }
}

export const router = new Router();

/** Navigates to a hash route (`#/...`). `replace` does not add a history entry. */
export function navigate(hash: string, replace = false): void {
  if (replace) {
    history.replaceState(null, '', hash);
    router.route = parseHash(location.hash);
  } else {
    location.hash = hash;
  }
}
