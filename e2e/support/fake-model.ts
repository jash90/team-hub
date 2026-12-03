import { createServer, type Server } from "node:http";
import type { AddressInfo } from "node:net";

/**
 * A stand-in for the model's Messages API, so that agent runs work without a key and give the
 * same answer every time. Only runs that turn a description into issues (`intake`) are
 * scripted: a description with `[duplicate]` gets existing issue WEB-2 named as covering it;
 * any other gets an epic with three issues, their summaries ending in the description's stamp
 * (`e2e-<digits>`), so that the test can find and delete them.
 */
export type FakeModel = { url: string; close: () => Promise<void> };

type Block = { type: string; [field: string]: unknown };
type Message = { role: string; content: string | Block[] };

const toolUse = (id: string, name: string, input: unknown): Block => ({
  type: "tool_use",
  id,
  name,
  input,
});
const text = (words: string): Block => ({ type: "text", text: words });

function answer(messages: Message[]): {
  content: Block[];
  stop_reason: string;
} {
  const first =
    typeof messages[0]?.content === "string" ? messages[0].content : "";
  const last = messages[messages.length - 1];
  const answered =
    Array.isArray(last?.content) &&
    last.content.some((block) => block.type === "tool_result");

  if (answered) {
    return {
      content: [text("Done: what I found is above.")],
      stop_reason: "end_turn",
    };
  }

  if (first.includes("[duplicate]")) {
    const items = [{ key: "WEB-2", why: "It asks for the same change." }];

    return {
      content: [
        text("This is already in the tracker."),
        toolUse("toolu_report", "report_duplicates", { items }),
      ],
      stop_reason: "tool_use",
    };
  }

  const stamp = /e2e-\d+/.exec(first)?.[0] ?? "e2e";
  const proposal = {
    epic: {
      summary: `Report exports ${stamp}`,
      description: "Open questions: which formats come first?",
    },
    issues: [
      { summary: `Export as CSV ${stamp}`, type: "Story" },
      { summary: `Export as PDF ${stamp}`, priority: "High" },
      { summary: `Schedule a report ${stamp}` },
    ],
  };

  return {
    content: [
      text("Here is how I would split it."),
      toolUse("toolu_issues", "propose_issues", proposal),
    ],
    stop_reason: "tool_use",
  };
}

/** Starts the stand-in on a free port of 127.0.0.1, the one address the server takes over plain HTTP. */
export async function startFakeModel(): Promise<FakeModel> {
  const server: Server = createServer((request, response) => {
    let body = "";

    request.on("data", (chunk: Buffer) => (body += chunk.toString()));
    request.on("end", () => {
      if (
        request.method !== "POST" ||
        !request.url?.startsWith("/v1/messages")
      ) {
        response.writeHead(404).end();
        return;
      }

      const parsed = JSON.parse(body) as { model: string; messages: Message[] };
      const reply = {
        id: "msg_e2e",
        type: "message",
        role: "assistant",
        model: parsed.model,
        ...answer(parsed.messages),
        usage: { input_tokens: 1000, output_tokens: 200 },
      };

      response
        .writeHead(200, { "content-type": "application/json" })
        .end(JSON.stringify(reply));
    });
  });

  await new Promise<void>((resolve) => server.listen(0, "127.0.0.1", resolve));
  const { port } = server.address() as AddressInfo;

  return {
    url: `http://127.0.0.1:${port}`,
    close: () => new Promise((resolve) => server.close(() => resolve())),
  };
}
