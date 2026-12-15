import type {
  PluginBridgeToFrame,
  PluginOperation,
  PluginThemeTokens,
  PluginTopic,
} from "@overlord/api/client/types.gen";
import { messageOf } from "@overlord/api/errors";
import { callPluginOperation } from "@overlord/api/plugins/call";
import { pluginFrameQuery, pluginsQuery } from "@overlord/api/plugins/query";
import { onStreamHeard } from "@overlord/api/shell/topicBus";
import type { ScreenBadge } from "@overlord/core/dock/state";
import {
  badgeOf,
  CONTRACT,
  type FrameFailure,
  failureDetails,
  frameToken,
  type HostMessage,
  initFrame,
  type Read,
  readFrameMessage,
  resultFrame,
  subtitleOf,
  themeTokensOf,
} from "@overlord/core/plugins/bridge";
import type { ScreenEntry } from "@overlord/core/plugins/registry";
import { type Follow, followSession } from "@overlord/core/plugins/sessionRelay";
import { relayedTopics } from "@overlord/core/plugins/topics";
import {
  actionDenied,
  callDenied,
  subscribeDenied,
  transcriptDenied,
} from "@overlord/plugin-sdk/grants";
import { useQuery } from "@tanstack/react-query";
import { useEffect, useRef, useState } from "react";
import { Button } from "@/components/ui/button";
import { Skeleton } from "@/components/ui/skeleton";
import { useScheme } from "@/features/artifacts/useScheme";
import { useDock } from "@/features/dock/DockProvider";
import { useColourThemes } from "@/features/theme/colourTheme";
import { ConsentDialog } from "./ConsentDialog";
import { type FrameKey, SandboxFrame } from "./SandboxFrame";

/** The frame's sandbox (README section 3): scripts and forms, and nothing that opens a window or downloads. */
const SANDBOX = "allow-scripts allow-forms";

const readBridge = (event: MessageEvent, win: Window | null, page: string): Read | null => {
  const read = readFrameMessage(event, win, frameToken(page));
  return read.kind === "ignored" ? null : read;
};
const isReady = (read: Read) => read.kind === "message" && read.message.kind === "ready";
const keyOf = (read: Read): FrameKey | null =>
  read.kind === "message" && read.message.kind === "key" ? read.message.key : null;

function themeNow(): PluginThemeTokens {
  const root = document.documentElement;
  const style = getComputedStyle(root);
  return themeTokensOf(
    root.classList.contains("dark") ? "dark" : "light",
    (property) => style.getPropertyValue(property),
    {
      mono: style.getPropertyValue("--font-mono").trim(),
      sans: style.getPropertyValue("--font-sans").trim(),
    },
  );
}

function post(win: Window | null, message: PluginBridgeToFrame): void {
  win?.postMessage(message, "*");
}

const ok = (id: number): PluginBridgeToFrame => resultFrame(id, { ok: true, value: null });

type ActionOf = Extract<HostMessage, { kind: "action" }>["action"];
type Target = {
  readonly screen: ScreenEntry;
  readonly project: string;
  /** The workspace's main session, which a `transcript.read` of the main session covers. */
  readonly main: string | null;
  readonly win: Window | null;
};
type Host = Target & {
  readonly setBadge: (badge: ScreenBadge | null) => void;
  readonly setSubtitle: (subtitle: string | null) => void;
  readonly openArtifact: (id: string) => void;
};

/** The answer to a frame's action: the typed refusal its grants call for, else its effect and the acknowledgement. */
function answerAction(host: Host, id: number, action: ActionOf): void {
  const denied = actionDenied(host.screen.permissions, action);
  if (denied !== null) {
    post(host.win, resultFrame(id, { error: denied, ok: false }));
    return;
  }
  if (action.a === "setBadge") {
    host.setBadge(badgeOf(action.count ?? null, action.label));
  } else if (action.a === "setSubtitle") {
    host.setSubtitle(subtitleOf(action.text ?? null));
  } else if (action.a === "openArtifact") {
    host.openArtifact(action.id);
  } else {
    window.open(action.url, "_blank", "noopener,noreferrer");
  }
  post(host.win, ok(id));
}

/** The answer to a frame's call: refused here when its grants do not allow it, else run against overlordd. */
async function answerCall(
  host: Target,
  id: number,
  op: PluginOperation,
  params: unknown,
): Promise<void> {
  const denied = callDenied(host.screen.permissions, op, params, host.main);
  const outcome =
    denied === null
      ? await callPluginOperation({
          op,
          params,
          plugin: host.screen.pluginId,
          project: host.project,
        })
      : { error: denied, ok: false as const };
  post(host.win, resultFrame(id, outcome));
}

type FollowOf = Extract<HostMessage, { kind: "follow" }>;

/**
 * The answer to a frame's `follow`: refused when no `transcript.read` covers the session, else the session's stream is
 * joined (replacing an earlier follow of it) and each event goes to the frame as a `session-event`.
 */
function answerFollow(host: Target, follows: Map<string, Follow>, message: FollowOf): void {
  const denied = transcriptDenied(host.screen.permissions, message.session, host.main);
  if (denied !== null) {
    post(host.win, resultFrame(message.id, { error: denied, ok: false }));
    return;
  }
  follows.get(message.session)?.close();
  follows.set(
    message.session,
    followSession({
      after: message.after,
      post: (event) =>
        post(host.win, { event, kind: "session-event", session: message.session, v: 1 }),
      project: host.project,
      session: message.session,
    }),
  );
  post(host.win, ok(message.id));
}

/**
 * One resident or launcher screen of a plugin: its frame from overlordd, and the bridge host that answers the frame.
 * A frame that does not say it is ready in `READY_MS`, or sends a malformed message, or cannot be opened, shows the
 * failed state with Reload and Details; a reload asks for a new frame.
 */
export function PluginFrame({ screen }: { readonly screen: ScreenEntry }) {
  const [attempt, setAttempt] = useState(0);
  return (
    <Screen
      attempt={attempt}
      key={attempt}
      onReload={() => setAttempt((n) => n + 1)}
      screen={screen}
    />
  );
}

function Screen({
  attempt,
  onReload,
  screen,
}: {
  readonly attempt: number;
  readonly onReload: () => void;
  readonly screen: ScreenEntry;
}) {
  const dock = useDock();
  const plugins = useQuery(pluginsQuery(dock.project));
  const granted = screen.grant === "granted";
  const minted = useQuery({
    ...pluginFrameQuery(screen.pluginId, screen.screenId, dock.project, attempt),
    enabled: granted,
  });
  const [reviewing, setReviewing] = useState(false);
  const scheme = useScheme();
  const { active } = useColourThemes();
  const frame = useRef<HTMLIFrameElement | null>(null);
  const pages = useRef(new Map<string, HTMLIFrameElement>());
  const [shown, setShown] = useState<string | null>(null);
  const subscribed = useRef<ReadonlySet<PluginTopic>>(new Set());
  const [failure, setFailure] = useState<FrameFailure | null>(null);
  const [details, setDetails] = useState(false);
  const [ready, setReady] = useState(false);
  const failed: FrameFailure | null =
    failure ?? (minted.isError ? { kind: "mint", message: messageOf(minted.error) } : null);
  const src = minted.data?.src ?? null;
  const overlordVersion = plugins.data?.overlord_version ?? "";
  const follows = useRef(new Map<string, Follow>());
  const leaveFollows = (): void => {
    for (const follow of follows.current.values()) {
      follow.close();
    }
    follows.current.clear();
  };
  // biome-ignore lint/correctness/useExhaustiveDependencies: the follows end with the screen, read once at unmount.
  useEffect(() => leaveFollows, []);

  // biome-ignore lint/correctness/useExhaustiveDependencies: a change of colour theme is read from the page when it happens.
  useEffect(() => {
    if (ready && shown !== null && scheme !== undefined) {
      post(pages.current.get(shown)?.contentWindow ?? null, {
        kind: "theme",
        theme: themeNow(),
        v: 1,
      });
    }
  }, [ready, shown, scheme, active.id]);

  // The stream's topics, filtered to what the frame subscribed to (which its grants opened), reach the frame shown.
  useEffect(
    () =>
      onStreamHeard((heard) => {
        if (heard.kind === "artifact") {
          return;
        }
        const topics =
          heard.kind === "resync"
            ? [...subscribed.current]
            : relayedTopics(heard.topics, screen.pluginId, subscribed.current);
        if (topics.length > 0 && shown !== null) {
          post(pages.current.get(shown)?.contentWindow ?? null, { kind: "changed", topics, v: 1 });
        }
      }),
    [screen.pluginId, shown],
  );

  const onMessage = (read: Read, _from: string, win: Window | null): void => {
    if (read.kind === "malformed") {
      setFailure({ kind: "malformed" });
    } else if (read.kind === "message") {
      const host = { main: dock.main, project: dock.project, screen, win };
      const message = read.message;
      if (message.kind === "action") {
        answerAction(
          {
            ...host,
            setBadge: (badge) => dock.screens.setBadge(screen.key, badge),
            setSubtitle: (subtitle) => dock.screens.setSubtitle(screen.key, subtitle),
            openArtifact: dock.openArtifact,
          },
          message.id,
          message.action,
        );
      } else if (message.kind === "subscribe") {
        const denied = subscribeDenied(screen.permissions, message.topics);
        if (denied === null) {
          subscribed.current = new Set(message.topics);
        }
        post(
          win,
          resultFrame(
            message.id,
            denied === null ? { ok: true, value: null } : { error: denied, ok: false },
          ),
        );
      } else if (message.kind === "call") {
        void answerCall(host, message.id, message.op, message.params);
      } else if (message.kind === "follow") {
        answerFollow(host, follows.current, message);
      }
    }
  };

  if (!granted) {
    const plugin = plugins.data?.plugins.find((candidate) => candidate.id === screen.pluginId);
    return (
      <NeedsReview onReview={() => setReviewing(true)} title={screen.title}>
        {plugin === undefined ? null : (
          <ConsentDialog onOpenChange={setReviewing} open={reviewing} plugin={plugin} />
        )}
      </NeedsReview>
    );
  }
  if (failed !== null) {
    return (
      <FailedScreen
        details={details}
        failure={failed}
        onDetails={() => setDetails((on) => !on)}
        onReload={onReload}
        title={screen.title}
      />
    );
  }
  if (src === null) {
    return <Skeleton className="m-4 flex-1" />;
  }
  const onReady = (_from: string, win: Window | null): void => {
    subscribed.current = new Set();
    setReady(true);
    // A page that says ready again is a new document: what the old one followed is no one's now.
    leaveFollows();
    post(
      win,
      initFrame({
        grants: screen.permissions,
        host: { contract: CONTRACT, overlord_version: overlordVersion },
        plugin: {
          id: screen.pluginId,
          screen: screen.screenId,
          version: screen.version,
          workspace: { name: dock.workspace },
        },
        theme: themeNow(),
      }),
    );
  };
  return (
    <div className="relative flex min-h-0 flex-1 flex-col">
      <SandboxFrame<Read>
        frame={frame}
        inert={false}
        isReady={isReady}
        keyOf={keyOf}
        loading={null}
        onFailed={() => setFailure({ kind: "not-ready" })}
        onMessage={onMessage}
        onReady={onReady}
        onShown={setShown}
        pages={pages}
        read={readBridge}
        sandbox={SANDBOX}
        shown={shown}
        src={src}
        title={screen.title}
      />
      {ready ? null : (
        <Skeleton
          aria-label={`Opening ${screen.title}`}
          className="absolute inset-4"
          role="status"
        />
      )}
    </div>
  );
}

function NeedsReview({
  children,
  onReview,
  title,
}: {
  readonly children: React.ReactNode;
  readonly onReview: () => void;
  readonly title: string;
}) {
  return (
    <div className="grid flex-1 place-items-center p-6 text-center">
      <div className="flex flex-col items-center gap-3">
        <p className="font-medium text-foreground text-sm">Needs your review</p>
        <p className="max-w-xs text-muted-foreground text-sm">
          {title} runs only once you have reviewed what it asks for.
        </p>
        <Button onClick={onReview} size="sm" variant="outline">
          Review
        </Button>
        {children}
      </div>
    </div>
  );
}

function FailedScreen({
  details,
  failure,
  onDetails,
  onReload,
  title,
}: {
  readonly details: boolean;
  readonly failure: FrameFailure;
  readonly onDetails: () => void;
  readonly onReload: () => void;
  readonly title: string;
}) {
  return (
    <div className="grid flex-1 place-items-center p-6 text-center">
      <div className="flex flex-col items-center gap-3">
        <p className="font-medium text-foreground text-sm">{title} didn't start</p>
        <div className="flex gap-2">
          <Button onClick={onReload} size="sm" variant="outline">
            Reload
          </Button>
          <Button aria-expanded={details} onClick={onDetails} size="sm" variant="ghost">
            Details
          </Button>
        </div>
        {details ? (
          <p className="max-w-xs text-left text-muted-foreground text-sm">
            {failureDetails(failure)}
          </p>
        ) : null}
      </div>
    </div>
  );
}
