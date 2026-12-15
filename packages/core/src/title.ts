import type { Vocab } from "@overlord/api/vocab";
import { decodeSegment } from "./links";
import { word } from "./vocab";

/** Each page's name, in the tab and in a screen reader's announcement of the page it landed on. */
const TITLES: readonly (readonly [RegExp, string | ((v: Vocab) => string)])[] = [
  [/^\/tasks/u, (v) => word(v, "ticket", { many: true, sentence: true })],
  [/^\/inbox/u, "Inbox"],
  [/^\/processes/u, "Processes"],
  [/^\/roles/u, (v) => word(v, "special-roles", { many: true, sentence: true })],
  [/^\/schedules/u, "Schedules"],
  [/^\/settings/u, "Settings"],
  [/^\/login/u, "Sign in"],
  [/^\/enroll/u, "Add a passkey"],
  [/^\/setup/u, "Set up"],
  [/^\/artifact\//u, "Artifact"],
  [/^\/$/u, "Chat"],
];

/** A session's chat, named by the session: two open chats tell apart in the tab strip. */
const SESSION_CHAT = /^\/sessions\/([^/]+)/u;

/** The product's name, not the vocabulary's word for a workspace: it never changes with the workspace's words. */
const PRODUCT = "overlord";

function pageOf(pathname: string, vocab: Vocab): string {
  const session = SESSION_CHAT.exec(pathname)?.[1];
  if (session !== undefined) {
    return `${decodeSegment(session)} · Chat`;
  }
  const page = TITLES.find(([pattern]) => pattern.test(pathname))?.[1] ?? "Panel";
  return typeof page === "string" ? page : page(vocab);
}

/**
 * `Inbox · <workspace> · overlord`: the workspace named once known, which the rail no longer shows; the work items'
 * page in the workspace's own word for them.
 */
export function titleOf(pathname: string, workspace: string | null, vocab: Vocab): string {
  return [pageOf(pathname, vocab), workspace, PRODUCT].filter((part) => part !== null).join(" · ");
}
