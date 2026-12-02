/**
 * Window controls for frameless windows: three liquid-glass buttons that
 * minimize, maximize/restore and hide the current Tauri window. Windows that
 * use this must be built with `decorations(false)` and expose a
 * `data-tauri-drag-region` bar above it.
 */

import { useEffect, useState } from "react";
import { getCurrentWindow } from "@tauri-apps/api/window";
import { Maximize2, Minimize2, Minus, X } from "lucide-react";

import { GlassButton } from "@/components/liquid-glass";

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
      <GlassButton
        size="sm"
        className="w-8 !px-0"
        aria-label="Minimize"
        title="Minimize"
        icon={<Minus />}
        onClick={() => run("minimize")}
      />
      {showMaximize && (
        <GlassButton
          size="sm"
          className="w-8 !px-0"
          aria-label={maximized ? "Restore" : "Maximize"}
          title={maximized ? "Restore" : "Maximize"}
          icon={maximized ? <Minimize2 /> : <Maximize2 />}
          onClick={() => run("toggle")}
        />
      )}
      <GlassButton
        size="sm"
        className="w-8 !px-0 hover:text-rose-200"
        aria-label="Close"
        title="Close"
        icon={<X />}
        onClick={() => run("close")}
      />
    </div>
  );
}

export default WindowControls;
