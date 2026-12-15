/**
 * The right dock through the real route tree in a memory router, as `-home.test.tsx` does: the Brief tab beside the
 * home's chat folds into the page head's button and the fold outlives a reload; a file named in the URL opens the Files
 * tab beside the Brief, and leaving the page keeps it; a task or a todo opened from a list is a tab of its own in
 * the dock, never a column beside the list, and leaving the list closes it; in a frame too narrow for the column the button opens a sheet whose head is the tab strip. The `-` prefix
 * keeps this file out of the route tree.
 */

import type * as AuthModule from "@overlord/api/auth";
import { zTodos } from "@overlord/api/client/zod.gen";
import { notFound, serve, takeUnmatched } from "@overlord/api/testing/fakeOverlordd";
import fixture from "@overlord/api/testing/fixtures/snapshot.json";
import { todosPage } from "@overlord/api/testing/todos";
import { QueryClient, QueryClientProvider, queryOptions } from "@tanstack/react-query";
import { createMemoryHistory, createRouter, RouterProvider } from "@tanstack/react-router";
import { cleanup, render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, beforeAll, beforeEach, describe, expect, it, vi } from "vitest";
import { routeTree } from "@/routeTree.gen";
import { FakeEventSource } from "@/test/fakeEventSource";
import { stubMatchMedia } from "@/test/matchMedia";
import { stubPaneWidth } from "@/test/paneWidth";

vi.mock("@overlord/api/auth", async (original) => {
  const real = await original<typeof AuthModule>();
  return {
    ...real,
    meQuery: queryOptions({
      queryFn: () => ({ csrf: "c", subject: "owner" }),
      queryKey: ["me-stub"],
      retry: false,
    }),
  };
});

const PROJECT = "/test/workspace";

/** What overlordd lists as the workspace's artifacts. */
let artifacts: unknown[] = [];
/** Holds overlordd's answer to the workspaces until it settles, as a cold load's network does; null answers at once. */
let workspacesHeld: Promise<void> | null = null;

afterEach(() => vi.restoreAllMocks());

/** The workspace overlordd answers for: the home, the file, the tasks and the artifacts the dock draws. */
function serveWorkspace() {
  serve({
    "GET /api/artifacts": () => artifacts,
    "POST /api/artifacts/:id/frame": () => ({
      revision: 1,
      src: "about:blank",
      state: "open",
      title: "Login redirect options",
    }),
    "GET /api/sessions/:id/status": notFound,
    "GET /api/sessions/:id/transcript": () => ({ entries: [] }),
    "GET /api/sessions": () => [
      {
        main: true,
        profile: "lead",
        session: "Ada",
        running: true,
        ticket: null,
        working: false,
        pid: null,
      },
    ],
    "GET /api/processes": notFound,
    "GET /api/settings": notFound,
    "GET /api/snapshot": () => fixture,
    "GET /api/todos": () => todosPage(zTodos.parse(fixture.todos)),
    "GET /api/upgrade": notFound,
    "GET /api/usage/status": notFound,
    "GET /api/agent-counts": notFound,
    "GET /api/workspaces": async () => {
      await workspacesHeld;
      return [{ key: PROJECT, name: "Test" }];
    },
    "GET /api/files/read": () =>
      new Response("# Notes\n", {
        headers: {
          "x-overlord-kind": "markdown",
          "x-overlord-size": "8",
          "x-overlord-truncated": "0",
        },
      }),
  });
}

beforeEach(() => {
  window.localStorage.clear();
  artifacts = [];
  workspacesHeld = null;
  stubMatchMedia(false);
  stubPaneWidth(1400);
  serveWorkspace();
});

async function openAt(path: string, search: Record<string, string> = {}) {
  const queryClient = new QueryClient({ defaultOptions: { queries: { retry: false } } });
  const router = createRouter({
    context: { queryClient },
    history: createMemoryHistory({
      initialEntries: [
        `${path}?${new URLSearchParams({ project: PROJECT, ...search }).toString()}`,
      ],
    }),
    routeTree,
  });
  await router.load();
  render(
    <QueryClientProvider client={queryClient}>
      <RouterProvider router={router} />
    </QueryClientProvider>,
  );
  return router;
}

// The pages load their lazy modules on first render, which a coverage run under load takes longer than a test's
// 5s. Draw every page the tests open once here, so the tests time what they exercise.
beforeAll(async () => {
  vi.stubGlobal("EventSource", FakeEventSource);
  stubMatchMedia(false);
  stubPaneWidth(1400);
  serveWorkspace();
  await openAt("/", { file: "/tmp/ws/notes.md" });
  await screen.findByRole("tab", { name: /^Files/u });
  cleanup();
  await openAt("/tasks", { task: "fix-login" });
  await screen.findByRole("region", { name: "Fix the login redirect" });
  cleanup();
  window.localStorage.clear();
  vi.unstubAllGlobals();
  takeUnmatched();
}, 60_000);

const dock = () => screen.queryByRole("complementary", { name: "Side panel" });
const show = () => screen.findByRole("button", { name: /^Show panel/u });
const tab = (name: string) => screen.findByRole("tab", { name: new RegExp(`^${name}`, "u") });

describe("the right dock", () => {
  it("folds the Brief into the page head's button, stays folded after a reload, and the button brings it back", async () => {
    await openAt("/");
    await screen.findByRole("complementary", { name: "Side panel" });
    expect((await tab("Brief")).getAttribute("aria-selected")).toBe("true");
    expect(screen.queryByRole("button", { name: /^Show panel/u })).toBeNull();

    await userEvent.click(await screen.findByRole("button", { name: "Hide panel" }));
    await waitFor(() => expect(dock()).toBeNull());
    // The focus moves to the control that replaced the one pressed, never back to the page's top.
    await waitFor(async () => expect(document.activeElement).toBe(await show()));

    cleanup();
    await openAt("/");
    const button = await show();
    expect(dock()).toBeNull();

    await userEvent.click(button);
    await waitFor(() => expect(dock()).not.toBeNull());
    expect(screen.queryByRole("button", { name: /^Show panel/u })).toBeNull();
    await waitFor(async () => expect(document.activeElement).toBe(await tab("Brief")));
  });

  it("opens a file the URL names in the Files tab beside the Brief, and keeps it on another page", async () => {
    const router = await openAt("/", { file: "/tmp/ws/notes.md" });
    const files = await tab("Files");
    await waitFor(() => expect(files.getAttribute("aria-selected")).toBe("true"));
    expect(await tab("Brief")).toBeTruthy();
    await router.navigate({ search: { project: PROJECT }, to: "/inbox" });
    await waitFor(() => expect(router.state.location.pathname).toBe("/inbox"));
    expect((await tab("Files")).getAttribute("aria-selected")).toBe("true");
    await userEvent.click(await tab("Brief"));
    expect((await tab("Brief")).getAttribute("aria-selected")).toBe("true");
  });

  it("opens the selected task as a tab named after it, shows it there, and falls back to the Brief off Tasks", async () => {
    const router = await openAt("/tasks", { task: "fix-login" });
    const ticket = await tab("Fix the login redirect");
    await waitFor(() => expect(ticket.getAttribute("aria-selected")).toBe("true"));
    await screen.findByRole("region", { name: "Fix the login redirect" });
    await router.navigate({ search: { project: PROJECT }, to: "/" });
    await waitFor(() =>
      expect(screen.queryByRole("tab", { name: /^Fix the login redirect/u })).toBeNull(),
    );
    expect((await tab("Brief")).getAttribute("aria-selected")).toBe("true");
  });

  it("opens a task's details from a click anywhere on its row after a cold load, switches on another row, and opens one from Enter", async () => {
    // A cold load draws the shell before the workspaces arrive: the dock turns on after its frame is in the page.
    // The web's TypeScript lib predates `Promise.withResolvers`.
    let release = () => {};
    workspacesHeld = new Promise((resolve) => {
      release = resolve;
    });
    const router = await openAt("/tasks");
    await waitFor(() => expect(document.getElementById("page")).not.toBeNull());
    release();
    const table = await screen.findByRole("table", { name: "Tasks" });
    const row = (slug: string) => {
      const found = table.querySelector<HTMLElement>(`tr[data-row="${slug}"]`);
      expect(found, `a row for ${slug}`).not.toBeNull();
      return found as HTMLElement;
    };
    await waitFor(() => row("fix-login"));
    expect((await tab("Brief")).getAttribute("aria-selected")).toBe("true");
    // The row's last cell, away from its title link: the click lands on the row itself.
    await userEvent.click(row("fix-login").lastElementChild as HTMLElement);
    await waitFor(async () =>
      expect((await tab("Fix the login redirect")).getAttribute("aria-selected")).toBe("true"),
    );
    expect(
      dock()?.contains(await screen.findByRole("region", { name: "Fix the login redirect" })),
    ).toBe(true);
    expect(router.state.location.search).toMatchObject({ task: "fix-login" });

    await userEvent.click(within(row("docs-sweep")).getByText("Sweep the README"));
    await waitFor(async () =>
      expect((await tab("Sweep the README")).getAttribute("aria-selected")).toBe("true"),
    );
    await screen.findByRole("region", { name: "Sweep the README" });
    expect(router.state.location.search).toMatchObject({ task: "docs-sweep" });

    await userEvent.click(await tab("Brief"));
    expect((await tab("Brief")).getAttribute("aria-selected")).toBe("true");

    within(row("fix-login"))
      .getByRole("link", { name: /Fix the login redirect/u })
      .focus();
    await userEvent.keyboard("{Enter}");
    await waitFor(async () =>
      expect((await tab("Fix the login redirect")).getAttribute("aria-selected")).toBe("true"),
    );
    expect(router.state.location.search).toMatchObject({ task: "fix-login" });
  });

  it("opens a todo as a tab of the dock beside the Brief, with no second column beside the list", async () => {
    await openAt("/inbox", { todo: "F" });
    const todo = await tab("Answer billing thread");
    await waitFor(() => expect(todo.getAttribute("aria-selected")).toBe("true"));
    expect(await tab("Brief")).toBeTruthy();
    const panel = await screen.findByRole("region", { name: "Answer billing thread" });
    expect(dock()?.contains(panel)).toBe(true);
    expect(screen.getAllByRole("complementary")).toHaveLength(1);
    expect(screen.queryByRole("button", { name: "Close" })).toBeNull();
  });

  it("opens each todo in a tab of its own, shows an open one's tab again instead of a second, and closes per tab", async () => {
    const router = await openAt("/inbox", { todo: "F" });
    await tab("Answer billing thread");
    const link = async (name: string) =>
      within(await screen.findByRole("table", { name: "Inbox" })).getByText(name);
    await userEvent.click(await link("Renew the domain"));
    await waitFor(async () =>
      expect((await tab("Renew the domain")).getAttribute("aria-selected")).toBe("true"),
    );
    expect(
      screen.getAllByRole("tab", { name: /^(Answer billing thread|Renew the domain)/u }),
    ).toHaveLength(2);

    await userEvent.click(await link("Answer billing thread"));
    await waitFor(async () =>
      expect((await tab("Answer billing thread")).getAttribute("aria-selected")).toBe("true"),
    );
    expect(
      screen.getAllByRole("tab", { name: /^(Answer billing thread|Renew the domain)/u }),
    ).toHaveLength(2);

    await userEvent.click(await tab("Renew the domain"));
    await waitFor(() => expect(router.state.location.search).toMatchObject({ todo: "E" }));
    await screen.findByRole("region", { name: "Renew the domain" });

    await userEvent.click(screen.getByTitle(/^Close Renew the domain/u));
    await waitFor(() =>
      expect(screen.queryByRole("tab", { name: /^Renew the domain/u })).toBeNull(),
    );
    expect(router.state.location.search).not.toHaveProperty("todo");
    expect(await tab("Answer billing thread")).toBeTruthy();
    expect((await tab("Brief")).getAttribute("aria-selected")).toBe("true");
  });

  it("closes a todo's tab with Escape from its panel, and its tab goes when the Inbox is left", async () => {
    const router = await openAt("/inbox", { todo: "F" });
    const panel = await screen.findByRole("region", { name: "Answer billing thread" });
    await waitFor(() => expect(document.activeElement).toBe(panel));
    await userEvent.keyboard("{Escape}");
    await waitFor(() =>
      expect(screen.queryByRole("tab", { name: /^Answer billing thread/u })).toBeNull(),
    );
    expect(router.state.location.search).not.toHaveProperty("todo");

    await router.navigate({ search: { project: PROJECT, todo: "E" }, to: "/inbox" });
    await tab("Renew the domain");
    await router.navigate({ search: { project: PROJECT }, to: "/" });
    await waitFor(() =>
      expect(screen.queryByRole("tab", { name: /^Renew the domain/u })).toBeNull(),
    );
  });

  it("opens a ticket's artifact from its panel in the Artifacts tab, and closing the tab leaves the URL clean", async () => {
    artifacts = [
      {
        createdTs: 1_800_000_000,
        endedTs: null,
        file: "/w/.lavish/login/index.html",
        id: "art-k3j9x2qd",
        session: "Ann",
        slug: "fix-login",
        state: "open",
        title: "Login redirect options",
        updatedTs: 1_800_000_000,
      },
    ];
    const router = await openAt("/tasks", { task: "fix-login" });
    const ticket = await screen.findByRole("region", { name: "Fix the login redirect" });
    await userEvent.click(
      await within(ticket).findByRole("button", { name: "Login redirect options" }),
    );
    const artifactsTab = await tab("Artifacts");
    await waitFor(() => expect(artifactsTab.getAttribute("aria-selected")).toBe("true"));
    expect(router.state.location.search).toMatchObject({ artifact: "art-k3j9x2qd" });
    const panel = await screen.findByRole("tabpanel", { name: /^Artifacts/u });
    await within(panel).findByTitle("Artifact: Login redirect options");
    await userEvent.click(screen.getByTitle(/^Close Artifacts/u));
    await waitFor(() => expect(screen.queryByRole("tab", { name: /^Artifacts/u })).toBeNull());
    expect(router.state.location.search).not.toHaveProperty("artifact");
  });

  it("opens an artifact a session publishes in the Artifacts tab of the window already open, the focus left where it was", async () => {
    const router = await openAt("/");
    await screen.findByRole("tab", { name: /^Brief/u });
    const stream = await waitFor(() => {
      const found = FakeEventSource.all.find((s) => s.url.includes("/api/stream?"));
      expect(found).toBeDefined();
      return found as FakeEventSource;
    });
    expect(stream.url).not.toContain("opens_artifacts");
    stream.open();
    const typing = document.createElement("textarea");
    document.body.append(typing);
    typing.focus();
    artifacts = [
      {
        createdTs: 1_800_000_000,
        endedTs: null,
        file: "/w/.lavish/login/index.html",
        id: "art-k3j9x2qd",
        session: "Ann",
        slug: "fix-login",
        state: "open",
        title: "Login redirect options",
        updatedTs: 1_800_000_000,
      },
    ];
    stream.emit("artifact", JSON.stringify({ id: "art-k3j9x2qd", session: "Ann" }));
    const artifactsTab = await tab("Artifacts");
    await waitFor(() => expect(artifactsTab.getAttribute("aria-selected")).toBe("true"));
    expect(router.state.location.search).toMatchObject({ artifact: "art-k3j9x2qd" });
    const panel = await screen.findByRole("tabpanel", { name: /^Artifacts/u });
    await within(panel).findByTitle("Artifact: Login redirect options");
    expect(document.activeElement).toBe(typing);
    typing.remove();
  });

  it("shows one artifact alone, with no shell or dock, and asks the stream not to open published ones", async () => {
    artifacts = [
      {
        createdTs: 1_800_000_000,
        endedTs: null,
        file: "/w/.lavish/login/index.html",
        id: "art-k3j9x2qd",
        session: "Ann",
        slug: "fix-login",
        state: "open",
        title: "Login redirect options",
        updatedTs: 1_800_000_000,
      },
    ];
    await openAt("/artifact/art-k3j9x2qd");
    await screen.findByRole("heading", { name: "Login redirect options" });
    await screen.findByTitle("Artifact: Login redirect options");
    expect(dock()).toBeNull();
    expect(screen.queryByRole("navigation")).toBeNull();
    const urls = FakeEventSource.all.map((s) => s.url).filter((u) => u.includes("/api/stream?"));
    expect(urls).toHaveLength(1);
    expect(urls[0]).toContain("opens_artifacts=false");
  });

  it("is a sheet from the page head's button in a frame too narrow for the column", async () => {
    vi.restoreAllMocks();
    stubPaneWidth(900);
    await openAt("/");
    expect(dock()).toBeNull();
    await userEvent.click(await show());
    const sheet = await screen.findByRole("dialog", { name: "Side panel" });
    expect(within(sheet).getByRole("tablist", { name: "Side panel" })).toBeTruthy();
    await within(sheet).findByRole("heading", { name: "Keep in mind" });
    await userEvent.keyboard("{Escape}");
    await waitFor(() => expect(screen.queryByRole("dialog", { name: "Side panel" })).toBeNull());
    // The focus goes back to the button that opened it, never to the page's top.
    await waitFor(async () => expect(document.activeElement).toBe(await show()));
  });
});
