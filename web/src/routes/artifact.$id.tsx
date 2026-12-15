import { meQuery, SessionGone } from "@overlord/api/auth";
import { lastProject } from "@overlord/core/lastProject";
import { createFileRoute, redirect } from "@tanstack/react-router";
import { z } from "zod";
import { env } from "@/env";
import { ArtifactAlone } from "@/features/artifacts/ArtifactAlone";
import { browserStore } from "@/lib/storage";

/**
 * One artifact alone, in a window of its own (the Artifacts tab's Open in its own window): outside `_authed`, so no shell
 * draws and no second Overlord opens. It asks for a session the way the shell does.
 */
export const Route = createFileRoute("/artifact/$id")({
  validateSearch: z.object({
    project: z.string().default(() => lastProject(browserStore, env.VITE_OVERLORD_PROJECT)),
  }),
  beforeLoad: async ({ context, location }) => {
    try {
      await context.queryClient.ensureQueryData(meQuery);
    } catch (thrown) {
      if (thrown instanceof SessionGone) {
        throw redirect({ search: { redirect: location.href }, to: "/login" });
      }
      throw thrown;
    }
  },
  component: Alone,
});

function Alone() {
  const { id } = Route.useParams();
  const { project } = Route.useSearch();
  return <ArtifactAlone artifactId={id} project={project} />;
}
