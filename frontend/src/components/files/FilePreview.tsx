import { useMemo, useState } from 'react';
import { ScrollableArea } from '@astryxdesign/core/ScrollableArea';
import { useFileStore } from '@/state/fileStore';
import { CodePreview } from './previews/CodePreview';
import { MarkdownPreview } from './previews/MarkdownPreview';
import { JsonPreview } from './previews/JsonPreview';
import { CsvPreview } from './previews/CsvPreview';
import { DiffPreview } from './previews/DiffPreview';
import { MediaPreview } from './previews/MediaPreview';
import { PdfPreview } from './previews/PdfPreview';
import { HtmlPreview, isHtmlFile } from './previews/HtmlPreview';
import { DirectoryPreview } from './previews/DirectoryPreview';
import type { FileContent, ServerFileMessage } from '@/protocol/file-messages';
import { Placeholder } from './Placeholder';

/** Files with a rendered preview that `v` swaps for their source. */
export function renderedKind(path: string | null, content: FileContent | null): 'html' | 'svg' | null {
  if (isHtmlFile(path)) return 'html';
  return isSvgText(path, content) ? 'svg' : null;
}

/** An SVG whose source CodePreview can show. */
function isSvgText(path: string | null, content: FileContent | null): boolean {
  return !!content && content.path === path && content.mime_type === 'image/svg+xml' && content.encoding === 'utf-8';
}

type PreviewType =
  'code' | 'image' | 'markdown' | 'json' | 'csv' | 'diff' | 'pdf' | 'video' | 'audio' | 'directory' | 'unknown';

const EXTENSION_MAP: Record<string, PreviewType> = {
  rs: 'code',
  ts: 'code',
  tsx: 'code',
  js: 'code',
  jsx: 'code',
  py: 'code',
  go: 'code',
  c: 'code',
  h: 'code',
  cpp: 'code',
  java: 'code',
  rb: 'code',
  sh: 'code',
  bash: 'code',
  zsh: 'code',
  toml: 'code',
  yaml: 'code',
  yml: 'code',
  html: 'code',
  css: 'code',
  scss: 'code',
  sql: 'code',
  txt: 'code',
  xml: 'code',
  vue: 'code',
  svelte: 'code',
  php: 'code',
  swift: 'code',
  kt: 'code',
  scala: 'code',
  zig: 'code',
  nix: 'code',
  lua: 'code',
  vim: 'code',
  fish: 'code',
  dockerfile: 'code',
  makefile: 'code',
  gitignore: 'code',
  env: 'code',
  lock: 'code',
  log: 'code',

  md: 'markdown',
  mdx: 'markdown',

  png: 'image',
  jpg: 'image',
  jpeg: 'image',
  gif: 'image',
  svg: 'image',
  webp: 'image',
  ico: 'image',
  bmp: 'image',

  csv: 'csv',
  tsv: 'csv',
  json: 'json',
  jsonl: 'json',

  pdf: 'pdf',

  mp4: 'video',
  webm: 'video',
  mov: 'video',
  avi: 'video',
  mkv: 'video',
  ogv: 'video',

  mp3: 'audio',
  wav: 'audio',
  ogg: 'audio',
  flac: 'audio',
  m4a: 'audio',
  aac: 'audio',
  wma: 'audio',
};

function getPreviewType(path: string, mimeType: string, encoding: string): PreviewType {
  const type = previewTypeOf(path, mimeType);
  // Text with a media extension, like TypeScript's `.mts`.
  if ((type === 'video' || type === 'audio') && encoding === 'utf-8') return 'code';
  return type;
}

function previewTypeOf(path: string, mimeType: string): PreviewType {
  const ext = path.split('.').pop()?.toLowerCase() || '';
  if (Object.prototype.hasOwnProperty.call(EXTENSION_MAP, ext)) return EXTENSION_MAP[ext];

  if (mimeType.startsWith('text/')) return 'code';
  if (mimeType.startsWith('image/')) return 'image';
  if (mimeType.startsWith('video/')) return 'video';
  if (mimeType.startsWith('audio/')) return 'audio';
  if (mimeType === 'application/json') return 'json';
  if (mimeType === 'application/pdf') return 'pdf';

  return 'unknown';
}

interface FilePreviewProps {
  fileSend: (type: string, payload: Record<string, unknown>) => Promise<ServerFileMessage>;
}

export function FilePreview({ fileSend }: FilePreviewProps) {
  const fileContent = useFileStore((s) => s.fileContent);
  const selectedFile = useFileStore((s) => s.selectedFile);
  const isLoading = useFileStore((s) => s.isLoading);
  const isGitMode = useFileStore((s) => s.isGitMode);
  const gitDiff = useFileStore((s) => s.gitDiff);
  const gitStatus = useFileStore((s) => s.gitStatus);
  const directoryTree = useFileStore((s) => s.directoryTree);
  const selectedDirectory = useFileStore((s) => s.selectedDirectory);
  const searchMode = useFileStore((s) => s.searchMode);
  const wrapLines = useFileStore((s) => s.wrapLines);
  const previewSource = useFileStore((s) => s.previewSource);

  if (isGitMode) {
    if (gitDiff) return <DiffPreview />;
    // Nothing to select outside a repo or in a clean tree.
    const hasChanges =
      !!gitStatus?.is_repo && gitStatus.staged.length + gitStatus.unstaged.length + gitStatus.untracked.length > 0;
    return hasChanges ? <Placeholder>Select a file to view diff</Placeholder> : null;
  }

  if (directoryTree) {
    return <DirectoryPreview tree={directoryTree} path={selectedDirectory} fileSend={fileSend} />;
  }

  if (isLoading) {
    return <Placeholder isLoading>Loading…</Placeholder>;
  }

  if (selectedDirectory) {
    return <Placeholder isLoading>Loading directory…</Placeholder>;
  }

  if (!selectedFile || !fileContent || fileContent.path !== selectedFile) {
    return <Placeholder>Select a file to preview</Placeholder>;
  }

  // Content search results show lines of the source.
  if (isHtmlFile(selectedFile) && !previewSource && searchMode !== 'content') {
    return <HtmlPreview key={selectedFile} />;
  }

  const svgSource = (previewSource || searchMode === 'content') && isSvgText(selectedFile, fileContent);
  const previewType = svgSource ? 'code' : getPreviewType(selectedFile, fileContent.mime_type, fileContent.encoding);

  if (previewType === 'pdf') {
    return <PdfPreview />;
  }

  if (previewType === 'video' || previewType === 'audio') {
    return <MediaPreview />;
  }

  if (previewType === 'image') {
    // An image never runs script, takes the app's styles, or loads resources.
    if (fileContent.mime_type === 'image/svg+xml') return <SvgPreview key={selectedFile} />;

    const src =
      fileContent.encoding === 'base64' ? `data:${fileContent.mime_type};base64,${fileContent.content}` : undefined;

    if (!src) {
      return <Placeholder>Cannot preview image</Placeholder>;
    }

    return (
      <div className="flex-1 flex items-center justify-center p-4">
        <img src={src} alt={selectedFile} className="max-w-full max-h-full object-contain" />
      </div>
    );
  }

  if (fileContent.encoding === 'base64') {
    return (
      <Placeholder>
        Binary file ({fileContent.mime_type}, {formatSize(fileContent.size)})
      </Placeholder>
    );
  }

  return (
    <ScrollableArea
      label="File preview"
      axis={
        previewType === 'markdown' && searchMode !== 'content'
          ? 'block'
          : wrapLines && (previewType === 'code' || searchMode === 'content')
            ? 'block'
            : 'both'
      }
      data-preview-viewport
      className="flex-1 overflow-auto"
    >
      <div className="p-4">
        {searchMode === 'content' ? (
          <CodePreview />
        ) : (
          <>
            {previewType === 'code' && <CodePreview />}
            {previewType === 'markdown' && <MarkdownPreview />}
            {previewType === 'json' && <JsonPreview />}
            {previewType === 'csv' && <CsvPreview />}
            {previewType === 'unknown' && (
              <pre className="leading-relaxed whitespace-pre-wrap break-all text-primary text-sm">
                {fileContent.content}
                {fileContent.truncated && <span className="text-secondary">{'\n\n'}[truncated]</span>}
              </pre>
            )}
          </>
        )}
      </div>
    </ScrollableArea>
  );
}

let svgVersion = 0;

/** Fills the preview, since an SVG with only a viewBox has no size of its own. */
function SvgPreview() {
  const selectedFile = useFileStore((s) => s.selectedFile);
  const fileContent = useFileStore((s) => s.fileContent);
  // /api/file isn't cached, so a new version reloads a changed file.
  const version = useMemo(() => ++svgVersion, [fileContent]);
  const [failed, setFailed] = useState<number | null>(null);
  if (!selectedFile) return null;
  if (failed === version) return <Placeholder isError>Cannot preview image</Placeholder>;
  return (
    <div role="group" aria-label="File preview" className="flex min-h-0 min-w-0 flex-1 p-4">
      <img
        src={`/api/file?path=${encodeURIComponent(selectedFile)}&v=${version}`}
        alt={selectedFile}
        className="min-h-0 min-w-0 flex-1 object-contain"
        onError={() => setFailed(version)}
      />
    </div>
  );
}

function formatSize(bytes: number): string {
  if (bytes < 1024) return `${bytes} B`;
  if (bytes < 1024 * 1024) return `${(bytes / 1024).toFixed(1)} KB`;
  return `${(bytes / (1024 * 1024)).toFixed(1)} MB`;
}
