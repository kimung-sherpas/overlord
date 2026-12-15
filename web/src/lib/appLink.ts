import { useRouter } from "@tanstack/react-router";
import type { MouseEvent } from "react";

/**
 * How a link to one of this web app's own pages opens: in the window it was clicked in, through the router, so an
 * artifact or a chat link a session wrote never opens a second Overlord. Null for any other link (another origin, an API
 * or file route, no router in a story), which keeps opening a tab. A modified click (⌘, Ctrl, Shift, middle) is the
 * browser's: a new tab when the user asks for one.
 */
export function useAppLinkClick(
  href: string | undefined,
): ((event: MouseEvent<HTMLAnchorElement>) => void) | null {
  const router = useRouter({ warn: false });
  if (router == null || href === undefined) {
    return null;
  }
  let url: URL;
  try {
    url = new URL(href, window.location.href);
  } catch {
    return null;
  }
  if (url.origin !== window.location.origin) {
    return null;
  }
  if (router.getMatchedRoutes(url.pathname)[2] === undefined) {
    return null;
  }
  const to = `${url.pathname}${url.search}${url.hash}`;
  return (event) => {
    if (
      event.defaultPrevented ||
      event.button !== 0 ||
      event.metaKey ||
      event.ctrlKey ||
      event.shiftKey ||
      event.altKey
    ) {
      return;
    }
    event.preventDefault();
    void router.navigate({ href: to });
  };
}
