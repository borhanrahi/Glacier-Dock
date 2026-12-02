import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { getCurrentWindow } from "@tauri-apps/api/window";
import { AppWindow, Calculator, Command } from "lucide-react";
import { AnimatePresence, motion } from "motion/react";

import { GlassSearch, type GlassSearchItem, type GlassSearchLayer } from "@/components/liquid-glass/glass-search";

import { useAppIcon } from "../sdk/hooks";
import { MAC_MODAL_SPRING, useWindowMotion } from "../sdk/motion";
import { evaluateExpression } from "../utils/expression";
import { appHue, initials, type InstalledApp } from "../utils/apps";

function SearchAppIcon({ app }: { app: InstalledApp }) {
  const icon = useAppIcon(app.path);
  if (icon) {
    return (
      <img
        src={icon}
        alt=""
        draggable={false}
        className="size-7 shrink-0 rounded-md object-contain"
      />
    );
  }
  return (
    <span
      className="grid size-7 shrink-0 place-items-center rounded-md text-[9px] font-bold"
      style={{
        background: `hsl(${appHue(app.name)} 70% 52% / 0.9)`,
        color: "#08111d",
      }}
    >
      {initials(app.name)}
    </span>
  );
}

interface Action {
  id: string;
  title: string;
  subtitle: string;
  run: () => void | Promise<void>;
  glyph: string;
}

async function hideSelf() {
  try {
    await getCurrentWindow().hide();
  } catch {
    /* browser preview */
  }
}

/**
 * Universal command palette: apps, dock actions and an inline calculator, in a
 * liquid glass field whose result layers bud off it as droplets.
 * Summoned with `Alt + Space` (registered in Rust) or the dock's launcher pill.
 */
export default function SpotlightWindow() {
  const [apps, setApps] = useState<InstalledApp[]>([]);
  const [status, setStatus] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);
  const frameRef = useRef<HTMLDivElement>(null);
  const { showSeq, visible, dismiss } = useWindowMotion();

  useEffect(() => {
    invoke<InstalledApp[]>("installed_apps", { limit: 400 })
      .then(setApps)
      .catch(() => setApps([]));
  }, []);

  // The window is hidden rather than unmounted, so clear the last feedback on show.
  useEffect(() => {
    setStatus(null);
    setError(null);
  }, [showSeq]);

  // The glass field owns its own input, so focus it once the window is shown.
  useEffect(() => {
    const id = window.setTimeout(() => {
      frameRef.current?.querySelector("input")?.focus();
    }, 40);
    return () => window.clearTimeout(id);
  }, [showSeq, visible]);

  useEffect(() => {
    const onGlobalKeyDown = (event: KeyboardEvent) => {
      if (event.key === "Escape") {
        event.preventDefault();
        dismiss();
      }
    };
    window.addEventListener("keydown", onGlobalKeyDown);
    return () => window.removeEventListener("keydown", onGlobalKeyDown);
  }, [dismiss]);

  const actions = useMemo<Action[]>(
    () => [
      {
        id: "launcher",
        title: "Open App Library",
        subtitle: "Glacier Launchpad",
        glyph: "▦",
        run: async () => {
          await invoke("open_launcher");
          await hideSelf();
        },
      },
      {
        id: "settings",
        title: "Open Glacier Settings",
        subtitle: "Appearance, dock, widgets",
        glyph: "⚙",
        run: async () => {
          await invoke("open_settings");
          await hideSelf();
        },
      },
      {
        id: "restore-taskbar",
        title: "Restore Windows taskbar",
        subtitle: "Maintenance",
        glyph: "▭",
        run: async () => {
          await invoke("restore_native_taskbar");
          await hideSelf();
        },
      },
    ],
    [],
  );

  const layers = useMemo<GlassSearchLayer[]>(
    () => [
      {
        value: "apps",
        label: "Apps",
        icon: <AppWindow className="size-4" />,
        items: apps.map((app) => ({
          value: app.path,
          label: app.name,
          icon: <SearchAppIcon app={app} />,
        })),
      },
      {
        value: "actions",
        label: "Actions",
        icon: <Command className="size-4" />,
        items: actions.map((action) => ({
          value: action.id,
          label: action.title,
          description: action.subtitle,
          icon: (
            <span className="grid size-7 place-items-center rounded-md bg-white/10 text-[11px]">
              {action.glyph}
            </span>
          ),
        })),
      },
      {
        value: "math",
        label: "Calculator",
        icon: <Calculator className="size-4" />,
        search: async (query) => {
          const result = evaluateExpression(query);
          return result === null
            ? []
            : [{ value: "math", label: `= ${result}`, description: "Copy to clipboard" }];
        },
      },
    ],
    [apps, actions],
  );

  const onAction = useCallback(
    async (item: GlassSearchItem, layer: GlassSearchLayer) => {
      setError(null);
      if (layer.value === "apps") {
        try {
          await invoke("launch_app", { path: item.value });
          await hideSelf();
        } catch (err) {
          setError(String(err));
        }
        return;
      }
      if (layer.value === "actions") {
        const action = actions.find((entry) => entry.id === item.value);
        await action?.run();
        return;
      }
      const text = item.label.replace(/^=\s*/, "");
      try {
        await navigator.clipboard.writeText(text);
        setStatus(`Copied ${text}`);
      } catch {
        setStatus(text);
      }
    },
    [actions],
  );

  return (
    <div className="grid h-full w-full place-items-start p-2">
      <AnimatePresence>
        {visible && (
          <motion.div
            key={showSeq}
            ref={frameRef}
            initial={{ opacity: 0, y: -10, scale: 0.96 }}
            animate={{ opacity: 1, y: 0, scale: 1 }}
            exit={{ opacity: 0, y: -6, scale: 0.97, transition: { duration: 0.09 } }}
            transition={MAC_MODAL_SPRING}
            className="dark relative w-full will-change-transform"
          >
            <div data-tauri-drag-region className="h-2 cursor-move" />
            <GlassSearch
              label="Search apps and actions"
              placeholder="Search apps and actions — or type 1450 * 0.18"
              layers={layers}
              limit={7}
              arrive
              onAction={onAction}
              empty="Nothing matched"
              // `tinted` takes its colour from the field's own background, which this kit
              // keeps on the layer, not the host: the field (and the results it grows into)
              // would be see-through. Clear glass carries its own dark tint instead.
              material="clear"
              tint={0.92}
              blur={18}
              // The field reads its surface colour from this element: give it the
              // dark it should tint, or the glass picks a light tone on a
              // transparent window and the whole list washes out.
              className="w-full bg-[#0b1220] text-slate-100"
            />
            {(error || status) && (
              <div className="glacier-panel-glass mx-1 mt-1 rounded-[12px] px-3 py-1.5 text-[11px]">
                {error ? (
                  <span className="text-rose-300">{error}</span>
                ) : (
                  <span className="opacity-70">{status}</span>
                )}
              </div>
            )}
            <div className="mt-2 flex items-center justify-between rounded-full border border-white/10 bg-[#0b1220]/85 px-3 py-1 text-[10px] uppercase tracking-wider text-slate-300/80 backdrop-blur-md">
              <span>↑↓ to move · ↵ to open</span>
              <span>esc to close</span>
            </div>
          </motion.div>
        )}
      </AnimatePresence>
    </div>
  );
}
