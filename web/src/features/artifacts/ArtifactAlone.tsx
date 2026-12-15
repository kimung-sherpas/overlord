import { artifactsQuery } from "@overlord/api/artifacts/api";
import { useChangeStream } from "@overlord/api/shell/useChangeStream";
import { NO_VOCAB } from "@overlord/api/vocab";
import { DOCUMENT_META, type FrameMessage } from "@overlord/core/artifacts/lavishProtocol";
import { useArtifactFrame } from "@overlord/core/artifacts/useArtifactFrame";
import { useQuery } from "@tanstack/react-query";
import { RotateCwIcon } from "lucide-react";
import { useCallback, useRef, useState } from "react";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { DockRow } from "@/features/dock/DockRow";
import { ArtifactFrameView } from "./ArtifactFrameView";
import { closedWords, type Failure, failureOf, STATE_BADGE } from "./states";
import { useScheme } from "./useScheme";

const IGNORED = () => {};

/**
 * One artifact alone in its own window (`/artifact/<id>`), without Overlord's shell: its title and state, a banner once
 * the review ended, then the page, reloaded when its file changes. It reads the change stream for that, saying it opens
 * no published artifact (a publish shows in the Overlord window, not here). Citing stays in the dock, beside the chat
 * a citation goes to.
 */
export function ArtifactAlone({
  artifactId,
  project,
}: {
  readonly artifactId: string;
  readonly project: string;
}) {
  useChangeStream(project, { opensArtifacts: false });
  const scheme = useScheme();
  const view = useArtifactFrame(project, artifactId, scheme);
  const artifact = useQuery(artifactsQuery(project)).data?.find((a) => a.id === artifactId);
  const frame = useRef<HTMLIFrameElement | null>(null);
  /** The title the page of `src` gave `window.lavish.setDocumentMeta`; a new `src` is a new page, with its own. */
  const [named, setNamed] = useState<{ readonly src: string; readonly title: string | null }>();
  /** The `src` of a page that loaded without the bridge: the proxy answered with an error page. */
  const [unloaded, setUnloaded] = useState<string>();
  const state = view.state;
  const src = view.frame?.src;
  const pageTitle = named !== undefined && named.src === src ? named.title : null;
  const title = pageTitle ?? view.frame?.title ?? artifact?.title ?? null;
  const onMessage = useCallback((message: FrameMessage, from: string) => {
    if (message.type === DOCUMENT_META) {
      setNamed({ src: from, title: message.title ?? null });
    }
  }, []);
  let failure: Failure | null = null;
  if (view.error !== null) {
    failure = failureOf(view.error);
  } else if (src !== undefined && unloaded === src) {
    failure = { detail: null, retry: true, words: "The page didn't load." };
  }
  const closed = state === "ended" || state === "archived" ? state : null;
  return (
    <main className="flex h-svh min-w-0 flex-col bg-card text-card-foreground">
      <DockRow
        facts={
          <>
            <h1
              className="min-w-0 truncate font-semibold text-foreground"
              title={title ?? undefined}
            >
              {title ?? (view.error === null ? "Opening…" : "Artifact")}
            </h1>
            {state === null ? null : <Badge variant={STATE_BADGE[state]}>{state}</Badge>}
          </>
        }
      />
      {closed === null ? null : (
        <p
          className="border-border-faint border-b bg-muted px-4 py-1.5 text-muted-foreground text-xs"
          role="status"
        >
          {closedWords(closed, NO_VOCAB)}
        </p>
      )}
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
            citing={false}
            frame={frame}
            inert={closed !== null}
            onFailed={setUnloaded}
            onLoad={IGNORED}
            onMessage={onMessage}
            reveal={null}
            scheme={scheme}
            src={view.frame.src}
            title={`Artifact: ${title ?? view.frame.title}`}
          />
        </div>
      )}
    </main>
  );
}
