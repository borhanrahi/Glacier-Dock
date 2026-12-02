/**
 * Window controls for frameless windows: three translucent glass buttons that
 * minimize, maximize/restore and hide the current Tauri window. Windows that
 * use this must be built with `decorations(false)` and expose a
 * `data-tauri-drag-region` bar above it.
 *
 * These are deliberately hand-rolled instead of `GlassButton`: the kit's light
 * theme kick in unless the window root carries `.dark`, which painted bright
 * white discs with black borders — the "Windows 7 caption buttons" look. A
 * control that only ever sits on a dark glass bar should not depend on a
 * theme class at all.
 */

import { useEffect, useState, type ReactNode } from "react";
import { getCurrentWindow } from "@tauri-apps/api/window";
import { Maximize2, Minimize2, Minus, X } from "lucide-react";

const CONTROL_BASE =
  "grid size-7 shrink-0 place-items-center rounded-full border border-white/10 bg-white/[0.05] " +
  "text-white/60 transition-[background-color,border-color,color,transform] duration-150 " +
  "hover:bg-white/[0.14] hover:text-white active:scale-[0.93] " +
  "focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-sky-400/60";

function Control({
  label,
  className = "",
  onClick,
  children,
}: {
  label: string;
  className?: string;
  onClick: () => void;
  children: ReactNode;
}) {
  return (
    <button
      type="button"
      title={label}
      aria-label={label}
      onClick={onClick}
      className={`${CONTROL_BASE} ${className}`}
    >
      {children}
    </button>
  );
}

export function WindowControls({
  className = "",
  showMaximize = true,
  onClose,
}: {
  className?: string;
  /** Utility windows such as the Activity Monitor are fixed-size. */
  showMaximize?: boolean;
  /** Custom dismissal (e.g. animated hide) instead of an immediate hide. */
  onClose?: () => void;
}) {
  const [maximized, setMaximized] = useState(false);

  useEffect(() => {
    const win = getCurrentWindow();
    let alive = true;
    const sync = () => {
      win
        .isMaximized()
        .then((value) => {
          if (alive) setMaximized(value);
        })
        .catch(() => {});
    };
    sync();
    const unlisten = win.onResized(sync);
    return () => {
      alive = false;
      unlisten.then((off) => off()).catch(() => {});
    };
  }, []);

  const run = (action: "minimize" | "toggle" | "close") => {
    const win = getCurrentWindow();
    if (action === "minimize") win.minimize().catch(() => {});
    else if (action === "close") {
      if (onClose) onClose();
      else win.hide().catch(() => {});
    } else if (maximized) win.unmaximize().catch(() => {});
    else win.maximize().catch(() => {});
  };

  return (
    <div className={`flex items-center gap-1.5 ${className}`}>
      <Control label="Minimize" onClick={() => run("minimize")}>
        <Minus className="size-3.5" strokeWidth={2} />
      </Control>
      {showMaximize && (
        <Control
          label={maximized ? "Restore" : "Maximize"}
          onClick={() => run("toggle")}
        >
          {maximized ? (
            <Minimize2 className="size-3" strokeWidth={2} />
          ) : (
            <Maximize2 className="size-3" strokeWidth={2} />
          )}
        </Control>
      )}
      <Control
        label="Close"
        className="hover:border-rose-300/40 hover:bg-rose-500/85 hover:text-white"
        onClick={() => run("close")}
      >
        <X className="size-3.5" strokeWidth={2} />
      </Control>
    </div>
  );
}

export default WindowControls;
