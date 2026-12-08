import {
  afterAll,
  afterEach,
  beforeAll,
  beforeEach,
  describe,
  test,
  type WebFixtures,
} from "@e2e-dev/web";
import { expect } from "e2e";

import { startFakeModel, type FakeModel } from "../support/fake-model.ts";

type Browser = WebFixtures["browser"];
type Json = null | boolean | number | string | Json[] | { [key: string]: Json };
/** One provider's own settings, as `GET` lists them in `providers`. */
type Provider = { id: string; keyConfigured: boolean; apiUrl: string };
/**
 * The top-level `keyConfigured` and `apiUrl` of a `GET` describe the provider chosen, while those
 * of a `PUT` are always Anthropic's: the suite reads and writes Anthropic's entry of `providers`.
 */
type Settings = {
  provider: string;
  providers: Provider[];
  serverKinds: string[];
};
type Run = {
  id: number;
  kind: string;
  proposals?: { result: { keys?: string[]; epicKey?: string } | null }[];
};

/** A call to the API as the signed-in user, from the page: it carries the session and its CSRF token. */
async function call<T>(
  browser: Browser,
  method: string,
  path: string,
  body: Json = null,
): Promise<T> {
  return (await browser.evaluate(
    async (request) => {
      const [method, path, body] = request as [string, string, Json];
      const { csrf } = (await (await fetch("/api/bootstrap")).json()) as {
        csrf: string;
      };
      const response = await fetch(path, {
        method,
        headers: { "content-type": "application/json", "x-csrf-token": csrf },
        body: body === null ? undefined : JSON.stringify(body),
      });

      if (!response.ok) {
        throw new Error(
          `${method} ${path}: ${response.status} ${await response.text()}`,
        );
      }

      return response.status === 204 ? null : ((await response.json()) as Json);
    },
    [method, path, body] as Json,
  )) as T;
}

const SETTINGS = "/api/m/agents/settings";

describe("Issues from a description", { session: "admin" }, () => {
  let model: FakeModel;
  let before: { provider: string; apiUrl: string; serverKinds: string[] } | null = null;

  beforeAll(async () => {
    model = await startFakeModel();
  });

  afterAll(async () => {
    await model.close();
  });

  // The server's agent is pointed at the stand-in model, with a key it never checks, Anthropic is
  // chosen and the kind is switched on. An instance that has a key of its own, of any provider, is
  // left alone: Anthropic's would be lost, and runs would stop going to the provider chosen.
  beforeEach(async ({ app, browser }) => {
    await app.open("/");
    const settings = await call<Settings>(browser, "GET", SETTINGS);
    const anthropic = settings.providers.find(
      (provider) => provider.id === "anthropic",
    );
    test.skip(
      !anthropic || settings.providers.some((provider) => provider.keyConfigured),
      "the instance has a model key of its own, which the suite would replace",
    );

    before = {
      provider: settings.provider,
      apiUrl: anthropic?.apiUrl ?? "",
      serverKinds: settings.serverKinds,
    };
    await call(browser, "PUT", SETTINGS, {
      provider: "anthropic",
      providers: [{ id: "anthropic", apiKey: "sk-e2e", apiUrl: model.url }],
      serverKinds: [...new Set([...settings.serverKinds, "intake"])],
    });
  });

  afterEach(async ({ browser }) => {
    if (before) {
      await call(browser, "PUT", SETTINGS, {
        provider: before.provider,
        providers: [
          { id: "anthropic", clearApiKey: true, apiUrl: before.apiUrl },
        ],
        serverKinds: before.serverKinds,
      });
      before = null;
    }
  });

  test("a description becomes an epic with its issues, changed before they are made", async ({
    app,
    screen,
    browser,
  }) => {
    const stamp = `e2e-${Date.now()}`;

    await app.open("/p/WEB/backlog");
    await screen.getByRole("banner").getByRole("button", "Create").tap();
    const dialog = screen.getByRole("dialog", "Create issue");
    await dialog.getByRole("tab", "Describe it for the agent").tap();
    await dialog
      .getByRole("textbox", /^What needs doing\?/)
      .fill(
        `Reports should be exported as CSV, PDF and on a schedule. ${stamp}`,
      );
    await dialog.getByRole("button", "Hand to the agent").tap();

    // The run is shown as it goes, and ends with the proposal to change and approve.
    await expect(dialog.getByRole("textbox", "The epic’s summary")).toHaveValue(
      `Report exports ${stamp}`,
      { timeout: 30_000 },
    );
    await expect(dialog.getByRole("textbox", "Issue 3")).toHaveValue(
      `Schedule a report ${stamp}`,
    );
    await dialog.getByRole("button", "Leave this issue out").nth(2).tap();
    await expect(dialog.getByRole("textbox", "Issue 3")).toHaveCount(0);
    await dialog.getByRole("button", "Approve").tap();
    await expect(dialog.getByText("Approved by", { exact: false })).toBeVisible(
      { timeout: 30_000 },
    );

    // What was approved is what was made: the epic and the two issues left, under it.
    const runs = await call<Run[]>(
      browser,
      "GET",
      "/api/m/agents/runs?project=WEB&mine=true&limit=5",
    );
    const run = await call<Run>(
      browser,
      "GET",
      `/api/m/agents/runs/${runs.find((candidate) => candidate.kind === "intake")?.id}`,
    );
    const result = run.proposals?.[0]?.result;
    expect(result?.keys).toHaveLength(2);

    await app.open(`/issue/${result?.epicKey}`);
    await expect(screen.getByText(`Export as CSV ${stamp}`)).toBeVisible();
    await expect(screen.getByText(`Export as PDF ${stamp}`)).toBeVisible();
    await expect(screen.getByText(`Schedule a report ${stamp}`)).toHaveCount(0);

    // Leave the demo instance as it was (the run itself stays in the agents' list).
    for (const key of [...(result?.keys ?? []), result?.epicKey]) {
      await call(browser, "DELETE", `/api/issues/${key}`);
    }
  });

  test("a description the tracker already covers names the issue, and can be handed over again", async ({
    app,
    screen,
  }) => {
    await app.open("/agents");
    await screen.getByRole("button", "New from description").tap();
    const dialog = screen.getByRole("dialog", "New from description");
    await dialog.getByRole("button", "Project").tap();
    await screen.getByRole("option", /\(WEB\)$/).tap();
    await dialog
      .getByRole("textbox", /^What needs doing\?/)
      .fill("[duplicate] The report page should load faster.");
    await dialog.getByRole("button", "Hand to the agent").tap();

    await expect(dialog.getByText("Already in the tracker")).toBeVisible({
      timeout: 30_000,
    });
    await expect(dialog.getByRole("link", "WEB-2")).toBeVisible();

    // The person disagrees: the form comes back with the description and a word for the agent.
    await dialog.getByRole("button", "Create anyway").tap();
    await expect(
      dialog.getByRole("textbox", /^What needs doing\?/),
    ).toHaveValue(/Not a duplicate of WEB-2/);
  });
});
