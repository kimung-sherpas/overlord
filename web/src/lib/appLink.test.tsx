import {
  createMemoryHistory,
  createRootRoute,
  createRoute,
  createRouter,
  Outlet,
  RouterProvider,
} from "@tanstack/react-router";
import { render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { describe, expect, it } from "vitest";
import { Markdown, NoImage } from "@/components/Markdown";

/** A message with a link to an artifact on this origin, one to an API route of it, and one elsewhere, over two pages. */
async function openMessage() {
  const origin = window.location.origin;
  const text = [
    `[artifact](${origin}/sessions/Ann?artifact=art-k3j9x2qd)`,
    `[file](${origin}/api/files/read?path=%2Ftmp%2Fa)`,
    "[docs](https://example.com/guide)",
  ].join(" ");
  const root = createRootRoute({
    component: () => (
      <>
        <Markdown image={NoImage} text={text} />
        <Outlet />
      </>
    ),
  });
  const home = createRoute({ getParentRoute: () => root, path: "/" });
  const chat = createRoute({ getParentRoute: () => root, path: "/sessions/$name" });
  const router = createRouter({
    history: createMemoryHistory({ initialEntries: ["/"] }),
    routeTree: root.addChildren([home, chat]),
  });
  await router.load();
  render(<RouterProvider router={router} />);
  return router;
}

describe("a link in a message", () => {
  it("to a page of this app opens it in this window, never a new tab", async () => {
    const router = await openMessage();
    const link = await screen.findByRole("link", { name: "artifact" });
    expect(link.getAttribute("target")).toBeNull();
    await userEvent.click(link);
    expect(router.state.location.pathname).toBe("/sessions/Ann");
    expect(router.state.location.search).toMatchObject({ artifact: "art-k3j9x2qd" });
  });

  it("asked for in a new tab with a modifier stays the browser's", async () => {
    const router = await openMessage();
    const link = await screen.findByRole("link", { name: "artifact" });
    // After the app's own handler, the browser's new tab is held back: jsdom navigates nowhere.
    const holdBack = (event: MouseEvent) => event.preventDefault();
    window.addEventListener("click", holdBack);
    const user = userEvent.setup();
    await user.keyboard("{Meta>}");
    await user.click(link);
    await user.keyboard("{/Meta}");
    window.removeEventListener("click", holdBack);
    expect(router.state.location.pathname).toBe("/");
  });

  it("to anything else of this origin or to another site opens a tab", async () => {
    await openMessage();
    for (const name of ["file", "docs"]) {
      expect((await screen.findByRole("link", { name })).getAttribute("target")).toBe("_blank");
    }
  });
});
