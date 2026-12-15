/**
 * The dock's owner, mounted once by the shell: one `DockState` in a reducer (rules in `state.ts`), remembered per workspace
 * in this browser, the URL's `file`, `line` and `artifact` taken into it, the frame it is measured against, and the
 * three things a page hands the dock: the items its list opens as tabs (`ItemSlot`), a chat's cite function and the
 * opener for a path in a message. An artifact the change stream says was published opens in the Artifacts tab, the focus
 * left where it is. Everything the dock draws and everything that drives it reads `useDock()`; a consumer
 * of one concern reads its narrow hook instead (`useDockLayoutOrNull`, `useDockItemsOrNull`, `useDockTerminalsOrNull`,
 * `useDockPromptsOrNull`, `useDockCites`), which changes only when that concern does.
 */

import type { ResolvedFile } from "@overlord/api/files/resolve";
import { pluginsQuery } from "@overlord/api/plugins/query";
import { onStreamHeard } from "@overlord/api/shell/topicBus";
import type { Citation, CiteChannel, CiteSink } from "@overlord/core/chat/cite";
import {
  type DockItem,
  type DockMode,
  type DockState,
  type ItemKind,
  type ItemTab,
  itemOf,
  type PromptTab,
  type ScreenBadge,
  type ScreenTab,
  type Tab,
  type TerminalTab,
} from "@overlord/core/dock/state";
import { type FocusTarget, useDockController } from "@overlord/core/dock/useDockController";
import type { OpenParam } from "@overlord/core/files/search";
import type { ScreenRegistry } from "@overlord/core/plugins/registry";
import { useQuery } from "@tanstack/react-query";
import { useNavigate, useSearch } from "@tanstack/react-router";
import {
  createContext,
  type ReactNode,
  type RefObject,
  use,
  useCallback,
  useEffect,
  useEffectEvent,
  useMemo,
  useRef,
  useState,
} from "react";
import { FileOpener } from "@/components/fileLinks";
import { useIsMobile } from "@/components/ui/use-mobile";
import { browserStore } from "@/lib/storage";
import { useWidth } from "@/lib/useWidth";

/** The dock's state is remembered in this browser's storage. */

export type DockApi = {
  /** The workspace is one overlordd records: there is a dock to draw. */
  readonly enabled: boolean;
  readonly project: string;
  /** The workspace's name, as a plugin screen is told it; the key stands in while it has none. */
  readonly workspace: string;
  /** The workspace's main session; null before one exists. */
  readonly main: string | null;
  readonly state: DockState;
  readonly mode: DockMode;
  readonly tabs: readonly Tab[];
  /** The tab that shows. */
  readonly active: Tab;
  /** The dock is on screen: the column unfolded, or the sheet open. */
  readonly visible: boolean;
  /** The column's width as drawn, in pixels. */
  readonly width: number;
  /** The frame the dock is measured against, the element that holds the page and the dock; null until it is drawn. */
  readonly frame: HTMLDivElement | null;
  /** The frame's callback ref: measured from the moment it is set, however late the dock turns on. */
  readonly setFrame: (el: HTMLDivElement | null) => void;
  readonly frameWidth: number | null;
  /** Opens `open` in the Files tab, replacing its file, and pushes `?file=` onto the URL. */
  readonly openFile: (open: OpenParam) => void;
  readonly fileBack: () => void;
  readonly fileForward: () => void;
  readonly closeFiles: () => void;
  /** Opens artifact `id` in the Artifacts tab and pushes `?artifact=` onto the URL. */
  readonly openArtifact: (id: string) => void;
  /** `openArtifact` without taking the focus: an artifact a session just published, shown where the user is. */
  readonly showArtifact: (id: string) => void;
  readonly closeArtifacts: () => void;
  /** Opens the notification centre as a tab and shows it. */
  readonly openNotifications: () => void;
  readonly closeNotifications: () => void;
  readonly activate: (tab: Tab) => void;
  /** The plugin screens the dock lists, from the plugins overlordd loaded. */
  readonly registry: ScreenRegistry;
  /** What a plugin screen's frame and the + menu do to the dock. */
  readonly screens: {
    readonly open: (key: ScreenTab) => void;
    readonly close: (key: ScreenTab) => void;
    readonly setBadge: (key: ScreenTab, badge: ScreenBadge | null) => void;
    readonly setSubtitle: (key: ScreenTab, text: string | null) => void;
  };
  /** Unfolds the column, or opens the sheet, and puts the focus on the active tab. */
  readonly show: () => void;
  /** Folds the column, or closes the sheet, and puts the focus on the page head's dock button. */
  readonly hide: () => void;
  /** Folds the column, or closes the sheet, leaving the focus where it is (the caller moves it). */
  readonly fold: () => void;
  /** Sets the sheet's open state without moving the focus (the sheet's own dialog does that). */
  readonly setSheetOpen: (open: boolean) => void;
  readonly setWidth: (px: number) => void;
  readonly setFull: (on: boolean) => void;
  /**
   * The items a list page opens beside its table, one tab each (`ItemSlot`): the calls it makes, and where each tab's
   * body is, for the page to draw the shown item's panel into.
   */
  readonly items: {
    /** Opens the item's tab and shows it, unfolding the dock; an open item's tab is shown, never doubled. */
    readonly open: (item: DockItem) => void;
    /** Refreshes an open item's title and icons. */
    readonly sync: (item: DockItem) => void;
    /** Closes the item's tab, and tells the page that opened it when it is the one it shows. */
    readonly close: (key: ItemTab) => void;
    /** Closes every tab of `kind`: its page is gone. */
    readonly drop: (kind: ItemKind) => void;
    /** Each open item tab's body element. */
    readonly hosts: ReadonlyMap<ItemTab, HTMLElement>;
    readonly setHost: (key: ItemTab, el: HTMLElement | null) => void;
    /** A page's answers for its kind of item; the dock calls them as the user acts on a tab. Registers until the returned function runs. */
    readonly register: (kind: ItemKind, page: ItemPage) => () => void;
  };
  /** The user's terminals, one tab each: `open` shows one the API just started, `close` ends its shell and its tab. */
  readonly terminals: {
    readonly open: (id: string, title: string) => void;
    readonly close: (key: TerminalTab) => Promise<void>;
  };
  /** The live sessions' system prompts, one tab each, owned by no page. */
  readonly prompts: {
    readonly open: (session: string) => void;
    readonly close: (key: PromptTab) => void;
  };
  /** A mounted chat's cite function and unsent citations by session, registered by `SessionChat`. */
  readonly citeChannels: ReadonlyMap<string, CiteChannel>;
  readonly registerCiteChannel: (session: string, channel: CiteChannel) => () => void;
  /** Keeps a citation for `session`'s chat while it is not on screen; the chat takes it into its composer when it mounts. */
  readonly queueCite: (session: string, citation: Citation, queueKey?: string) => void;
  /** The citations kept for `session`, cleared: a chat calls it once mounted. */
  readonly takeQueuedCites: (session: string) => readonly {
    readonly citation: Citation;
    readonly queueKey: string | undefined;
  }[];
  /** The latest focus request; consumers match `target` and act when `request` changes. */
  readonly focus: { readonly target: FocusTarget; readonly request: number } | null;
  /** The last request a consumer answered (`useFocusRequest`). */
  readonly focusAnswered: RefObject<number | null>;
};

/** What a list page does when the user acts on one of its item tabs: its row is the URL's selection, so both move the URL. */
export type ItemPage = {
  /** The tab of item `id` was shown: select its row. */
  readonly select: (id: string) => void;
  /** The tab of item `id` was closed: deselect it when it is the selected one. */
  readonly close: (id: string) => void;
};

/** The dock's place on the page: column or sheet, shown or folded, its width and the frame it is measured against. */
export type DockLayout = Pick<
  DockApi,
  | "fold"
  | "frame"
  | "frameWidth"
  | "hide"
  | "mode"
  | "setFrame"
  | "setFull"
  | "setSheetOpen"
  | "setWidth"
  | "show"
  | "visible"
  | "width"
>;
export type DockItems = DockApi["items"];
export type DockTerminals = DockApi["terminals"];
export type DockPrompts = DockApi["prompts"];
/** The chats' cite channels and the citations kept for a chat not on screen. */
export type DockCites = Pick<
  DockApi,
  "citeChannels" | "queueCite" | "registerCiteChannel" | "takeQueuedCites"
>;
type DockFocus = Pick<DockApi, "focus" | "focusAnswered">;

const DockContext = createContext<DockApi | null>(null);
const DockLayoutContext = createContext<DockLayout | null>(null);
const DockItemsContext = createContext<DockItems | null>(null);
const DockTerminalsContext = createContext<DockTerminals | null>(null);
const DockPromptsContext = createContext<DockPrompts | null>(null);
const DockCitesContext = createContext<DockCites | null>(null);
const DockFocusContext = createContext<DockFocus | null>(null);

function inShell<T>(value: T | null, hook: string): T {
  if (value === null) {
    throw new Error(
      `${hook} was called outside DockProvider: mount it in the shell, above the page`,
    );
  }
  return value;
}

/** The dock's api; throws outside the shell, where nothing may drive the dock. */
export function useDock(): DockApi {
  return inShell(use(DockContext), "useDock");
}

/** The dock's api, or null outside the shell (a story or a test of one control). */
export function useDockOrNull(): DockApi | null {
  return use(DockContext);
}

/** The dock's layout, or null outside the shell. */
export function useDockLayoutOrNull(): DockLayout | null {
  return use(DockLayoutContext);
}

/** The dock's item tabs, or null outside the shell. */
export function useDockItemsOrNull(): DockItems | null {
  return use(DockItemsContext);
}

/** The dock's terminal tabs, or null outside the shell. */
export function useDockTerminalsOrNull(): DockTerminals | null {
  return use(DockTerminalsContext);
}

/** The dock's system-prompt tabs, or null outside the shell. */
export function useDockPromptsOrNull(): DockPrompts | null {
  return use(DockPromptsContext);
}

/** The chats' cite channels; throws outside the shell. */
export function useDockCites(): DockCites {
  return inShell(use(DockCitesContext), "useDockCites");
}

/**
 * Runs `onFocus` when the dock asks for the focus on `target`, once per request: a consumer that mounts later (the
 * column swapped for the sheet on a resize) does not take the focus again for a request already answered.
 */
export function useFocusRequest(target: FocusTarget, onFocus: () => void): void {
  const { focus, focusAnswered } = inShell(use(DockFocusContext), "useFocusRequest");
  const run = useEffectEvent((request: number) => {
    if (focusAnswered.current !== request) {
      focusAnswered.current = request;
      onFocus();
    }
  });
  const request = focus?.target === target ? focus.request : null;
  useEffect(() => {
    if (request !== null) {
      run(request);
    }
  }, [request]);
}

/** The cite function of `session`'s chat while it is on screen, null otherwise: Artifacts cites into that chat's composer. */
export function useCiteSink(session: string): CiteSink | null {
  return useDockCites().citeChannels.get(session)?.cite ?? null;
}

export function DockProvider({
  enabled = true,
  project,
  workspace,
  main,
  children,
}: {
  readonly enabled?: boolean;
  readonly project: string;
  readonly workspace?: string | null;
  readonly main: string | null;
  readonly children: ReactNode;
}) {
  const phone = useIsMobile();
  const navigate = useNavigate();
  const search = useSearch({ strict: false });
  const [frame, setFrame] = useState<HTMLDivElement | null>(null);
  const frameWidth = useWidth(frame);
  const [itemHosts, setItemHosts] = useState<ReadonlyMap<ItemTab, HTMLElement>>(new Map());
  const pages = useRef(new Map<ItemKind, ItemPage>());

  const pushSearch = useCallback(
    (patch: Record<string, unknown>, replace: boolean) =>
      void navigate({ replace, search: (prev) => ({ ...prev, ...patch }), to: "." }),
    [navigate],
  );
  const plugins = useQuery({ ...pluginsQuery(project), enabled });
  const dock = useDockController({
    enabled,
    frameWidth,
    phone,
    project,
    pushSearch,
    store: browserStore,
    url: { artifact: search.artifact ?? null, file: search.file, line: search.line },
    view: plugins.data,
  });

  const toggleFromKeyboard = useEffectEvent((event: KeyboardEvent) => {
    if (enabled && event.code === "KeyB" && event.altKey && (event.metaKey || event.ctrlKey)) {
      event.preventDefault();
      // Folded from the keyboard, the focus stays where the user was typing unless it was inside the dock.
      const inDock = document.activeElement?.closest("[data-dock]") != null;
      if (dock.visible && inDock) {
        dock.hide();
      } else if (dock.visible) {
        dock.fold();
      } else {
        dock.show();
      }
    }
  });
  useEffect(() => {
    const onKeyDown = (event: KeyboardEvent) => toggleFromKeyboard(event);
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, []);

  const setItemHost = useCallback((key: ItemTab, el: HTMLElement | null) => {
    setItemHosts((was) => {
      if ((was.get(key) ?? null) === el) {
        return was;
      }
      const next = new Map(was);
      if (el === null) {
        next.delete(key);
      } else {
        next.set(key, el);
      }
      return next;
    });
  }, []);
  const registerItemPage = useCallback((kind: ItemKind, page: ItemPage) => {
    pages.current.set(kind, page);
    return () => {
      if (pages.current.get(kind) === page) {
        pages.current.delete(kind);
      }
    };
  }, []);

  // A session of the workspace published an artifact: it shows here, in the window the user already has open.
  const showPublished = useEffectEvent((id: string) => dock.showArtifact(id));
  useEffect(() => {
    if (!enabled) {
      return;
    }
    return onStreamHeard((heard) => {
      if (heard.kind === "artifact") {
        showPublished(heard.id);
      }
    });
  }, [enabled]);

  const { activate, items, state } = dock;
  // A tab shown by the user selects its row on the page that owns it; the page draws the panel in the tab's body.
  const activateTab = useCallback(
    (tab: Tab) => {
      activate(tab);
      const item = itemOf(state, tab);
      if (item !== null) {
        pages.current.get(item.kind)?.select(item.id);
      }
    },
    [activate, state],
  );
  const closeItem = useCallback(
    (key: ItemTab) => {
      const item = itemOf(state, key);
      items.close(key);
      if (item !== null) {
        pages.current.get(item.kind)?.close(item.id);
      }
    },
    [items, state],
  );
  const api = useMemo<DockApi>(
    () => ({
      ...dock,
      activate: activateTab,
      enabled,
      frame,
      frameWidth,
      items: {
        ...items,
        close: closeItem,
        hosts: itemHosts,
        register: registerItemPage,
        setHost: setItemHost,
      },
      main,
      project,
      setFrame,
      workspace: workspace ?? project,
    }),
    [
      activateTab,
      closeItem,
      dock,
      enabled,
      frame,
      frameWidth,
      itemHosts,
      items,
      main,
      project,
      registerItemPage,
      setItemHost,
      workspace,
    ],
  );

  const { fold, hide, mode, setFull, setSheetOpen, setWidth, show, visible, width } = dock;
  const layout = useMemo<DockLayout>(
    () => ({
      fold,
      frame,
      frameWidth,
      hide,
      mode,
      setFrame,
      setFull,
      setSheetOpen,
      setWidth,
      show,
      visible,
      width,
    }),
    [fold, frame, frameWidth, hide, mode, setFull, setSheetOpen, setWidth, show, visible, width],
  );
  const { citeChannels, queueCite, registerCiteChannel, takeQueuedCites } = dock;
  const cites = useMemo<DockCites>(
    () => ({ citeChannels, queueCite, registerCiteChannel, takeQueuedCites }),
    [citeChannels, queueCite, registerCiteChannel, takeQueuedCites],
  );
  const { focus, focusAnswered } = dock;
  const focusRequest = useMemo<DockFocus>(() => ({ focus, focusAnswered }), [focus, focusAnswered]);

  const { openFile } = dock;
  const opener = useCallback(
    (file: ResolvedFile) => openFile({ file: file.resolved, line: file.line }),
    [openFile],
  );
  return (
    <DockContext value={api}>
      <DockLayoutContext value={layout}>
        <DockItemsContext value={api.items}>
          <DockTerminalsContext value={dock.terminals}>
            <DockPromptsContext value={dock.prompts}>
              <DockCitesContext value={cites}>
                <DockFocusContext value={focusRequest}>
                  <FileOpener value={opener}>{children}</FileOpener>
                </DockFocusContext>
              </DockCitesContext>
            </DockPromptsContext>
          </DockTerminalsContext>
        </DockItemsContext>
      </DockLayoutContext>
    </DockContext>
  );
}
