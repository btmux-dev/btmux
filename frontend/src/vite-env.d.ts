/// <reference types="vite/client" />

// A CSS export without a .css path.
declare module '@wterm/dom/css';

interface ImportMetaEnv {
  /** Set by browser-test-stack.ts for its Vite; unset in builds. */
  readonly VITE_OODI_TEST?: string;
}
