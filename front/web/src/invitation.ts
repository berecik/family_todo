// An invitation link is `<this site>/i/<token>` (the mail Django renders). The token is taken
// from the address when the page starts and the address is replaced at once, so the token stays
// in neither the address bar, the history, nor a Referer; it then lives in memory only (the
// provider keeps it through the sign-in).
const LINK = /^\/i\/([A-Za-z0-9_-]{43})\/?$/;

/** The token of the invitation link this page was opened with, if it was; taken once. */
export function takeLinkToken(): string | null {
  const found = LINK.exec(window.location.pathname);
  if (!found) return null;
  window.history.replaceState(null, "", "/");
  return found[1];
}
