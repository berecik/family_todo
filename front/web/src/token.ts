// Where the session's token is kept between page loads. A browser has no secure storage as a
// phone has: sessionStorage keeps the token for this tab only and forgets it when the tab
// closes, which bounds what a stolen copy is worth. (A cookie the script cannot read would be
// stronger; the service's first API takes a bearer token only.)
const KEY = "family-todo.token";

export const tokenStore = {
  read(): string | null {
    try {
      return window.sessionStorage.getItem(KEY);
    } catch {
      return null;
    }
  },
  write(token: string): void {
    try {
      window.sessionStorage.setItem(KEY, token);
    } catch {
      // storage refused (private mode): the session lasts until the page is left
    }
  },
  clear(): void {
    try {
      window.sessionStorage.removeItem(KEY);
    } catch {
      // nothing was kept
    }
  },
};
