/**
 * What the change stream heard, for the readers that are not queries: a plugin frame's `changed` relay, and the dock,
 * which shows an artifact a session just published. The stream publishes each `changed` event's topics, each `artifact`
 * event, and a `resync` when it opened again after a gap, since topics may have moved unheard. A listener is told for
 * every workspace's stream; the one stream the shell holds is its own workspace's.
 */

export type StreamHeard =
  | { readonly kind: "topics"; readonly topics: readonly string[] }
  | { readonly kind: "artifact"; readonly id: string; readonly session: string }
  | { readonly kind: "resync" };

type Listener = (heard: StreamHeard) => void;

const listeners = new Set<Listener>();

/** Calls `listener` for everything the stream hears from now on; returns the function that stops it. */
export function onStreamHeard(listener: Listener): () => void {
  listeners.add(listener);
  return () => {
    listeners.delete(listener);
  };
}

/** Tells every listener what the stream heard. */
export function publishStreamHeard(heard: StreamHeard): void {
  for (const listener of [...listeners]) {
    listener(heard);
  }
}
