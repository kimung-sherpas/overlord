import { artifactsQuery, useEndArtifact } from "@overlord/api/artifacts/api";
import { messageOf } from "@overlord/api/errors";
import { snapshotQuery } from "@overlord/api/snapshot";
import { NO_VOCAB } from "@overlord/api/vocab";
import { CLEAR_SELECTION } from "@overlord/core/artifacts/kit/messages";
import {
  DOCUMENT_META,
  type FrameMessage,
  postToFrame,
} from "@overlord/core/artifacts/lavishProtocol";
import { useReveal } from "@overlord/core/artifacts/reveal";
import { useArtifactFrame } from "@overlord/core/artifacts/useArtifactFrame";
import { useCiting } from "@overlord/core/artifacts/useCiting";
import { useQuery } from "@tanstack/react-query";
import { cn } from "cn";
import { AppWindowIcon, MousePointerClickIcon, RotateCwIcon } from "lucide-react";
import { type ReactNode, useCallback, useRef, useState } from "react";
import { focusComposer, focusSend } from "@/components/cite/composerFocus";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Toggle } from "@/components/ui/toggle";
import { DockFullScreen } from "@/features/dock/DockFullScreen";
import { useCiteSink, useDock, useFocusRequest } from "@/features/dock/DockProvider";
import { DockRow } from "@/features/dock/DockRow";
import { postFailure } from "@/lib/notify";
import { ArtifactCite } from "./ArtifactCite";
import { ArtifactFrameView } from "./ArtifactFrameView";
import { EndReviewButton } from "./EndReviewButton";
import { useOpenChat } from "./openChat";
import { closedWords, type Failure, failureOf, openAlone, STATE_BADGE } from "./states";
import { useFrameResize } from "./useFrameResize";
import { useScheme } from "./useScheme";

/**
 * An artifact a session published (spec §4), as the body of the right dock's Artifacts tab: the dock's `DockRow` (the
 * title and state chip; End review while the review is open, Open in its own window and Full screen as actions), a banner once it ended, then the
 * page in its sandboxed frame, inert once the review is over. Loading and a failed frame or page each say so. The dock
 * draws everything around it: the tab, its close and Escape; it asks for the focus, which lands on this panel.
 */
export function ArtifactPanel({
  artifactId,
  project,
}: {
  readonly artifactId: string;
  readonly project: string;
}) {
  const scheme = useScheme();
  const view = useArtifactFrame(project, artifactId, scheme);
  const artifact = useQuery(artifactsQuery(project)).data?.find((a) => a.id === artifactId);
  const vocab = useQuery({
    ...snapshotQuery(project),
    enabled: false,
    select: (snapshot) => snapshot.vocab,
  }).data;
  const root = useRef<HTMLElement | null>(null);
  useFocusRequest("artifacts", () => root.current?.focus());
  const frame = useRef<HTMLIFrameElement | null>(null);
  /** The title the page of `src` gave `window.lavish.setDocumentMeta`; a new `src` is a new page, with its own. */
  const [named, setNamed] = useState<{ readonly src: string; readonly title: string | null }>();
  /** The `src` of a page that loaded without the bridge: the proxy answered with an error page. */
  const [unloaded, setUnloaded] = useState<string>();
  const state = view.state;
  const src = view.frame?.src;
  const pageTitle = named !== undefined && named.src === src ? named.title : null;
  const title = pageTitle ?? view.frame?.title ?? artifact?.title ?? null;
  const frameSize = useCallback(() => frame.current?.getBoundingClientRect() ?? null, []);
  const clearPageSelection = useCallback(
    () => postToFrame(frame.current?.contentWindow ?? null, { type: CLEAR_SELECTION }),
    [],
  );
  const citing = useCiting({
    artifact,
    clearPageSelection,
    focusSend,
    frameSize,
    open: state === "open",
    sink: useCiteSink(artifact?.session ?? ""),
    title: title ?? artifactId,
  });
  useFrameResize(frame, citing.pick?.seq, citing.frameResized);
  const openChat = useOpenChat(artifact?.session);
  const reveal = useReveal(artifactId);
  const { onMessage: onCite } = citing;
  const onMessage = useCallback(
    (message: FrameMessage, from: string) => {
      if (message.type === DOCUMENT_META) {
        setNamed({ src: from, title: message.title ?? null });
      } else {
        onCite(message);
      }
    },
    [onCite],
  );
  const end = useEndArtifact(project, artifactId, {
    onError: (thrown) =>
      postFailure("The review couldn't be ended", messageOf(thrown), { area: "Artifacts" }),
    // The button leaves with the state change: the focus goes to the panel first.
    onSuccess: () => root.current?.focus(),
  });
  let failure: Failure | null = null;
  if (view.error !== null) {
    failure = failureOf(view.error);
  } else if (src !== undefined && unloaded === src) {
    failure = { detail: null, retry: true, words: "The page didn't load." };
  }
  const closed = state === "ended" || state === "archived" ? state : null;
  const dock = useDock();
  // The composer is out of sight in a sheet, and in Full screen: what was cited is said, and the way to it shown.
  const composerHidden = dock.mode === "sheet" || dock.state.full;
  const session = artifact?.session ?? "The session";
  let note: { readonly words: string; readonly actions: ReactNode } | null = null;
  if (citing.waiting) {
    note = {
      actions: (
        <div className="flex gap-1.5">
          <Button onClick={openChat} size="xs">
            Open {session}'s chat
          </Button>
          <Button onClick={citing.discardHeld} size="xs" variant="ghost">
            Discard
          </Button>
        </div>
      ),
      words: `Waiting for ${session}'s chat to open to add your answer.`,
    };
  } else if (citing.added) {
    note = {
      actions: composerHidden ? (
        <Button
          onClick={() => {
            if (dock.mode === "sheet") {
              dock.setSheetOpen(false);
            } else {
              dock.setFull(false);
            }
            citing.dismissAdded();
            window.setTimeout(focusComposer, 0);
          }}
          size="xs"
          variant="outline"
        >
          Show
        </Button>
      ) : null,
      words: `Added to ${session}'s next message.`,
    };
  } else if (citing.citing) {
    note = { actions: null, words: "Click an element of the page to cite it." };
  }
  return (
    <section
      aria-label={title === null ? "Artifact" : `Artifact ${title}`}
      className="flex min-h-0 min-w-0 flex-1 flex-col bg-card text-card-foreground outline-none"
      ref={root}
      tabIndex={-1}
    >
      <DockRow
        actions={
          <>
            {state === "open" ? (
              <>
                <Toggle
                  aria-label="Cite element"
                  disabled={artifact === undefined}
                  onPressedChange={citing.setCiting}
                  pressed={citing.citing}
                  size="row"
                  title="Click an element of the page to cite it"
                  variant="button"
                >
                  <MousePointerClickIcon aria-hidden="true" />
                  <span className="@max-[20rem]/row:hidden">Cite element</span>
                </Toggle>
                <EndReviewButton onEnd={() => end.mutate()} pending={end.isPending} />
              </>
            ) : null}
            <Button
              aria-label="Open in its own window"
              onClick={() => openAlone(project, artifactId)}
              size="icon-sm"
              title="Open in its own window"
              variant="outline"
            >
              <AppWindowIcon aria-hidden="true" />
            </Button>
            <DockFullScreen />
          </>
        }
        facts={
          <>
            {title === null ? (
              <span className="min-w-0 truncate">
                {view.error === null ? "Opening…" : "Artifact"}
              </span>
            ) : (
              <span className="min-w-0 truncate font-semibold text-foreground" title={title}>
                {title}
              </span>
            )}
            {state === null ? null : (
              <span className={state === "open" ? "@max-sm/row:hidden" : "@max-xs/row:hidden"}>
                <Badge variant={STATE_BADGE[state]}>{state}</Badge>
              </span>
            )}
          </>
        }
      />
      <div className="relative shrink-0" role="status">
        {closed === null ? null : (
          <p className="border-border-faint border-b bg-muted px-4 py-1.5 text-muted-foreground text-xs">
            {closedWords(closed, vocab ?? NO_VOCAB)}
          </p>
        )}
        {note === null ? null : (
          <div
            className={cn(
              "absolute inset-x-0 top-full z-pane-popover flex flex-wrap items-center gap-x-2 gap-y-1 border-border-faint border-b px-4 py-1.5 text-xs",
              note.actions === null
                ? "pointer-events-none bg-muted text-muted-foreground"
                : "bg-popover text-popover-foreground shadow-md",
            )}
          >
            <span className="min-w-0 flex-1 basis-48">{note.words}</span>
            {note.actions}
          </div>
        )}
      </div>
      {failure === null ? null : (
        <div className="flex flex-col items-start gap-2 p-4 text-sm" role="alert">
          <p className="break-words text-destructive" title={failure.detail ?? undefined}>
            {failure.words}
          </p>
          {failure.retry ? (
            <Button onClick={view.retry} size="sm" variant="outline">
              <RotateCwIcon aria-hidden="true" />
              Try again
            </Button>
          ) : null}
        </div>
      )}
      {failure === null && view.frame === undefined ? (
        <p className="p-4 text-muted-foreground text-sm" role="status">
          Opening the artifact…
        </p>
      ) : null}
      {failure !== null || view.frame === undefined || scheme === undefined ? null : (
        <div className="relative flex min-h-0 flex-1 flex-col">
          <ArtifactFrameView
            citing={citing.citing}
            frame={frame}
            inert={closed !== null}
            onFailed={setUnloaded}
            onLoad={citing.reloaded}
            onMessage={onMessage}
            reveal={reveal}
            scheme={scheme}
            src={view.frame.src}
            title={`Artifact: ${title ?? view.frame.title}`}
          />
          {citing.pick === null ? null : (
            <ArtifactCite
              chat={
                citing.chatless && artifact !== undefined
                  ? { open: openChat, session: artifact.session }
                  : null
              }
              key={citing.pick.seq}
              onCancel={() => {
                citing.cancel();
                root.current?.focus();
              }}
              onDraft={citing.onDraft}
              onSave={citing.save}
              onWrite={citing.startWriting}
              pick={citing.pick}
            />
          )}
        </div>
      )}
    </section>
  );
}
