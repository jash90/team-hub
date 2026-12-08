// What a person may send on a pull request's page, said before they try: the same refusals the
// server gives (`modules/github/src/replies.rs`), in its own words, for the page to translate.
// Kept free of JSX and aliased imports so that `npm test` can read it.

type Pull = { state: 'open' | 'closed' | 'merged'; author: string | null };

/**
 * Why an approval or a request for changes cannot be sent, or null when it can: only on an open
 * pull request, and never on one the person opened themselves (`login`, compared without case).
 */
export function whyNoVerdict(pr: Pull, login: string | null): string | null {
  if (pr.state !== 'open') {
    return 'Only an open pull request can be approved or have changes requested';
  }

  if (login !== null && pr.author !== null && pr.author.toLowerCase() === login.toLowerCase()) {
    return 'You cannot approve your own pull request';
  }

  return null;
}
