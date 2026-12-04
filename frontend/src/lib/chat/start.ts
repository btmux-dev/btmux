import { useStore } from '../../state/store';

/** Opens a chat beside `pane_id`, or in a window of `session_id` (`POST /api/chats`). */
export async function startChat(chat: {
  agent: string | null;
  pane_id: string | null;
  session_id: string | null;
  window?: boolean;
  prompt?: string;
}): Promise<string | null> {
  try {
    const response = await fetch('/api/chats', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify(chat),
    });
    if (!response.ok) throw new Error((await response.text()) || response.statusText);
    const { pane_id } = (await response.json()) as { pane_id: string };
    return pane_id;
  } catch (error) {
    useStore
      .getState()
      .showToast(`Couldn’t start the chat: ${error instanceof Error ? error.message : error}`, 'error');
    return null;
  }
}
