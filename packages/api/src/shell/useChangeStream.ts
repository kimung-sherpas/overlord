import { useQueryClient } from "@tanstack/react-query";
import { createContext, useEffect, useState } from "react";
import { artifactsKey } from "../artifacts/api";
import { type EventStream, platform } from "../platform";
import { openEventStream } from "../stream";
import { changedTopics, invalidateTopics, publishedArtifact } from "./changes";
import { publishStreamHeard } from "./topicBus";

/** How long after a refused or silent stream the next one is opened. */
export const RETRY_MS = 3_000;
/** Silence past two of overlordd's 15 s pings, with a margin: the connection is taken as dropped. */
export const SILENT_MS = 35_000;

/** Since when the change stream has been down (dropped, refused or silent) without opening again; null while open. */
export type StreamState = { readonly lostSince: number | null };

/** The shell's change stream's state, which the not-answering banner and the footer read; open outside a shell. */
export const StreamStateContext = createContext<StreamState>({ lostSince: null });

/**
 * Workspace `project`'s change stream (`GET /api/stream`): each `changed` event invalidates its topics' queries, so a
 * page reads again only what overlordd says changed. Each `artifact` event (a session published one) reads the artifacts
 * again and is told on the topic bus, for the dock to show it; `opensArtifacts: false` (a page showing one artifact
 * alone) asks for none, and overlordd does not count the page as one that shows them. The first open invalidates nothing; an open that follows a time
 * without a stream (a drop, a hidden tab) invalidates every query. The transport reopens a dropped stream itself; one it
 * gives up on (a refusal) or one silent past `SILENT_MS` is closed here and opened again after `RETRY_MS`. A background app
 * holds no stream: a browser opens at most 6 HTTP/1.1 connections per origin, the chats' streams among them.
 */
export function useChangeStream(
  project: string,
  { opensArtifacts = true }: { readonly opensArtifacts?: boolean } = {},
): StreamState {
  const queryClient = useQueryClient();
  const [lostSince, setLostSince] = useState<number | null>(null);
  useEffect(() => {
    const { visibility } = platform();
    let source: EventStream | null = null;
    let retry: ReturnType<typeof setTimeout> | undefined;
    let watchdog: ReturnType<typeof setTimeout> | undefined;
    /** Whether the next open follows a time without a stream, and so reads everything again. */
    let missed = false;
    let stopped = false;
    const lost = (): void => setLostSince((since) => since ?? Date.now());
    const close = (): void => {
      source?.close();
      source = null;
      clearTimeout(watchdog);
      clearTimeout(retry);
    };
    const reopen = (): void => {
      close();
      lost();
      retry = setTimeout(connect, RETRY_MS);
    };
    const heard = (): void => {
      clearTimeout(watchdog);
      watchdog = setTimeout(reopen, SILENT_MS);
    };
    const connect = (): void => {
      if (stopped) {
        return;
      }
      if (visibility.isHidden()) {
        missed = true;
        return;
      }
      const query = new URLSearchParams(
        opensArtifacts ? { project } : { opens_artifacts: "false", project },
      );
      source = openEventStream(`/api/stream?${query}`, ["ping", "changed", "artifact"], {
        onError: (closed) => {
          lost();
          if (closed) {
            reopen();
          }
        },
        onEvent: (event) => {
          heard();
          if (event.name === "changed") {
            const topics = changedTopics(event.data);
            void invalidateTopics(queryClient, project, topics);
            publishStreamHeard({ kind: "topics", topics });
          } else if (event.name === "artifact") {
            const published = publishedArtifact(event.data);
            if (published !== null) {
              void queryClient.invalidateQueries({ queryKey: artifactsKey(project) });
              publishStreamHeard({ kind: "artifact", ...published });
            }
          }
        },
        onOpen: () => {
          heard();
          setLostSince(null);
          if (missed) {
            void queryClient.invalidateQueries();
            publishStreamHeard({ kind: "resync" });
          }
          missed = true;
        },
      });
      heard();
    };
    const onVisibility = (): void => {
      if (visibility.isHidden()) {
        close();
        missed = true;
        setLostSince(null);
      } else if (source === null) {
        clearTimeout(retry);
        connect();
      }
    };
    const unsubscribe = visibility.subscribe(onVisibility);
    connect();
    return () => {
      stopped = true;
      unsubscribe();
      close();
    };
  }, [project, queryClient, opensArtifacts]);
  return { lostSince };
}
