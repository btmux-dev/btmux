import { Layout, LayoutContent, LayoutFooter, VStack } from '@astryxdesign/core/Layout';
import { Spinner } from './components/Spinner';
import { AppFrame } from './components/AppFrame';
import { useCallback, useEffect, useState } from 'react';
import { BrowserRouter, Routes, Route, useNavigate, useLocation } from 'react-router-dom';
import { useStore } from './state/store';
import { useControlSocket } from './hooks/useControlSocket';
import { recordSessionMruVisit } from './state/sessionMru';
import { SessionView } from './components/SessionView';
import { SessionPool } from './components/SessionPool';
import { NvimSurface } from './components/NvimSurface';
import { VscodeSurface } from './components/VscodeSurface';
import { BrowserSurface } from './components/BrowserSurface';
import { StatusBar } from './components/StatusBar';
import { ConfigErrorBanner } from './components/ConfigErrorBanner';
import { Overlay } from './components/Overlay';
import { PanesView } from './components/PanesView';
import { AgentsView } from './components/AgentsView';
import { useKeybindings } from './hooks/useKeybindings';
import {
  isAgentsPath,
  lastAgentsPath,
  lastSession,
  parseAgentsPath,
  rememberAgentsRoute,
  sessionPath,
} from './lib/views';
import { recordRecent } from './lib/recentAgents';
import { SessionSwitcher } from './components/SessionSwitcher';
import { ConnectionBanner } from './components/ConnectionBanner';
import { ShaderWallpaper, WallpaperImage } from './components/ShaderWallpaper';
import { ConfigPage } from './components/ConfigPage';
import { NotificationToasts } from './components/NotificationToasts';
import { KeyOverlay } from './components/KeyOverlay';
import { STARTUP_THEME } from './state/startupTheme';
import {
  getAnimations,
  getDesktopBackgroundOpacity,
  getTerminalFontFamily,
  getTerminalFontWeight,
  getWallpaperBlur,
  getWallpaperFollowsKeyboard,
  getWallpaperFollowsMouse,
  getWallpaperOpacity,
  getWallpaperSaturate,
  getWallpaperShaders,
  getWallpaperFps,
  getWallpaperResolution,
  getWallpaperSpeed,
} from './state/configDefaults';
import { ClientMessage } from './protocol/messages';
import { useFontLoader } from './hooks/useFontLoader';
import { useModalBackdrop } from './hooks/useModalBackdrop';
import { setPageBackground } from './lib/desktopTransparency';
import { terminalColorMode } from './lib/astryx-theme';
import { hasShaderWallpaper } from './lib/wallpaperCatalog';
import { desktopVersionMismatch, setDesktopColorScheme } from './lib/desktopApp';
import { dismissNotification } from './lib/notifications';
import { useDesktopVersion } from './hooks/useDesktopVersion';
import { useVisualViewport } from './hooks/useVisualViewport';
import { MobileKeyBar } from './components/MobileKeyBar';
import { PhoneDock } from './components/PhoneDock';
import { PHONE_QUERY, TOUCH_QUERY } from './lib/touch';
import { useMediaQuery } from '@astryxdesign/core/hooks';

function AppInner({
  send,
  request,
}: {
  send: (msg: ClientMessage) => void;
  request: (msg: ClientMessage) => Promise<string | null>;
}) {
  const touch = useMediaQuery(TOUCH_QUERY);
  // Phones use PhoneDock instead of the key bar and status bar.
  const phone = useMediaQuery(PHONE_QUERY);
  const allSessions = useStore((s) => s.allSessions);
  const config = useStore((s) => s.config);
  const configPreview = useStore((s) => s.configPreview);
  const settingsOpen = useStore((s) => s.settingsOpen);
  const nvimOpen = useStore((s) => s.nvimOpen);
  const nvimPaneId = useStore((s) => s.nvimPaneId);
  const nvimRect = useStore((s) => s.nvimRect);
  // Keep the editor attachment outside the session pool.
  const [nvimMounted, setNvimMounted] = useState(nvimOpen);
  useEffect(() => {
    if (nvimOpen) setNvimMounted(true);
  }, [nvimOpen]);
  const vscodeOpen = useStore((s) => s.vscodeOpen);
  const vscodePaneId = useStore((s) => s.vscodePaneId);
  const vscodeRect = useStore((s) => s.vscodeRect);
  const vscodeEpoch = useStore((s) => s.vscodeEpoch);
  const [vscodeMounted, setVscodeMounted] = useState(vscodeOpen);
  useEffect(() => {
    if (vscodeOpen) setVscodeMounted(true);
  }, [vscodeOpen]);
  const browserOpen = useStore((s) => s.browserOpen);
  const browserPaneId = useStore((s) => s.browserPaneId);
  const browserRect = useStore((s) => s.browserRect);
  const [browserMounted, setBrowserMounted] = useState(browserOpen);
  useEffect(() => {
    if (browserOpen) setBrowserMounted(true);
  }, [browserOpen]);
  const switcherOpen = useStore((s) => s.switcherOpen);
  const overlay = useStore((s) => s.overlay);
  const navigate = useNavigate();
  const location = useLocation();
  const helpOverlayActive = overlay?.mode === 'keys';
  const modalOverlayActive = switcherOpen || helpOverlayActive;

  // Expose the router's navigate to code outside <BrowserRouter> (the control
  // socket's OS-notification onclick) so clicking a notification jumps to the pane.
  const setNavigateFn = useStore((s) => s.setNavigateFn);
  const setControlSendFn = useStore((s) => s.setControlSendFn);
  useEffect(() => {
    setNavigateFn((path) => navigate(path));
    setControlSendFn(send);
    return () => {
      setNavigateFn(null);
      setControlSendFn(null);
    };
  }, [navigate, send, setNavigateFn, setControlSendFn]);

  // / has no view of its own: open `start-view`, by default this tab's last session, else the most recently used one.
  const startView = config?.start_view ?? 'panes';
  useEffect(() => {
    if (location.pathname !== '/' || allSessions.length === 0) return;
    if (startView === 'agents') navigate(lastAgentsPath(), { replace: true });
    else navigate(sessionPath(lastSession(allSessions)!), { replace: true });
  }, [allSessions, location.pathname, navigate, startView]);

  // /agents opens the tab shown last; unknown Agents paths go there too.
  const agentsRoute = parseAgentsPath(location.pathname);
  const agentsPathUnknown = isAgentsPath(location.pathname) && !agentsRoute;
  useEffect(() => {
    if (agentsPathUnknown) navigate(lastAgentsPath(), { replace: true });
  }, [agentsPathUnknown, navigate]);
  useEffect(() => {
    const route = parseAgentsPath(location.pathname);
    if (!route) return;
    rememberAgentsRoute(location.pathname, route);
    recordRecent(route);
  }, [location.pathname]);
  // Mounted on first show and kept, hidden, like the session pool.
  const [agentsMounted, setAgentsMounted] = useState(agentsRoute !== null);
  if (agentsRoute && !agentsMounted) setAgentsMounted(true);
  // The recent windows view is a mode of the panes view.
  const agentsShown = agentsRoute !== null;
  const recentWindowsOpen = useStore((s) => s.recentWindowsOpen);
  useEffect(() => {
    if (agentsShown && recentWindowsOpen) useStore.getState().setRecentWindowsOpen(false);
  }, [agentsShown, recentWindowsOpen]);

  const currentSessionNameMatch = location.pathname.match(/^\/s\/([^/]+)/);
  const currentSessionName = currentSessionNameMatch ? decodeURIComponent(currentSessionNameMatch[1]) : null;
  const lastSessionName = currentSessionName ?? sessionStorage.getItem('btmux-last-session');
  const currentSessionId = allSessions.find((s) => s.name === lastSessionName)?.id ?? null;
  // The Agents view acts on the last session's panes, as / does.
  const keySessionId = currentSessionId ?? lastSession(allSessions)?.id ?? '';
  const switchToSession = useCallback(
    (name: string) => {
      const target = allSessions.find((s) => s.name === name);
      if (target) navigate(sessionPath(target));
    },
    [allSessions, navigate],
  );
  useKeybindings(keySessionId, send, switchToSession);

  // The session shown right now is derived from the URL. Settings is an
  // in-place overlay, so opening it never changes the session route.
  const activeSessionId = currentSessionName
    ? (allSessions.find((s) => s.name === currentSessionName)?.id ?? null)
    : null;
  const activeSession = activeSessionId ? allSessions.find((session) => session.id === activeSessionId) : null;
  const activeWindow = activeSession?.windows[activeSession.active_window];

  // Neovim shows over its pane while that pane's window is shown.
  const nvimPane = allSessions.flatMap((s) => s.windows.flatMap((w) => w.panes)).find((p) => p.id === nvimPaneId);
  const nvimInActiveWindow = !!activeWindow?.panes.some((p) => p.id === nvimPaneId);
  const nvimShownRect = nvimInActiveWindow && nvimRect?.paneId === nvimPaneId ? nvimRect : null;
  const focusPaneId = activeWindow
    ? (activeWindow.zoomed_pane ?? activeWindow.panes[activeWindow.active_pane]?.id)
    : null;
  // Close the surface when its pane is killed.
  const nvimPaneGone = nvimOpen && !nvimPane;
  useEffect(() => {
    if (nvimPaneGone) useStore.getState().setNvimOpen(false);
  }, [nvimPaneGone]);
  const vscodePane = allSessions.flatMap((s) => s.windows.flatMap((w) => w.panes)).find((p) => p.id === vscodePaneId);
  const vscodeInActiveWindow = !!activeWindow?.panes.some((p) => p.id === vscodePaneId);
  const vscodeShownRect = vscodeInActiveWindow && vscodeRect?.paneId === vscodePaneId ? vscodeRect : null;
  const vscodePaneGone = vscodeOpen && !vscodePane;
  useEffect(() => {
    if (vscodePaneGone) useStore.getState().setVscodeOpen(false);
  }, [vscodePaneGone]);
  const browserPane = allSessions.flatMap((s) => s.windows.flatMap((w) => w.panes)).find((p) => p.id === browserPaneId);
  const browserInActiveWindow = !!activeWindow?.panes.some((p) => p.id === browserPaneId);
  const browserShownRect = browserInActiveWindow && browserRect?.paneId === browserPaneId ? browserRect : null;
  const browserPaneGone = browserOpen && !browserPane;
  useEffect(() => {
    if (browserPaneGone) useStore.getState().setBrowserOpen(false);
  }, [browserPaneGone]);

  // Remember current session per tab (stored as name), and keep the
  // previously-active session name so `prefix + L` (last-session) can toggle
  // back to it — mirroring tmux's `switch-client -l`.
  useEffect(() => {
    if (currentSessionName) {
      const prevCurrent = sessionStorage.getItem('btmux-last-session');
      if (prevCurrent && prevCurrent !== currentSessionName) {
        sessionStorage.setItem('btmux-prev-session', prevCurrent);
      }
      sessionStorage.setItem('btmux-last-session', currentSessionName);
    }
  }, [currentSessionName]);

  // Record MRU visit whenever the active session changes.
  useEffect(() => {
    if (activeSessionId) recordSessionMruVisit(activeSessionId);
  }, [activeSessionId]);

  // Only the Panes view has a status bar or dock; the Agents view has no footer.
  const footerSessionId = agentsRoute ? null : activeSessionId;

  const effectiveConfig = settingsOpen ? (configPreview ?? config) : config;
  useModalBackdrop(effectiveConfig);
  const wallpaper = effectiveConfig?.wallpaper_url ?? null;
  const wallpaperShaders = getWallpaperShaders(effectiveConfig);
  const wallpaperOpacity = getWallpaperOpacity(effectiveConfig);
  const wallpaperBlur = getWallpaperBlur(effectiveConfig);
  const wallpaperSaturate = getWallpaperSaturate(effectiveConfig);
  const wallpaperSpeed = getWallpaperSpeed(effectiveConfig);
  const wallpaperFps = getWallpaperFps(effectiveConfig);
  const wallpaperResolution = getWallpaperResolution(effectiveConfig);
  const wallpaperFollowsMouse = getWallpaperFollowsMouse(effectiveConfig);
  const wallpaperFollowsKeyboard = getWallpaperFollowsKeyboard(effectiveConfig);

  // Layout: a flex column owning the viewport. The pane region (flex:1) holds the
  // persistent SessionPool underneath, the Agents view or an in-place settings
  // overlay on top, and the other modal surfaces. In the Panes view, StatusBar sits below.
  // Flexbox gives the region exactly "viewport minus status bar" — the same shape
  // SessionView used to own, hoisted up one level so it survives navigation and
  // the keep-alive pool persists across session switches.
  return (
    <AppFrame send={send}>
      {hasShaderWallpaper(wallpaperShaders) ? (
        <ShaderWallpaper
          image={wallpaper}
          layers={wallpaperShaders}
          opacity={wallpaperOpacity}
          blur={wallpaperBlur}
          saturate={wallpaperSaturate}
          speed={wallpaperSpeed}
          fps={wallpaperFps}
          resolution={wallpaperResolution}
          animated={getAnimations(effectiveConfig) && wallpaperSpeed > 0}
          // Modal animations and first-time session mounts both compete with
          // the wallpaper for GPU time. Keep it stopped until that foreground
          // work has completed and the newly-visible terminals have painted.
          paused={modalOverlayActive}
          followsMouseCursor={wallpaperFollowsMouse}
          followsKeyboardInput={wallpaperFollowsKeyboard}
        />
      ) : wallpaper ? (
        <WallpaperImage url={wallpaper} opacity={wallpaperOpacity} blur={wallpaperBlur} saturate={wallpaperSaturate} />
      ) : null}
      <Layout
        header={config?.config_error ? <ConfigErrorBanner /> : undefined}
        content={
          <LayoutContent isScrollable={false} padding={0} className="relative min-h-0 overflow-hidden">
            {/* The panes view, with its recent windows view (prefix + w). */}
            <PanesView shown={!agentsRoute} shownWindowId={activeWindow?.id ?? null} send={send}>
              <SessionPool send={send} request={request} />
              {(nvimOpen || nvimMounted) && (
                <NvimSurface
                  config={effectiveConfig}
                  open={nvimOpen}
                  paneId={nvimPaneId}
                  rect={nvimOpen ? nvimShownRect : null}
                  focused={nvimOpen && nvimShownRect !== null && focusPaneId === nvimPaneId}
                  zoomed={activeWindow?.zoomed_pane === nvimPaneId}
                  onActivate={() => {
                    if (activeSessionId && nvimPaneId)
                      send({ type: 'select_pane', session_id: activeSessionId, pane_id: nvimPaneId });
                  }}
                  activeSessionId={activeSessionId}
                  cwd={nvimPane?.cwd ?? null}
                />
              )}
              {(vscodeOpen || vscodeMounted) && (
                <VscodeSurface
                  key={vscodeEpoch}
                  config={effectiveConfig}
                  open={vscodeOpen}
                  paneId={vscodePaneId}
                  rect={vscodeOpen ? vscodeShownRect : null}
                  focused={vscodeOpen && vscodeShownRect !== null && focusPaneId === vscodePaneId}
                  zoomed={activeWindow?.zoomed_pane === vscodePaneId}
                  onActivate={() => {
                    if (activeSessionId && vscodePaneId)
                      send({ type: 'select_pane', session_id: activeSessionId, pane_id: vscodePaneId });
                  }}
                />
              )}
              {(browserOpen || browserMounted) && (
                <BrowserSurface
                  config={effectiveConfig}
                  open={browserOpen}
                  rect={browserOpen ? browserShownRect : null}
                  focused={browserOpen && browserShownRect !== null && focusPaneId === browserPaneId}
                  zoomed={activeWindow?.zoomed_pane === browserPaneId}
                  onActivate={() => {
                    if (activeSessionId && browserPaneId)
                      send({ type: 'select_pane', session_id: activeSessionId, pane_id: browserPaneId });
                  }}
                />
              )}
            </PanesView>
            {agentsMounted && <AgentsView route={agentsRoute} send={send} request={request} />}
            <Routes>
              <Route path="/" element={null} />
              <Route path="/s/:sessionName" element={<SessionView send={send} />} />
              <Route path="/s/:sessionName/w/:windowName" element={<SessionView send={send} />} />
              {/* The Agents view renders above, outside the routes, so it stays mounted. */}
              <Route path="/agents/*" element={null} />
            </Routes>
            {settingsOpen && config && <ConfigPage config={config} send={send} request={request} />}
            {/* Single Overlay. While / redirects, activeSessionId is null, so
            anchor to the last-visited session. */}
            {!settingsOpen && <Overlay sessionId={activeSessionId ?? keySessionId} send={send} config={config} />}
            {/* Session/window switcher modal (prefix + s). Also above the pane region;
            lazily mounted on first open and kept warm. */}
            {!settingsOpen && <SessionSwitcher send={send} />}
          </LayoutContent>
        }
        footer={
          footerSessionId ? (
            <LayoutFooter
              padding={0}
              // Phones' dock is cards over the wallpaper, not a bar.
              hasDivider={!phone}
              className={phone ? undefined : 'btm-toolbar-glass'}
              // Clear the home indicator and rounded screen corners; none above the keyboard.
              style={{ paddingBottom: 'var(--btm-safe-bottom, env(safe-area-inset-bottom, 0px))' }}
            >
              {phone ? (
                <PhoneDock sessionId={footerSessionId} send={send} />
              ) : (
                <>
                  {touch && <MobileKeyBar sessionId={footerSessionId} send={send} />}
                  <StatusBar sessionId={footerSessionId} send={send} />
                </>
              )}
            </LayoutFooter>
          ) : undefined
        }
      />
    </AppFrame>
  );
}

const VERSION_MISMATCH_TOAST = 'version-mismatch';

export function App() {
  const { send, request } = useControlSocket();
  const allSessions = useStore((s) => s.allSessions);
  const config = useStore((s) => s.config);
  const configPreview = useStore((s) => s.configPreview);
  const settingsOpen = useStore((s) => s.settingsOpen);
  const effectiveConfig = settingsOpen ? (configPreview ?? config) : config;
  useFontLoader();
  useVisualViewport();
  const desktopVersion = useDesktopVersion();
  const serverVersion = config?.version;
  useEffect(() => {
    if (!desktopVersionMismatch(desktopVersion, serverVersion)) {
      dismissNotification(VERSION_MISMATCH_TOAST);
      return;
    }
    useStore.getState().showToast(`Version mismatch: app ${desktopVersion}, server ${serverVersion}`, 'attention', {
      persistent: true,
      id: VERSION_MISMATCH_TOAST,
    });
  }, [desktopVersion, serverVersion]);

  useEffect(() => {
    const family = getTerminalFontFamily(effectiveConfig);
    const weight = String(getTerminalFontWeight(effectiveConfig));
    document.documentElement.style.setProperty('--btmux-font', `"${family}", monospace`);
    document.documentElement.style.setProperty('--btmux-font-weight', weight);
  }, [effectiveConfig?.terminal?.fontFamily, effectiveConfig?.terminal?.fontWeight]);

  // The shown mode, which a preview or a light palette in the dark slot can change.
  const shownMode = effectiveConfig ? terminalColorMode(effectiveConfig.theme) : undefined;
  useEffect(() => {
    if (shownMode) setDesktopColorScheme(shownMode);
  }, [shownMode]);

  useEffect(() => {
    setPageBackground(
      effectiveConfig ? effectiveConfig.theme.background : STARTUP_THEME.background,
      getDesktopBackgroundOpacity(effectiveConfig),
    );
  }, [effectiveConfig?.theme, effectiveConfig?.desktop_background_opacity]);

  if (allSessions.length === 0 || !config) {
    return (
      <VStack hAlign="center" vAlign="center" className="h-full bg-body">
        <Spinner size="xl" label="Connecting to btmux" />
      </VStack>
    );
  }

  return (
    // Navigation renders synchronously, so an action leaving the Agents view finds its panes shown.
    <BrowserRouter useTransitions={false}>
      <ConnectionBanner />
      <NotificationToasts />
      <KeyOverlay />
      <AppInner send={send} request={request} />
    </BrowserRouter>
  );
}
