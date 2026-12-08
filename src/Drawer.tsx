import { useEffect, useRef } from "react";
import { ArrowLeft, Compass, LibraryBig, LockKeyhole, MessageSquare, MessageSquarePlus, ScrollText, Trash2 } from "lucide-react";
import type { ChatApi, Thread } from "./chatState";

// The only top-bar navigation: the top-left "Chat" switcher (sidebar glyph +
// chevron) opens a drawer over the left half of the conversation. Chat is
// the FIRST tab (highlighted while the chat page is active), then the
// workspace tabs, then new chat + thread titles, and a return-to-chat
// control at the bottom right. Back (Android hardware back via a pushed
// history state), Escape, the backdrop and the return control all close it
// onto the same draft/thread and restore focus.
export type DrawerPage = "Chat" | "Vault" | "Knowledge" | "Life" | "Intelligence";

const TABS: [DrawerPage, typeof LockKeyhole][] = [
  ["Chat", MessageSquare],
  ["Vault", LockKeyhole],
  ["Knowledge", LibraryBig],
  ["Life", Compass],
  ["Intelligence", ScrollText],
];

export function Drawer({
  open,
  onClose,
  page,
  onNavigate,
  chat,
  onSelectThread,
  onNewChat,
  onDeleteThread,
  restoreFocusRef,
}: {
  open: boolean;
  onClose: () => void;
  page: string;
  onNavigate: (p: DrawerPage) => void;
  chat: ChatApi;
  onSelectThread: (id: number) => void;
  onNewChat: () => void;
  onDeleteThread: (id: number) => void;
  restoreFocusRef: React.MutableRefObject<HTMLElement | null>;
}) {
  const ref = useRef<HTMLElement>(null);
  const openRef = useRef(open);
  openRef.current = open;
  const onCloseRef = useRef(onClose);
  onCloseRef.current = onClose;

  useEffect(() => {
    if (!open) return;
    // Android hardware back closes the drawer: push a state so popstate
    // fires when the back button is pressed. Run once per open transition
    // (never on parent re-renders such as streaming updates), otherwise we
    // would push duplicate history entries and overwrite restoreFocusRef
    // with a button inside the drawer.
    history.pushState({ vestrumDrawer: true }, "");
    const onPop = () => {
      if (openRef.current) onCloseRef.current();
    };
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape") {
        e.stopPropagation();
        onCloseRef.current();
      } else if (e.key === "Tab" && ref.current) {
        // Focus stays inside the open drawer.
        const items = Array.from(
          ref.current.querySelectorAll<HTMLElement>(
            'button, [href], input, select, textarea, [tabindex]:not([tabindex="-1"])',
          ),
        ).filter((el) => !el.hasAttribute("disabled") && el.offsetParent !== null);
        if (!items.length) return;
        const first = items[0];
        const last = items[items.length - 1];
        if (e.shiftKey && document.activeElement === first) {
          e.preventDefault();
          last.focus();
        } else if (!e.shiftKey && document.activeElement === last) {
          e.preventDefault();
          first.focus();
        } else if (!ref.current.contains(document.activeElement)) {
          e.preventDefault();
          first.focus();
        }
      }
    };
    window.addEventListener("popstate", onPop);
    window.addEventListener("keydown", onKey, true);
    // Move focus into the drawer; remember where it was to restore on close.
    restoreFocusRef.current = document.activeElement as HTMLElement | null;
    const t = setTimeout(() => ref.current?.querySelector<HTMLElement>("nav button")?.focus(), 0);
    return () => {
      window.removeEventListener("popstate", onPop);
      window.removeEventListener("keydown", onKey, true);
      clearTimeout(t);
    };
  }, [open, restoreFocusRef]);

  if (!open) return null;
  // Only real conversations are listed: an empty untitled thread (zero
  // turns, no title — e.g. the fresh thread auto-created for a new vault
  // epoch) is never rendered as a duplicate "New chat" button right under
  // the + New chat action.
  const threads: Thread[] = chat.threads.filter((t) => t.title !== "" || t.turns.length > 0);
  return (
    <>
      <button className="backdrop" aria-label="Close menu" tabIndex={-1} onClick={onClose} />
      <aside className="drawer" role="dialog" aria-modal="true" aria-label="Chat history and workspaces" ref={ref}>
        <nav className="drawerTabs" aria-label="Workspace">
          {TABS.map(([label, Icon]) => (
            <button
              key={label}
              aria-current={page === label ? "page" : undefined}
              onClick={() => onNavigate(label)}
            >
              <Icon size={16} />
              {label}
            </button>
          ))}
        </nav>
        <button className="newChat" onClick={onNewChat}>
          <MessageSquarePlus size={17} /> New chat
        </button>
        <div className="threadList" aria-label="Chat history">
          {threads.map((t) => (
            <div className="threadRow" key={t.id}>
              <button
                className="threadItem"
                aria-current={t.id === chat.active.id ? "true" : undefined}
                onClick={() => onSelectThread(t.id)}
              >
                {t.title || "New chat"}
              </button>
              <button
                type="button"
                className="threadDelete"
                aria-label="Delete conversation"
                onClick={() => onDeleteThread(t.id)}
              >
                <Trash2 size={15} aria-hidden="true" />
              </button>
            </div>
          ))}
          {threads.length === 0 && (
            <p className="drawerEmpty">Conversations in this vault appear here. Verified threads are kept on this device, bound to this vault.</p>
          )}
        </div>
        <div className="drawerFoot">
          <button className="returnChat" onClick={onClose}>
            <ArrowLeft size={16} /> Return to chat
          </button>
        </div>
      </aside>
    </>
  );
}
