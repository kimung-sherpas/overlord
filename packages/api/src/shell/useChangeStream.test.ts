// @vitest-environment jsdom
import { QueryClient, QueryClientProvider, type QueryKey } from "@tanstack/react-query";
import { act, renderHook, waitFor } from "@testing-library/react";
import { createElement, type ReactNode } from "react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { sessionStatusQuery } from "../chat/query";
import { configureApi } from "../client";
import { processesQuery } from "../processes/query";
import { snapshotQuery } from "../snapshot";
import { fakeEventStreams } from "../testing/fakeEventStream";
import { testPlatform } from "../testing/platform";
import { onStreamHeard, type StreamHeard } from "./topicBus";
import { RETRY_MS, SILENT_MS, useChangeStream } from "./useChangeStream";

const P = "/p";
// A query's key holds the client's `baseUrl`, which `configureApi` sets: the keys are taken after it.
let SNAPSHOT: QueryKey;
let PROCESSES: QueryKey;
let STATUS: QueryKey;

let streams: ReturnType<typeof fakeEventStreams>;
let hidden = false;
let onVisibility: () => void = () => undefined;

beforeEach(() => {
  streams = fakeEventStreams();
  hidden = false;
  configureApi(
    testPlatform({
      openEventStream: streams.openEventStream,
      visibility: {
        isHidden: () => hidden,
        subscribe: (listener) => {
          onVisibility = listener;
          return () => undefined;
        },
      },
    }),
    new QueryClient(),
  );
  SNAPSHOT = snapshotQuery(P).queryKey;
  PROCESSES = processesQuery(P).queryKey;
  STATUS = sessionStatusQuery("w1:p1", P).queryKey;
});

/** The hook over a client holding three reads, none stale. */
function mount() {
  const queryClient = new QueryClient();
  for (const key of [SNAPSHOT, PROCESSES, STATUS]) {
    queryClient.setQueryData(key, {});
  }
  const wrapper = ({ children }: { readonly children: ReactNode }) =>
    createElement(QueryClientProvider, { client: queryClient }, children);
  const hook = renderHook(() => useChangeStream(P), { wrapper });
  const stale = (key: QueryKey) => queryClient.getQueryState(key)?.isInvalidated;
  return { hook, stale };
}

afterEach(() => {
  vi.useRealTimers();
  vi.restoreAllMocks();
});

describe("the change stream", () => {
  it("opens one stream for the workspace, with its credentials, and closes it on unmount", () => {
    const { hook } = mount();
    expect(streams.all).toHaveLength(1);
    const source = streams.last();
    expect(source.url).toBe("http://workspace.test/api/stream?project=%2Fp");
    expect(source.names).toEqual(["ping", "changed", "artifact"]);
    hook.unmount();
    expect(source.closed).toBe(true);
  });

  it("makes stale the queries of the topics a change names, and no other", async () => {
    const { stale } = mount();
    const source = streams.last();
    act(() => {
      source.open();
      source.emit(
        "changed",
        JSON.stringify({ topics: ["snapshot", "status:w1:p1", "coming-soon"] }),
      );
    });
    await waitFor(() => expect(stale(SNAPSHOT)).toBe(true));
    expect(stale(STATUS)).toBe(true);
    expect(stale(PROCESSES)).toBe(false);
  });

  it("tells the listeners which artifact a session published, ignoring an event that does not fit", () => {
    const heard: StreamHeard[] = [];
    const stop = onStreamHeard((h) => heard.push(h));
    mount();
    const source = streams.last();
    act(() => {
      source.open();
      source.emit("artifact", JSON.stringify({ id: "art-1", session: "Ann" }));
      source.emit("artifact", JSON.stringify({ nope: true }));
    });
    stop();
    expect(heard).toEqual([{ id: "art-1", kind: "artifact", session: "Ann" }]);
  });

  it("asks overlordd for no published artifacts when the page shows one alone", () => {
    const wrapper = ({ children }: { readonly children: ReactNode }) =>
      createElement(QueryClientProvider, { client: new QueryClient() }, children);
    renderHook(() => useChangeStream(P, { opensArtifacts: false }), { wrapper });
    expect(streams.last().url).toBe(
      "http://workspace.test/api/stream?opens_artifacts=false&project=%2Fp",
    );
  });

  it("tells the topic listeners what each change named, and that a reopen after a drop may have missed some", () => {
    const heard: StreamHeard[] = [];
    const stop = onStreamHeard((h) => heard.push(h));
    mount();
    const source = streams.last();
    act(() => {
      source.open();
      source.emit("changed", JSON.stringify({ topics: ["artifacts", "plugin:p@m"] }));
    });
    expect(heard).toEqual([{ kind: "topics", topics: ["artifacts", "plugin:p@m"] }]);
    act(() => source.fail());
    act(() => source.open());
    expect(heard.at(-1)).toEqual({ kind: "resync" });
    stop();
    act(() => source.emit("changed", JSON.stringify({ topics: ["todos"] })));
    expect(heard).toHaveLength(2);
  });

  it("reads nothing again at the first open, everything at a reopen after a drop", async () => {
    const { hook, stale } = mount();
    const source = streams.last();
    act(() => source.open());
    expect(stale(PROCESSES)).toBe(false);
    expect(hook.result.current.lostSince).toBeNull();
    act(() => source.fail());
    expect(hook.result.current.lostSince).not.toBeNull();
    act(() => source.open());
    await waitFor(() => expect(stale(PROCESSES)).toBe(true));
    expect(stale(SNAPSHOT)).toBe(true);
    expect(hook.result.current.lostSince).toBeNull();
  });

  it("opens a new stream after a refusal, once RETRY_MS has passed", () => {
    vi.useFakeTimers();
    mount();
    const first = streams.last();
    act(() => first.fail(true));
    expect(first.closed).toBe(true);
    act(() => vi.advanceTimersByTime(RETRY_MS - 1));
    expect(streams.all).toHaveLength(1);
    act(() => vi.advanceTimersByTime(1));
    expect(streams.all).toHaveLength(2);
  });

  it("drops a stream silent past SILENT_MS, a ping keeping it, and opens another", () => {
    vi.useFakeTimers();
    const { hook } = mount();
    const first = streams.last();
    act(() => first.open());
    act(() => vi.advanceTimersByTime(SILENT_MS - 1));
    act(() => first.emit("ping", "{}"));
    act(() => vi.advanceTimersByTime(SILENT_MS - 1));
    expect(first.closed).toBe(false);
    act(() => vi.advanceTimersByTime(1));
    expect(first.closed).toBe(true);
    expect(hook.result.current.lostSince).not.toBeNull();
    act(() => vi.advanceTimersByTime(RETRY_MS));
    expect(streams.all).toHaveLength(2);
  });

  it("holds no stream while the tab is hidden, and reads everything again once it is shown", async () => {
    const { hook, stale } = mount();
    const first = streams.last();
    act(() => first.open());
    hidden = true;
    act(() => onVisibility());
    expect(first.closed).toBe(true);
    expect(hook.result.current.lostSince).toBeNull();
    hidden = false;
    act(() => onVisibility());
    expect(streams.all).toHaveLength(2);
    act(() => streams.last().open());
    await waitFor(() => expect(stale(PROCESSES)).toBe(true));
  });
});
