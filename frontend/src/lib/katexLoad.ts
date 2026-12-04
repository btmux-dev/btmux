// KaTeX stays out of the main bundle until something renders TeX.
export type RenderTex = (tex: string, display: boolean) => string | null;

let renderPromise: Promise<RenderTex> | null = null;
let loaded: RenderTex | null = null;

/** `renderTex` from `katexRender.ts`, loaded on first use; a failed load is retried on the next call. */
export const loadRenderTex = () =>
  (renderPromise ??= import('./katexRender').then(
    (m) => (loaded = m.renderTex),
    (error: unknown) => {
      renderPromise = null;
      throw error;
    },
  ));

/** `renderTex` if it has loaded, so later renders needn't wait a tick. */
export const loadedRenderTex = () => loaded;
