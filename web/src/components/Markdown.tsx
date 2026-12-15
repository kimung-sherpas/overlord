import { fileUrl, useFile } from "@overlord/api/files/useFile";
import { langOfFence } from "@overlord/core/files/highlight/languages";
import { BLOCK, linesOf } from "@overlord/core/files/highlight/protocol";
import { docTarget, fileOfUrl, isPicturePath, remarkFilePaths } from "@overlord/core/files/paths";
import { ANCHOR_ATTR, markHeadings } from "@overlord/core/markdown/headings";
import { remarkLineBreaks } from "@overlord/core/markdown/lineBreaks";
import { hostPath, INCOMPLETE, safeUrl } from "@overlord/core/markdown/urls";
import { CheckIcon, CopyIcon } from "lucide-react";
import {
  type ComponentProps,
  type ComponentType,
  createContext,
  Fragment,
  type MouseEvent,
  memo,
  type ReactNode,
  use,
  useMemo,
  useRef,
} from "react";
import remarkGfm from "remark-gfm";
import { type Components, Streamdown } from "streamdown";
import { FileLink, FileOpener, useFileLinks } from "@/components/fileLinks";
import { Tokens } from "@/components/highlight/Tokens";
import { useHighlight } from "@/components/highlight/useHighlight";
import { useAppLinkClick } from "@/lib/appLink";
import { useCopy } from "@/lib/copy";
import { Button } from "./ui/button";

/** What draws a picture on the host: `src` is its image route, `path` where it is on the host, `name` what to call it. */
export type MarkdownImage = ComponentType<{
  readonly src: string;
  readonly path: string;
  readonly name: string;
}>;

/** For text whose pictures are never drawn (a note): every picture is dropped. */
export const NoImage: MarkdownImage = () => null;

/** The Markdown file being read: its folder, which its relative URLs lead from, and what draws its pictures. */
type Doc = { readonly dir: string; readonly image: MarkdownImage };

/** Null in the chat, whose relative URLs lead nowhere on the host. */
const DocContext = createContext<Doc | null>(null);

/** A link inside prose: the prose link colour (darker in the chat), a thin underline set clear of descenders. */
const LINK =
  "text-prose-link underline decoration-[0.06em] underline-offset-[0.2em] [overflow-wrap:anywhere]";

/** A `#id` link in a Markdown file: scrolls to its heading of that slug, the page's own URL untouched. */
function FragmentLink({ id, children }: { readonly id: string; readonly children: ReactNode }) {
  const go = (event: MouseEvent<HTMLAnchorElement>): void => {
    event.preventDefault();
    const headings = [
      ...(event.currentTarget
        .closest("[data-markdown-doc]")
        ?.querySelectorAll<HTMLElement>(`[${ANCHOR_ATTR}]`) ?? []),
    ];
    const heading =
      headings.find((h) => h.dataset.anchor === id) ??
      headings.find((h) => h.dataset.anchor === id.toLowerCase());
    heading?.scrollIntoView({ block: "start" });
  };
  return (
    <a className={LINK} href={`#${id}`} onClick={go}>
      {children}
    </a>
  );
}

/**
 * A link from a Markdown file to another file: the `FileLink` that opens it in the same panel once the read succeeds,
 * its words alone while it is read, when it may not be, or with no panel to open it in.
 */
function DocFileLink({ path, children }: { readonly path: string; readonly children: ReactNode }) {
  const open = use(FileOpener);
  const read = useFile(path, open !== null);
  if (open === null || read.data === undefined) {
    return children;
  }
  const file = { kind: read.data.kind, line: null, path, resolved: path, size: read.data.size };
  return (
    <FileLink code={false} file={file} open={open}>
      {children}
    </FileLink>
  );
}

/** A link from a Markdown file to a picture: the picture itself, the link's words its caption. */
function DocFigure({
  image: Image,
  path,
  children,
}: {
  readonly image: MarkdownImage;
  readonly path: string;
  readonly children: ReactNode;
}) {
  return (
    <span className="inline-flex max-w-full flex-col items-start gap-1 align-top">
      <Image
        name={typeof children === "string" ? children : "Image"}
        path={path}
        src={fileUrl(path)}
      />
      <span className="text-[0.875em] text-muted-foreground">{children}</span>
    </span>
  );
}

/**
 * A link: a path the chat may open draws as its `FileLink`, one it may not as its words; a link whose URL is still
 * streaming as its words in the link's colour. In a Markdown file a relative link leads from the file's folder: `#id`
 * to its heading, a picture drawn in place, another file opened in the panel. A page of this app opens in place; any
 * other link opens a tab.
 */
function Anchor({ node: _, href, children, ...props }: ComponentProps<"a"> & { node?: unknown }) {
  const links = useFileLinks();
  const doc = use(DocContext);
  if (href?.startsWith(INCOMPLETE) === true) {
    return <span className={LINK}>{children}</span>;
  }
  const raw = typeof href === "string" ? fileOfUrl(href) : null;
  if (raw !== null) {
    const file = links?.resolved.get(raw);
    return file === undefined || links === null ? (
      children
    ) : (
      <FileLink code={false} file={file} open={links.open}>
        {children}
      </FileLink>
    );
  }
  const target = doc === null || typeof href !== "string" ? null : docTarget(doc.dir, href);
  if (target?.kind === "fragment") {
    return <FragmentLink id={target.id}>{children}</FragmentLink>;
  }
  if (target?.kind === "file" && doc !== null) {
    return isPicturePath(target.path) ? (
      <DocFigure image={doc.image} path={target.path}>
        {children}
      </DocFigure>
    ) : (
      <DocFileLink path={target.path}>{children}</DocFileLink>
    );
  }
  return (
    <WebLink href={href} {...props}>
      {children}
    </WebLink>
  );
}

/** A URL: a page of this app opens in place (`useAppLinkClick`), any other in a tab. */
function WebLink({ href, children, ...props }: ComponentProps<"a">) {
  const inApp = useAppLinkClick(href);
  return inApp === null ? (
    <a className={LINK} href={href} rel="noreferrer" target="_blank" {...props}>
      {children}
    </a>
  ) : (
    <a className={LINK} href={href} {...props} onClick={inApp}>
      {children}
    </a>
  );
}

/** Inline code; one that is exactly a path the chat may open draws as its `FileLink`. */
function InlineCode({ node: _, children, ...props }: ComponentProps<"code"> & { node?: unknown }) {
  const links = useFileLinks();
  const file = typeof children === "string" ? links?.resolved.get(children.trim()) : undefined;
  if (
    file !== undefined &&
    links !== null &&
    typeof children === "string" &&
    !children.includes("\n")
  ) {
    return (
      <FileLink code={true} file={file} open={links.open}>
        {children}
      </FileLink>
    );
  }
  return (
    <code
      className="rounded-[0.25em] bg-prose-code px-[0.3em] py-[0.1em] font-mono text-[0.875em] [overflow-wrap:anywhere]"
      {...props}
    >
      {children}
    </code>
  );
}

/** `#` and `##`: 20 px at a 16 px body, more space above than below, so a heading binds to what follows it. */
const HEADING =
  "mt-[1.75em] mb-[0.5em] max-w-(--measure) text-[1.25em] leading-[1.3] font-semibold text-balance first:mt-0";

/**
 * A fenced block: no wider than the prose (`--measure` in the chat, its column elsewhere); a line longer than that
 * scrolls sideways inside it (WCAG 1.4.10 exempts code), or wraps with Settings → Reading → Code blocks, and always
 * wraps when `wrap` (the file panel's, where nothing scrolls sideways). A copy button sits in its corner, shown on hover
 * or focus, its target 28 px. On touch, where nothing hovers, it is always there as the block's own right lane, a
 * finger's 44 px wide and as tall as the block, so it never sits over the code as it scrolls under it.
 */
function CodeBlock({
  node: _,
  wrap = false,
  ...props
}: ComponentProps<"pre"> & { node?: unknown; wrap?: boolean }) {
  const pre = useRef<HTMLPreElement>(null);
  const { copied, copy } = useCopy("The code couldn't be copied");
  return (
    <div className="group/code relative my-(--chat-para) max-w-(--measure) pointer-coarse:flex">
      {/* Focusable: a block wider than its room scrolls under the arrow keys too (WCAG 2.1.1). */}
      <pre
        className={`${wrap ? "whitespace-pre-wrap [overflow-wrap:anywhere]" : "overflow-x-auto"} rounded-lg outline-none focus-visible:ring-2 focus-visible:ring-ring border border-border-faint bg-prose-code px-4 py-3 font-mono text-[0.875em] leading-[1.6] pointer-coarse:min-w-0 pointer-coarse:flex-1 pointer-coarse:rounded-r-none pointer-coarse:border-r-0 [&_code]:rounded-none [&_code]:bg-transparent [&_code]:p-0 [&_code]:text-[1em]`}
        data-slot="code-block"
        ref={pre}
        tabIndex={wrap ? undefined : 0}
        {...props}
      />
      <Button
        aria-label={copied ? "Copied" : "Copy code"}
        className="absolute top-1.5 right-1.5 bg-card text-muted-foreground opacity-0 shadow-xs group-focus-within/code:opacity-100 group-hover/code:opacity-100 pointer-coarse:static pointer-coarse:h-auto pointer-coarse:min-h-11 pointer-coarse:w-11 pointer-coarse:items-start pointer-coarse:rounded-l-none pointer-coarse:border-border-faint pointer-coarse:bg-prose-code pointer-coarse:pt-3 pointer-coarse:opacity-100 pointer-coarse:shadow-none"
        onClick={() => copy((pre.current?.textContent ?? "").replace(/\n$/u, ""))}
        size="icon-sm"
        title={copied ? "Copied" : "Copy code"}
        variant="outline"
      >
        {copied ? <CheckIcon aria-hidden="true" /> : <CopyIcon aria-hidden="true" />}
      </Button>
    </div>
  );
}

/**
 * Theme-token styling for every block a session writes, on the chat's reading rhythm (docs/research/chat-readability.md):
 * sizes and spaces in `em` of the text around, so they follow the Reading setting. In the chat, prose, lists, headings,
 * quotes and code stop at the measure (`--measure`) and tables may widen to `--wide`; elsewhere neither is set and
 * they fill their column. A path, hash or URL with no break point wraps anywhere. Raw HTML in the text is not rendered:
 * without streamdown's `rehype-raw` it stays text. The elements drawn as the browser draws them are named so that
 * streamdown's own styling never applies.
 */
const COMPONENTS: Components = {
  p: ({ node: _, ...props }) => (
    <p className="my-(--chat-para) max-w-(--measure) text-pretty first:mt-0 last:mb-0" {...props} />
  ),
  a: Anchor,
  ul: ({ node: _, ...props }) => (
    <ul
      className="my-(--chat-para) max-w-(--measure) list-disc pl-[1.5em] first:mt-0 last:mb-0 [&_ol]:my-[0.25em] [&_ul]:my-[0.25em]"
      {...props}
    />
  ),
  ol: ({ node: _, ...props }) => (
    <ol
      className="my-(--chat-para) max-w-(--measure) list-decimal pl-[1.5em] first:mt-0 last:mb-0 [&_ol]:my-[0.25em] [&_ul]:my-[0.25em]"
      {...props}
    />
  ),
  li: ({ node: _, ...props }) => (
    <li
      className="my-[0.25em] pl-[0.25em] marker:text-muted-foreground [&>p]:my-[0.5em]"
      {...props}
    />
  ),
  h1: ({ node: _, ...props }) => <h3 className={HEADING} {...props} />,
  h2: ({ node: _, ...props }) => <h3 className={HEADING} {...props} />,
  h3: ({ node: _, ...props }) => (
    <h4
      className="mt-[1.5em] mb-[0.25em] max-w-(--measure) text-[1.0625em] leading-[1.4] font-semibold text-balance first:mt-0"
      {...props}
    />
  ),
  blockquote: ({ node: _, ...props }) => (
    <blockquote
      className="my-(--chat-para) max-w-(--measure) border-l-[3px] border-border-strong pl-[1em] text-muted-foreground"
      {...props}
    />
  ),
  code: ({ node: _, className, ...props }) =>
    className === undefined ? (
      <InlineCode {...props} />
    ) : (
      <code className={`font-mono ${className}`} {...props} />
    ),
  pre: CodeBlock,
  table: ({ node: _, ...props }) => (
    <div
      className="my-(--chat-para) w-max min-w-full max-w-[var(--wide,100%)] overflow-x-auto rounded-sm outline-none focus-visible:ring-2 focus-visible:ring-ring"
      // biome-ignore lint/a11y/noNoninteractiveTabindex: a table wider than its room scrolls under the arrow keys too.
      tabIndex={0}
    >
      {/* Words break only to fit the table's width, never to shrink a column below its longest word: inline code and
          links, which break anywhere in prose, keep their words whole here and the table scrolls instead. */}
      <table
        className="w-full border-collapse text-[0.9375em] leading-[1.5] tabular-nums [overflow-wrap:break-word] [&_a]:[overflow-wrap:break-word] [&_code]:[overflow-wrap:break-word]"
        {...props}
      />
    </div>
  ),
  th: ({ node: _, ...props }) => (
    <th
      className="border-b border-border-strong px-3 py-1.5 text-left align-bottom font-semibold"
      {...props}
    />
  ),
  td: ({ node: _, ...props }) => (
    <td className="border-b border-border-faint px-3 py-1.5 align-top" {...props} />
  ),
  hr: () => <hr className="my-[1.5em] max-w-(--measure) border-border" />,
  h4: "h4",
  h5: "h5",
  h6: "h6",
  strong: "strong",
  sub: "sub",
  sup: "sup",
  tbody: "tbody",
  thead: "thead",
  tr: "tr",
};

/**
 * `COMPONENTS` where nothing scrolls sideways (the file panel's): a fenced block wraps its lines, and a table takes its
 * column's width, its words breaking anywhere and its pictures shrinking to fit their cells.
 */
const FIT_COMPONENTS: Components = {
  ...COMPONENTS,
  pre: (props) => <CodeBlock wrap={true} {...props} />,
  table: ({ node: _, ...props }) => (
    <div className="my-(--chat-para)">
      <table
        className="w-full border-collapse text-[0.9375em] leading-[1.5] tabular-nums [overflow-wrap:anywhere]"
        {...props}
      />
    </div>
  ),
};

/**
 * A picture on the host drawn by `Image` (several in one paragraph line up), a relative one in a Markdown file from the
 * file's folder; none while its URL is still streaming; any other as a link to it.
 */
function imageComponent(Image: MarkdownImage): NonNullable<Components["img"]> {
  return function HostPicture({ alt, src }) {
    const doc = use(DocContext);
    if (typeof src === "string" && src.startsWith(INCOMPLETE)) {
      return null;
    }
    const target = doc === null || typeof src !== "string" ? null : docTarget(doc.dir, src);
    const path =
      target?.kind === "file" ? target.path : typeof src === "string" ? hostPath(src) : null;
    if (path === null) {
      return (
        <a
          className={LINK}
          href={typeof src === "string" ? src : undefined}
          rel="noreferrer"
          target="_blank"
        >
          {alt || src}
        </a>
      );
    }
    return <Image name={alt || "Image"} path={path} src={fileUrl(path)} />;
  };
}

/**
 * A fenced block coloured in its info string's language as the highlight worker answers, plain until then; inline
 * code as `COMPONENTS` draws it.
 */
function Fence({
  node: _,
  className,
  children,
  ...props
}: ComponentProps<"code"> & { node?: unknown }) {
  const text = typeof children === "string" ? children.replace(/\n$/u, "") : "";
  const blocks = useHighlight(
    text,
    langOfFence(/language-(\S+)/u.exec(className ?? "")?.[1] ?? ""),
  );
  if (className === undefined) {
    return <InlineCode {...props}>{children}</InlineCode>;
  }
  if (blocks === null) {
    return (
      <code className={`font-mono ${className}`} {...props}>
        {children}
      </code>
    );
  }
  return (
    <code className={`font-mono ${className}`} {...props}>
      {linesOf(text).map((line, i) => {
        const tokens = blocks[Math.floor(i / BLOCK)]?.[i % BLOCK];
        return (
          // biome-ignore lint/suspicious/noArrayIndexKey: a line is its place in the block.
          <Fragment key={i}>
            {i > 0 ? "\n" : null}
            {tokens === undefined ? line : <Tokens line={tokens} />}
          </Fragment>
        );
      })}
    </code>
  );
}

/** GFM, then each path in plain text as its link; no raw HTML pass, so HTML in the text stays text. */
const REMARK = [remarkGfm, remarkFilePaths];
/** `REMARK`, with each newline of a paragraph a line break: a note's writer, unlike a file's, means the lines apart. */
const REMARK_BREAKS = [...REMARK, remarkLineBreaks];
const REHYPE: [] = [];

/** Each heading marked (`ANCHOR_ATTR`) with its slug, for the file's `#id` links to scroll to. */
const REHYPE_DOC = [() => markHeadings];

/**
 * Rendered in blocks, memoised on its props: only the streaming reply re-parses, and of it only its last block.
 * `streaming` closes what the reply has not closed yet (`**bold`, a link without its URL) so it draws as it will once
 * done; a settled text is drawn as written. `highlight` colours fenced blocks and `fit` keeps every block within the
 * column's width (`FIT_COMPONENTS`): the file panel's, never the chat's. `dir` is the folder of the Markdown file being
 * read, which its relative pictures and links lead from; the chat has none. `breaks` keeps a note's single newlines as
 * line breaks.
 */
export const Markdown = memo(function MarkdownView({
  image,
  text,
  dir,
  highlight = false,
  fit = false,
  streaming = false,
  breaks = false,
}: {
  readonly image: MarkdownImage;
  readonly text: string;
  readonly dir?: string;
  readonly highlight?: boolean;
  readonly fit?: boolean;
  readonly streaming?: boolean;
  readonly breaks?: boolean;
}) {
  const components = useMemo(
    () => ({
      ...(fit ? FIT_COMPONENTS : COMPONENTS),
      img: imageComponent(image),
      ...(highlight ? { code: Fence } : {}),
    }),
    [image, highlight, fit],
  );
  const doc = useMemo(() => (dir === undefined ? null : { dir, image }), [dir, image]);
  const rendered = (
    <Streamdown
      components={components}
      parseIncompleteMarkdown={streaming}
      rehypePlugins={doc === null ? REHYPE : REHYPE_DOC}
      remarkPlugins={breaks ? REMARK_BREAKS : REMARK}
      urlTransform={safeUrl}
    >
      {text}
    </Streamdown>
  );
  return doc === null ? (
    rendered
  ) : (
    <DocContext value={doc}>
      <div data-markdown-doc="">{rendered}</div>
    </DocContext>
  );
});
