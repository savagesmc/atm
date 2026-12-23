(() => {
  "use strict";

  const DEFAULT_WEB_THEME = "workspace-light";
  const PREVIEW_COLOR_MODES = ["adapt", "theme", "passthrough"];
  const PREVIEW_COLOR_LABELS = {
    adapt: "Adapt",
    theme: "Theme",
    passthrough: "Raw",
  };
  const THEME_LABELS = {
    "workspace-light": "Workspace Light",
    "terminal": "Terminal",
    "midnight": "Midnight",
    "tokyo-night": "Tokyo Night",
    "catppuccin-mocha": "Catppuccin Mocha",
    "gruvbox-dark": "Gruvbox Dark",
    "nord": "Nord",
    "rose-pine": "Rose Pine",
  };

  // Apply persisted theme immediately on load before initial paint completes.
  const initialStoredTheme = localStorage.getItem("atm_theme");
  if (initialStoredTheme) {
    document.documentElement.setAttribute("data-theme", initialStoredTheme);
  }

  const CLIENT_ID = `web-${Math.random().toString(36).slice(2, 10)}${Date.now().toString(36).slice(-4)}`;

  const state = {
    snapshot: { hosts: [], panes: [], worktree_conflicts: [], pr_statuses: [] },
    config: {
      themes: [DEFAULT_WEB_THEME],
      read_only: false,
      default_theme: DEFAULT_WEB_THEME,
      preview_colors: "adapt",
      version: "",
    },
    previewColors: "adapt",
    selectedTarget: "all",
    selectedKey: null,
    pinnedKey: null,
    lastSyncedWatchSig: "",
    filter: "all",
    search: "",
    searchTarget: "all",
    searchState: "all",
    searchOpen: false,
    wrap: true,
    diffOpen: false,
    diffScope: "working",
    diffLayout: "unified",
    diffData: null,
    qaOpen: false,
    composeOpen: true,
    attachments: [],
    notifyEnabled: false,
    eventSource: null,
    lastSearchHostsSig: "",
    launchDirInfo: null,
    launchIssues: [],
  };

  const el = (id) => document.getElementById(id);
  const paneKeyStr = (k) => (k ? `${k.host}:${k.pane_id}` : "");

  function setText(node, text) {
    if (node && node.textContent !== text) {
      node.textContent = text;
    }
  }

  function setClass(node, cls) {
    if (node && node.className !== cls) {
      node.className = cls;
    }
  }

  // Keyed in-place DOM reconciler: preserves mounted element identity across SSE
  // snapshot updates so hover/focus and mousedown->mouseup clicks never drop or flicker.
  function reconcileKeyedList(container, items, keyFn, createFn, updateFn, emptyHtml) {
    if (!items.length) {
      if (container.dataset.emptyState !== emptyHtml) {
        container.innerHTML = emptyHtml;
        container.dataset.emptyState = emptyHtml;
      }
      return;
    }
    if (container.dataset.emptyState) {
      container.innerHTML = "";
      delete container.dataset.emptyState;
    }

    const existingByKey = new Map();
    for (const child of Array.from(container.children)) {
      const k = child.dataset && child.dataset.reconcileKey;
      if (k !== undefined) {
        existingByKey.set(k, child);
      } else {
        child.remove();
      }
    }

    const desiredNodes = items.map((item) => {
      const k = keyFn(item);
      let node = existingByKey.get(k);
      if (node) {
        existingByKey.delete(k);
      } else {
        node = createFn(item, k);
        node.dataset.reconcileKey = k;
      }
      updateFn(node, item, k);
      return node;
    });

    for (const stale of existingByKey.values()) {
      stale.remove();
    }

    for (let i = 0; i < desiredNodes.length; i++) {
      const node = desiredNodes[i];
      const current = container.children[i];
      if (current !== node) {
        container.insertBefore(node, current || null);
      }
    }
  }

  function escapeHtml(str) {
    return String(str)
      .replace(/&/g, "&amp;")
      .replace(/</g, "&lt;")
      .replace(/>/g, "&gt;")
      .replace(/"/g, "&quot;");
  }

  function formatRelativeTime(isoOrDate) {
    if (!isoOrDate) return "";
    const ts = typeof isoOrDate === "number" ? isoOrDate : Date.parse(isoOrDate);
    if (!Number.isFinite(ts)) return "";
    const diffSec = Math.max(0, Math.floor((Date.now() - ts) / 1000));
    if (diffSec < 45) return "just now";
    if (diffSec < 3600) return `${Math.floor(diffSec / 60)}m ago`;
    if (diffSec < 86400) return `${Math.floor(diffSec / 3600)}h ago`;
    return `${Math.floor(diffSec / 86400)}d ago`;
  }

  function formatCompactCount(n) {
    if (n == null || !Number.isFinite(n)) return "";
    if (n < 1000) return String(n);
    if (n < 1_000_000) {
      const k = n / 1000;
      return k >= 100 ? `${Math.round(k)}k` : `${k.toFixed(1).replace(/\.0$/, "")}k`;
    }
    const m = n / 1_000_000;
    return m >= 100 ? `${Math.round(m)}M` : `${m.toFixed(1).replace(/\.0$/, "")}M`;
  }

  function shortenPath(rawPath) {
    if (!rawPath) return "";
    const normalized = String(rawPath).replace(/\\/g, "/");
    const homeMatch = normalized.match(/^\/(?:Users|home)\/[^/]+(\/.*)?$/);
    const compact = homeMatch ? `~${homeMatch[1] || ""}` : normalized;
    const parts = compact.split("/").filter(Boolean);
    if (parts.length <= 3) return compact;
    return `${parts[0] === "~" ? "~/" : ".../"}${parts.slice(-2).join("/")}`;
  }

  function isLightThemeActive() {
    return document.documentElement.getAttribute("data-theme") === DEFAULT_WEB_THEME;
  }

  // Theme-aware two-pass ANSI-to-HTML pipeline supporting 16-color, 256-color,
  // truecolor (semicolon & colon ITU T.416), SGR attributes, and dominant canvas
  // background adaptation matching the TUI's preview_colors modes.
  const ANSI_16_DARK_RGB = [
    [30, 34, 42], [224, 108, 117], [152, 195, 121], [229, 192, 123],
    [97, 175, 239], [198, 120, 221], [86, 182, 194], [220, 223, 228],
    [92, 99, 112], [247, 118, 142], [158, 206, 106], [224, 175, 104],
    [122, 162, 247], [187, 154, 247], [125, 207, 255], [255, 255, 255],
  ];
  const ANSI_16_LIGHT_RGB = [
    [35, 38, 32], [184, 50, 50], [38, 110, 44], [152, 94, 8],
    [29, 95, 167], [126, 60, 152], [23, 111, 124], [89, 94, 85],
    [109, 114, 104], [204, 51, 51], [45, 122, 49], [168, 100, 8],
    [37, 99, 235], [139, 63, 176], [14, 116, 144], [28, 30, 26],
  ];

  function rgbCss(r, g, b) {
    return `rgb(${r},${g},${b})`;
  }

  function rgbLuma(r, g, b) {
    return (0.299 * r + 0.587 * g + 0.114 * b) / 255;
  }

  function clampByte(n) {
    return Math.max(0, Math.min(255, Math.round(n)));
  }

  function ansi256ToRgb(n, useLightAnsi16) {
    const idx = Math.max(0, Math.min(255, n | 0));
    if (idx < 16) {
      return (useLightAnsi16 ? ANSI_16_LIGHT_RGB : ANSI_16_DARK_RGB)[idx];
    }
    if (idx >= 232) {
      const v = 8 + (idx - 232) * 10;
      return [v, v, v];
    }
    const offset = idx - 16;
    const steps = [0, 95, 135, 175, 215, 255];
    return [
      steps[Math.floor(offset / 36)],
      steps[Math.floor((offset % 36) / 6)],
      steps[offset % 6],
    ];
  }

  function colorToRgb(color, useLightAnsi16) {
    if (!color) return null;
    if (color.kind === "rgb") return [color.r, color.g, color.b];
    if (color.kind === "ansi16") {
      return (useLightAnsi16 ? ANSI_16_LIGHT_RGB : ANSI_16_DARK_RGB)[color.idx] || ANSI_16_DARK_RGB[7];
    }
    return ansi256ToRgb(color.idx, useLightAnsi16);
  }

  function colorKey(color) {
    if (!color) return "";
    if (color.kind === "rgb") return `rgb:${color.r},${color.g},${color.b}`;
    return `${color.kind}:${color.idx}`;
  }

  function colorsClose(a, b) {
    if (!a || !b) return false;
    if (a.kind === b.kind) {
      if (a.kind === "rgb") {
        return (
          Math.abs(a.r - b.r) <= 8 &&
          Math.abs(a.g - b.g) <= 8 &&
          Math.abs(a.b - b.b) <= 8
        );
      }
      return a.idx === b.idx;
    }
    return false;
  }

  function isDeepTealDarkColor(color) {
    if (!color || color.kind !== "rgb") return false;
    const { r, g, b } = color;
    const max = Math.max(r, g, b);
    const min = Math.min(r, g, b);
    return max <= 78 && b >= g && b > r && max - min <= 64;
  }

  function isNeutralCanvasColor(color) {
    if (!color) return false;
    if (color.kind === "ansi16") {
      return color.idx === 0 || color.idx === 7 || color.idx === 8 || color.idx === 15;
    }
    if (color.kind === "ansi256") {
      const n = color.idx;
      return (
        n === 0 || n === 7 || n === 8 || n === 15 || n === 16 ||
        (n >= 232 && n <= 241) || (n >= 252 && n <= 255)
      );
    }
    const { r, g, b } = color;
    const max = Math.max(r, g, b);
    const min = Math.min(r, g, b);
    const chroma = max - min;
    if (chroma <= 32 && max <= 80) return true;
    if (min >= 205 && chroma <= 32) return true;
    // Deep blue/teal dark themes (e.g. Solarized Dark, Night Owl); excludes green/red diffs.
    return max <= 60 && b >= g && b > r && chroma <= 56;
  }

  function isNeutralDarkSurfaceColor(color, allowTealSurface) {
    if (!color) return false;
    if (color.kind === "ansi16") return color.idx === 0 || color.idx === 8;
    if (color.kind === "ansi256") {
      const n = color.idx;
      return n === 0 || n === 8 || n === 16 || (n >= 232 && n <= 242);
    }
    const { r, g, b } = color;
    const max = Math.max(r, g, b);
    const min = Math.min(r, g, b);
    if (max - min <= 32 && max <= 92) return true;
    return Boolean(allowTealSurface) && isDeepTealDarkColor(color);
  }

  function isNeutralLightSurfaceColor(color) {
    if (!color) return false;
    if (color.kind === "ansi16") return color.idx === 7 || color.idx === 15;
    if (color.kind === "ansi256") {
      const n = color.idx;
      return n === 7 || n === 15 || (n >= 248 && n <= 255);
    }
    const { r, g, b } = color;
    const max = Math.max(r, g, b);
    const min = Math.min(r, g, b);
    return min >= 185 && max - min <= 32;
  }

  function isDarkColor(color) {
    const rgb = colorToRgb(color, false);
    return rgb ? rgbLuma(rgb[0], rgb[1], rgb[2]) < 0.5 : false;
  }

  function adaptRgbForLight(r, g, b, fromDarkSource) {
    const lum = rgbLuma(r, g, b);
    const max = Math.max(r, g, b);
    const min = Math.min(r, g, b);
    const chroma = max - min;

    if (chroma <= 24) {
      if (fromDarkSource) {
        const target = Math.max(0.13, Math.min(0.68, 0.82 - lum * 0.70));
        const v = clampByte(target * 255);
        return rgbCss(v, v, v);
      }
      if (lum <= 0.56) return rgbCss(r, g, b);
      if (lum >= 0.80) {
        const target = Math.max(0.13, Math.min(0.32, 0.98 - lum * 0.85));
        const v = clampByte(target * 255);
        return rgbCss(v, v, v);
      }
      const scale = 0.48 / lum;
      return rgbCss(clampByte(r * scale), clampByte(g * scale), clampByte(b * scale));
    }

    if (lum <= 0.50) return rgbCss(r, g, b);
    const scale = 0.46 / lum;
    return rgbCss(clampByte(r * scale), clampByte(g * scale), clampByte(b * scale));
  }

  function adaptRgbForDark(r, g, b, fromLightSource) {
    if (!fromLightSource) return rgbCss(r, g, b);
    const lum = rgbLuma(r, g, b);
    const max = Math.max(r, g, b);
    const min = Math.min(r, g, b);
    const chroma = max - min;

    if (chroma <= 24) {
      const target = Math.max(0.28, Math.min(0.92, 0.96 - lum * 0.72));
      const v = clampByte(target * 255);
      return rgbCss(v, v, v);
    }
    if (lum >= 0.44) return rgbCss(r, g, b);
    const lift = (0.60 - lum) / Math.max(0.01, 1 - lum);
    return rgbCss(
      clampByte(r + (255 - r) * lift),
      clampByte(g + (255 - g) * lift),
      clampByte(b + (255 - b) * lift)
    );
  }

  function remapFgToThemeCss(color, fromLightSource) {
    if (!color) return null;
    if (color.kind === "ansi16") {
      switch (color.idx) {
        case 0: case 8: return fromLightSource ? "var(--term-text)" : "var(--muted)";
        case 1: case 9: return "var(--err)";
        case 2: case 10: return "var(--done)";
        case 3: case 11: return "var(--wait)";
        case 4: case 6: case 12: case 14: return "var(--work)";
        case 5: case 13: return "var(--accent)";
        default: return fromLightSource ? "var(--muted)" : "var(--term-text)";
      }
    }
    const rgb = colorToRgb(color, false);
    if (!rgb) return null;
    const [r, g, b] = rgb;
    const max = Math.max(r, g, b);
    const min = Math.min(r, g, b);
    const chroma = max - min;

    if (chroma <= 28) {
      const lum = rgbLuma(r, g, b);
      if (fromLightSource) {
        return lum < 0.42 ? "var(--term-text)" : "var(--muted)";
      }
      return lum < 0.60 ? "var(--muted)" : "var(--term-text)";
    }

    let hue;
    if (max === r) {
      hue = 60 * (((g - b) / chroma) % 6);
    } else if (max === g) {
      hue = 60 * ((b - r) / chroma + 2);
    } else {
      hue = 60 * ((r - g) / chroma + 4);
    }
    if (hue < 0) hue += 360;

    if (hue < 25 || hue >= 335) return "var(--err)";
    if (hue < 75) return "var(--wait)";
    if (hue < 165) return "var(--done)";
    if (hue < 255) return "var(--work)";
    return "var(--accent)";
  }

  function parseColonSgrColor(parts) {
    const mode = parseInt(parts[1], 10);
    if (mode === 5 && parts.length >= 3) {
      const idx = parseInt(parts[2], 10);
      if (Number.isFinite(idx) && idx >= 0 && idx <= 255) {
        return { kind: "ansi256", idx };
      }
    } else if (mode === 2 && parts.length >= 5) {
      // ITU T.416 allows `38:2:<cs>:r:g:b` (6+ parts) or shorthand `38:2:r:g:b` (5 parts).
      const off = parts.length >= 6 ? 3 : 2;
      const r = clampByte(parseInt(parts[off], 10) || 0);
      const g = clampByte(parseInt(parts[off + 1], 10) || 0);
      const b = clampByte(parseInt(parts[off + 2], 10) || 0);
      return { kind: "rgb", r, g, b };
    }
    return null;
  }

  function parseAnsiLines(raw) {
    const cleaned = raw
      .replace(/\x1b\][^\x07\x1b]*(?:\x07|\x1b\\)/g, "")
      .replace(/\x1b\[[0-9;?]*[A-LN-Za-ln-z]/g, "");

    const lines = [[]];
    let curLine = lines[0];
    let fg = null;
    let bg = null;
    let bold = false;
    let dim = false;
    let italic = false;
    let underline = false;
    let inverse = false;
    let strike = false;

    const pushChunk = (chunk) => {
      if (!chunk) return;
      const parts = chunk.split("\n");
      for (let p = 0; p < parts.length; p++) {
        if (p > 0) {
          curLine = [];
          lines.push(curLine);
        }
        const text = parts[p].replace(/\r$/, "");
        if (!text) continue;
        curLine.push({ text, fg, bg, bold, dim, italic, underline, inverse, strike });
      }
    };

    const re = /\x1b\[([0-9;:]*)m/g;
    let last = 0;
    let m;
    while ((m = re.exec(cleaned)) !== null) {
      pushChunk(cleaned.slice(last, m.index));
      last = re.lastIndex;
      const tokens = m[1] === "" ? ["0"] : m[1].split(";");
      for (let i = 0; i < tokens.length; i++) {
        const tok = tokens[i];
        if (tok.includes(":")) {
          const sub = tok.split(":");
          const head = parseInt(sub[0], 10) || 0;
          if (head === 38) {
            const c = parseColonSgrColor(sub);
            if (c) fg = c;
          } else if (head === 48) {
            const c = parseColonSgrColor(sub);
            if (c) bg = c;
          } else if (head === 4) {
            underline = (parseInt(sub[1], 10) || 0) !== 0;
          }
          continue;
        }
        const c = parseInt(tok, 10) || 0;
        if (c === 0) {
          fg = bg = null;
          bold = dim = italic = underline = inverse = strike = false;
        } else if (c === 1) bold = true;
        else if (c === 2) dim = true;
        else if (c === 3) italic = true;
        else if (c === 4) underline = true;
        else if (c === 7) inverse = true;
        else if (c === 9) strike = true;
        else if (c === 22) { bold = false; dim = false; }
        else if (c === 23) italic = false;
        else if (c === 24) underline = false;
        else if (c === 27) inverse = false;
        else if (c === 29) strike = false;
        else if (c >= 30 && c <= 37) fg = { kind: "ansi16", idx: c - 30 };
        else if (c === 39) fg = null;
        else if (c >= 40 && c <= 47) bg = { kind: "ansi16", idx: c - 40 };
        else if (c === 49) bg = null;
        else if (c >= 90 && c <= 97) fg = { kind: "ansi16", idx: c - 90 + 8 };
        else if (c >= 100 && c <= 107) bg = { kind: "ansi16", idx: c - 100 + 8 };
        else if ((c === 38 || c === 48) && i + 2 < tokens.length && (parseInt(tokens[i + 1], 10) || 0) === 5) {
          const idx = clampByte(parseInt(tokens[i + 2], 10) || 0);
          const col = { kind: "ansi256", idx };
          if (c === 38) fg = col;
          else bg = col;
          i += 2;
        } else if ((c === 38 || c === 48) && i + 4 < tokens.length && (parseInt(tokens[i + 1], 10) || 0) === 2) {
          const col = {
            kind: "rgb",
            r: clampByte(parseInt(tokens[i + 2], 10) || 0),
            g: clampByte(parseInt(tokens[i + 3], 10) || 0),
            b: clampByte(parseInt(tokens[i + 4], 10) || 0),
          };
          if (c === 38) fg = col;
          else bg = col;
          i += 4;
        }
      }
    }
    pushChunk(cleaned.slice(last));
    return lines;
  }

  function detectDominantCanvasBg(lines) {
    const counts = new Map();
    let totalChars = 0;
    let totalBgChars = 0;

    for (const line of lines) {
      for (const run of line) {
        const len = run.text.length;
        if (!len) continue;
        totalChars += len;
        if (!run.bg || run.inverse) continue;
        totalBgChars += len;
        const key = colorKey(run.bg);
        const prev = counts.get(key);
        if (prev) {
          prev.count += len;
        } else {
          counts.set(key, { color: run.bg, count: len });
        }
      }
    }

    let best = null;
    for (const entry of counts.values()) {
      if (!best || entry.count > best.count) best = entry;
    }
    if (!best || !best.count || !isNeutralCanvasColor(best.color)) {
      return null;
    }
    const coversTotal = best.count * 100 >= totalChars * 20;
    const coversBg = best.count * 100 >= totalBgChars * 40;
    if (!coversTotal && !coversBg) {
      return null;
    }

    // When a large card/modal occupies more cells than the surrounding canvas,
    // prefer the darkest dark (or lightest light) frequent neutral canvas color
    // so elevated cards remain distinct as `--term-surface`.
    const bestIsDark = isDarkColor(best.color);
    const bestRgb = colorToRgb(best.color, false);
    let chosen = best.color;
    let chosenLum = bestRgb ? rgbLuma(bestRgb[0], bestRgb[1], bestRgb[2]) : 0;

    for (const entry of counts.values()) {
      if (!isNeutralCanvasColor(entry.color)) continue;
      if (isDarkColor(entry.color) !== bestIsDark) continue;
      if (entry.count * 100 < totalBgChars * 15) continue;
      if (colorsClose(entry.color, chosen)) continue;
      const rgb = colorToRgb(entry.color, false);
      if (!rgb) continue;
      const lum = rgbLuma(rgb[0], rgb[1], rgb[2]);
      if ((bestIsDark && lum < chosenLum) || (!bestIsDark && lum > chosenLum)) {
        chosen = entry.color;
        chosenLum = lum;
      }
    }

    return chosen;
  }

  function stripAnsi(raw) {
    if (!raw) return "";
    return raw
      .replace(/\x1b\][^\x07\x1b]*(?:\x07|\x1b\\)/g, "")
      .replace(/\x1b\[[0-9;:?]*[A-Za-z]/g, "");
  }

  function ansiToHtml(raw, colorMode) {
    if (!raw) return '<span class="muted">(waiting for session output...)</span>';
    const mode = PREVIEW_COLOR_MODES.includes(colorMode) ? colorMode : "adapt";
    const lightMode = isLightThemeActive();
    const lines = parseAnsiLines(raw);
    const dominantBg = mode === "passthrough" ? null : detectDominantCanvasBg(lines);
    const domIsDark = dominantBg ? isDarkColor(dominantBg) : false;
    const domIsLight = dominantBg ? !domIsDark : false;
    const domIsTeal = dominantBg ? isDeepTealDarkColor(dominantBg) : false;

    const renderedLines = lines.map((line) => {
      const styledRuns = [];

      for (const run of line) {
        let fgColor = run.fg;
        let bgColor = run.bg;
        let cssFg = null;
        let cssBg = null;
        let keptVividBg = false;
        let remappedFromDarkSurface = false;
        let remappedFromLightSurface = false;

        if (run.inverse) {
          const origFg = fgColor;
          const origBg = bgColor;
          fgColor = origBg;
          bgColor = origFg;
          if (!bgColor) {
            cssBg = "var(--term-text)";
            cssFg = fgColor ? rgbCss(...colorToRgb(fgColor, lightMode)) : "var(--term-bg)";
            keptVividBg = true;
          } else {
            const bgRgb = colorToRgb(bgColor, false);
            cssBg = rgbCss(bgRgb[0], bgRgb[1], bgRgb[2]);
            keptVividBg = true;
            if (fgColor) {
              const fgRgb = colorToRgb(fgColor, false);
              cssFg = rgbCss(fgRgb[0], fgRgb[1], fgRgb[2]);
            } else {
              cssFg = rgbLuma(bgRgb[0], bgRgb[1], bgRgb[2]) < 0.5 ? "#f5f7fa" : "#14161a";
            }
          }
        } else if (mode === "passthrough") {
          if (bgColor) {
            const bgRgb = colorToRgb(bgColor, false);
            cssBg = rgbCss(bgRgb[0], bgRgb[1], bgRgb[2]);
            if (fgColor) {
              const fgRgb = colorToRgb(fgColor, false);
              cssFg = rgbCss(fgRgb[0], fgRgb[1], fgRgb[2]);
            } else {
              const bgLum = rgbLuma(bgRgb[0], bgRgb[1], bgRgb[2]);
              if (lightMode && bgLum < 0.45) cssFg = "#e6edf3";
              else if (!lightMode && bgLum >= 0.65) cssFg = "#1c1e1a";
            }
          } else if (fgColor) {
            const fgRgb = colorToRgb(fgColor, lightMode);
            cssFg = lightMode
              ? adaptRgbForLight(fgRgb[0], fgRgb[1], fgRgb[2], false)
              : rgbCss(fgRgb[0], fgRgb[1], fgRgb[2]);
          }
        } else {
          // Adapt or Theme mode: strip dominant canvas bg, remap neutral card surfaces,
          // and preserve vivid highlight/button/diff backgrounds with their foregrounds.
          if (bgColor) {
            if (dominantBg && colorsClose(bgColor, dominantBg)) {
              cssBg = null;
              if (domIsDark) remappedFromDarkSurface = true;
              else remappedFromLightSurface = true;
            } else if (isNeutralDarkSurfaceColor(bgColor, domIsTeal)) {
              cssBg = "var(--term-surface)";
              remappedFromDarkSurface = true;
            } else if (isNeutralLightSurfaceColor(bgColor) && (domIsLight || !lightMode)) {
              cssBg = "var(--term-surface)";
              remappedFromLightSurface = true;
            } else {
              const bgRgb = colorToRgb(bgColor, false);
              cssBg = rgbCss(bgRgb[0], bgRgb[1], bgRgb[2]);
              keptVividBg = true;
            }
          }

          if (keptVividBg) {
            if (fgColor) {
              const fgRgb = colorToRgb(fgColor, false);
              cssFg = rgbCss(fgRgb[0], fgRgb[1], fgRgb[2]);
            } else if (bgColor) {
              const bgRgb = colorToRgb(bgColor, false);
              const bgLum = rgbLuma(bgRgb[0], bgRgb[1], bgRgb[2]);
              if (lightMode && bgLum < 0.45) cssFg = "#f5f7fa";
              else if (!lightMode && bgLum >= 0.55) cssFg = "#14161a";
            }
          } else if (fgColor) {
            const fromDarkSource = domIsDark || remappedFromDarkSurface;
            const fromLightSource = domIsLight || remappedFromLightSurface;
            if (mode === "theme") {
              cssFg = remapFgToThemeCss(fgColor, fromLightSource);
            } else if (lightMode) {
              if (fgColor.kind === "ansi16") {
                const rgb = colorToRgb(fgColor, true);
                cssFg = rgbCss(rgb[0], rgb[1], rgb[2]);
              } else {
                const rgb = colorToRgb(fgColor, false);
                cssFg = adaptRgbForLight(rgb[0], rgb[1], rgb[2], fromDarkSource);
              }
            } else {
              const rgb = colorToRgb(fgColor, false);
              cssFg = adaptRgbForDark(rgb[0], rgb[1], rgb[2], fromLightSource);
            }
          }
        }

        styledRuns.push({
          text: run.text,
          cssFg,
          cssBg,
          bold: run.bold,
          dim: run.dim,
          italic: run.italic,
          underline: run.underline,
          strike: run.strike,
        });
      }

      // Trim trailing whitespace on transparent (stripped canvas) runs so full-width
      // TUI padding spaces do not wrap into phantom blank lines on narrower viewports.
      if (mode !== "passthrough") {
        while (styledRuns.length > 0) {
          const tail = styledRuns[styledRuns.length - 1];
          if (tail.cssBg) break;
          const trimmed = tail.text.replace(/[ \t]+$/, "");
          if (trimmed.length === 0) {
            styledRuns.pop();
          } else {
            tail.text = trimmed;
            break;
          }
        }
      }

      // Coalesce adjacent runs with identical rendered styles to keep DOM compact.
      let lineHtml = "";
      let i = 0;
      while (i < styledRuns.length) {
        const cur = styledRuns[i];
        let text = cur.text;
        while (i + 1 < styledRuns.length) {
          const nxt = styledRuns[i + 1];
          if (
            nxt.cssFg === cur.cssFg &&
            nxt.cssBg === cur.cssBg &&
            nxt.bold === cur.bold &&
            nxt.dim === cur.dim &&
            nxt.italic === cur.italic &&
            nxt.underline === cur.underline &&
            nxt.strike === cur.strike
          ) {
            text += nxt.text;
            i++;
          } else {
            break;
          }
        }

        const styles = [];
        if (cur.cssFg) styles.push(`color:${cur.cssFg}`);
        if (cur.cssBg) styles.push(`background:${cur.cssBg}`);
        if (cur.bold) styles.push("font-weight:700");
        if (cur.dim) styles.push("opacity:0.7");
        if (cur.italic) styles.push("font-style:italic");
        if (cur.underline && cur.strike) styles.push("text-decoration:underline line-through");
        else if (cur.underline) styles.push("text-decoration:underline");
        else if (cur.strike) styles.push("text-decoration:line-through");

        const safe = escapeHtml(text);
        if (styles.length) {
          const cls = cur.cssBg ? ' class="term-bg"' : "";
          lineHtml += `<span${cls} style="${styles.join(";")}">${safe}</span>`;
        } else {
          lineHtml += safe;
        }
        i++;
      }

      return lineHtml;
    });

    return renderedLines.join("\n");
  }

  function stateInfo(agentState) {
    if (!agentState) return { kind: "idle", label: "IDLE", attentionTag: "", detail: "" };
    if (typeof agentState === "string") {
      const kind = agentState.toLowerCase();
      return { kind, label: kind.toUpperCase(), attentionTag: kind.toUpperCase(), detail: "" };
    }
    const kind = (agentState.state || "idle").toLowerCase();
    const labelMap = { waiting: "WAIT", error: "ERR", done: "DONE", working: "WORK", idle: "IDLE" };
    let attentionTag = labelMap[kind] || kind.toUpperCase();
    if (kind === "waiting" && agentState.kind) {
      attentionTag = String(agentState.kind).toUpperCase();
    } else if (kind === "error") {
      attentionTag = "ERROR";
    } else if (kind === "done") {
      attentionTag = "REVIEW";
    }
    return {
      kind,
      label: labelMap[kind] || kind.toUpperCase(),
      attentionTag,
      detail: agentState.detail || "",
    };
  }

  function isAttentionPane(pane) {
    const kind = stateInfo(pane.state).kind;
    return kind === "waiting" || kind === "error" || kind === "done";
  }

  function urgencyRank(pane) {
    const kind = stateInfo(pane.state).kind;
    const order = { waiting: 0, error: 1, done: 2, working: 3, idle: 4 };
    return order[kind] ?? 5;
  }

  function paneDisplayTitle(pane) {
    if (pane.raw.custom_name && pane.raw.custom_name.trim()) return pane.raw.custom_name.trim();
    const meta = (pane.raw.agent_metadata || []).find(
      (m) => m.agent && m.agent.toLowerCase() === String(pane.agent || "").toLowerCase()
    );
    if (meta && meta.title && meta.title.trim()) return meta.title.trim();
    if (pane.raw.pane_title && pane.raw.pane_title.trim()) return pane.raw.pane_title.trim();
    return pane.raw.session_name;
  }

  function paneModelName(pane) {
    const meta = (pane.raw.agent_metadata || []).find(
      (m) => m.agent && m.agent.toLowerCase() === String(pane.agent || "").toLowerCase()
    );
    return meta && meta.model ? meta.model : "";
  }

  function setStatus(msg) {
    el("status-message").textContent = msg;
  }

  function setMobileDrawerOpen(open) {
    el("nav-drawer").classList.toggle("open", open);
    el("mobile-backdrop").classList.toggle("hidden", !open);
    el("mobile-nav-btn").setAttribute("aria-expanded", String(open));
  }

  async function api(path, opts = {}) {
    const res = await fetch(path, {
      credentials: "same-origin",
      headers: {
        ...(opts.body && !(opts.body instanceof FormData) ? { "Content-Type": "application/json" } : {}),
        ...(opts.headers || {}),
      },
      ...opts,
    });
    if (res.status === 401) {
      el("auth-modal").classList.remove("hidden");
      throw new Error("Authentication required");
    }
    const data = await res.json().catch(() => ({}));
    if (!res.ok) {
      throw new Error(data.error || `HTTP ${res.status}`);
    }
    return data;
  }

  function applyTheme(name, persist = true) {
    const root = document.documentElement;
    root.classList.add("theme-switching");
    root.setAttribute("data-theme", name);
    // Flush styles synchronously so controls switch themes cleanly in one frame.
    void root.offsetWidth;
    root.classList.remove("theme-switching");
    if (persist) {
      localStorage.setItem("atm_theme", name);
    }
    const sel = el("theme-select");
    if (sel && sel.value !== name) sel.value = name;
    renderPreviews();
  }

  function allPanes() {
    return state.snapshot.panes || [];
  }

  function attentionPanes() {
    return allPanes()
      .filter(isAttentionPane)
      .sort((a, b) => {
        const diff = urgencyRank(a) - urgencyRank(b);
        if (diff !== 0) return diff;
        const tsDiff = Date.parse(b.state_since || 0) - Date.parse(a.state_since || 0);
        if (tsDiff !== 0) return tsDiff;
        return paneKeyStr(a.key).localeCompare(paneKeyStr(b.key));
      });
  }

  function matchesQuery(pane, query) {
    if (!query) return true;
    const st = stateInfo(pane.state);
    const hay = [
      pane.key.host,
      pane.key.pane_id,
      pane.agent,
      pane.raw.session_name,
      pane.raw.custom_name || "",
      pane.raw.pane_current_path,
      pane.raw.pane_title,
      paneDisplayTitle(pane),
      st.detail,
      stripAnsi(pane.raw.captured_ansi || "").slice(-600),
    ].join(" ").toLowerCase();
    return hay.includes(query);
  }

  function visibleSessions() {
    const q = state.search.trim().toLowerCase();
    return allPanes()
      .filter((p) => {
        if (state.selectedTarget !== "all" && p.key.host !== state.selectedTarget) {
          return false;
        }
        const st = stateInfo(p.state);
        if (state.filter === "attention" && !isAttentionPane(p)) return false;
        if (state.filter === "working" && st.kind !== "working") return false;
        return matchesQuery(p, q);
      })
      .sort((a, b) => {
        const diff = urgencyRank(a) - urgencyRank(b);
        if (diff !== 0) return diff;
        return paneKeyStr(a.key).localeCompare(paneKeyStr(b.key));
      });
  }

  function findPane(keyStr) {
    return allPanes().find((p) => paneKeyStr(p.key) === keyStr) || null;
  }

  function prForPane(keyStr) {
    return (state.snapshot.pr_statuses || []).find((s) => paneKeyStr(s.pane) === keyStr) || null;
  }

  function conflictsForPane(keyStr) {
    return (state.snapshot.worktree_conflicts || []).filter((c) =>
      (c.panes || []).some((pk) => paneKeyStr(pk) === keyStr)
    );
  }

  function renderAttentionQueue() {
    const items = attentionPanes();
    const countEl = el("attention-count");
    setText(countEl, String(items.length));
    countEl.classList.toggle("zero", items.length === 0);

    const mobileDot = el("mobile-attn-dot");
    setText(mobileDot, String(items.length));
    mobileDot.classList.toggle("hidden", items.length === 0);

    const list = el("attention-list");
    reconcileKeyedList(
      list,
      items,
      (p) => paneKeyStr(p.key),
      (_p, k) => {
        const btn = document.createElement("button");
        btn.type = "button";
        btn.setAttribute("data-key", k);
        btn.innerHTML =
          '<div class="attention-card-top">' +
          '<span class="attention-card-title"></span>' +
          '<span class="attention-kind"></span>' +
          "</div>" +
          '<div class="attention-card-meta">' +
          '<span class="attention-host"></span>' +
          '<span class="attention-when"></span>' +
          "</div>";
        return btn;
      },
      (node, p, k) => {
        const st = stateInfo(p.state);
        const isSel = k === state.selectedKey;
        setClass(node, `attention-card ${st.kind}${isSel ? " selected" : ""}`);
        node.setAttribute("data-key", k);
        setText(node.querySelector(".attention-card-title"), paneDisplayTitle(p));
        setText(node.querySelector(".attention-kind"), st.attentionTag);
        setText(node.querySelector(".attention-host"), p.key.host);
        setText(node.querySelector(".attention-when"), formatRelativeTime(p.state_since || p.last_seen) || p.agent);
      },
      '<div class="attention-empty">All clear — no sessions need attention.</div>'
    );
  }

  function renderTargets() {
    const hosts = state.snapshot.hosts || [];
    const panes = allPanes();
    if (state.selectedTarget !== "all" && !hosts.some((h) => h.name === state.selectedTarget)) {
      state.selectedTarget = "all";
    }

    setText(el("target-count"), String(hosts.length));
    setText(el("scope-pill"), state.selectedTarget === "all" ? "All targets" : state.selectedTarget);

    // Only rebuild search target dropdown when the host roster actually changes.
    const hostsSig = hosts.map((h) => h.name).join("\0");
    const searchSel = el("search-target-filter");
    if (hostsSig !== state.lastSearchHostsSig) {
      state.lastSearchHostsSig = hostsSig;
      const prevVal = state.searchTarget;
      searchSel.innerHTML =
        '<option value="all">All targets</option>' +
        hosts.map((h) => `<option value="${escapeHtml(h.name)}">${escapeHtml(h.name)}</option>`).join("");
      searchSel.value = hosts.some((h) => h.name === prevVal) ? prevVal : "all";
      state.searchTarget = searchSel.value;
    }

    const allConnected = hosts.some((h) => h.health && h.health.status === "connected");
    const anyOffline = hosts.some((h) => h.health && h.health.status === "offline");
    const allHealthCls = anyOffline ? "degraded" : allConnected ? "connected" : "connecting";
    const totalAttn = attentionPanes().length;

    const targetItems = [
      {
        id: "all",
        name: "All targets",
        healthCls: allHealthCls,
        count: panes.length,
        metaLeft: `${hosts.length} target${hosts.length === 1 ? "" : "s"}`,
        attnText: totalAttn ? `${totalAttn} attention` : "",
        hasErr: false,
      },
      ...hosts.map((h) => {
        const healthStatus = (h.health && h.health.status) || "connecting";
        const healthText = healthStatus === "connected" ? "online" : healthStatus;
        const recency = h.last_ok ? formatRelativeTime(h.last_ok) : "";
        const hostPanes = panes.filter((p) => p.key.host === h.name);
        const attnCount = hostPanes.filter(isAttentionPane).length;
        const hasErr = hostPanes.some((p) => stateInfo(p.state).kind === "error");
        return {
          id: h.name,
          name: h.name,
          healthCls: healthStatus,
          count: h.agent_count,
          metaLeft: [healthText, recency].filter(Boolean).join(" · "),
          attnText: attnCount ? `${attnCount} attn` : "",
          hasErr,
        };
      }),
    ];

    reconcileKeyedList(
      el("target-list"),
      targetItems,
      (t) => t.id,
      (_t, id) => {
        const btn = document.createElement("button");
        btn.type = "button";
        btn.setAttribute("data-target", id);
        btn.innerHTML =
          '<div class="target-card-top">' +
          '<span class="target-name-wrap"><span class="health-dot"></span><span class="target-name"></span></span>' +
          '<span class="target-count-chip"></span>' +
          "</div>" +
          '<div class="target-sub">' +
          '<span class="target-meta-left"></span>' +
          '<span class="target-attn-tag hidden"></span>' +
          "</div>";
        return btn;
      },
      (node, t) => {
        setClass(node, `target-card${state.selectedTarget === t.id ? " selected" : ""}`);
        node.setAttribute("data-target", t.id);
        setClass(node.querySelector(".health-dot"), `health-dot ${t.healthCls}`);
        setText(node.querySelector(".target-name"), t.name);
        setText(node.querySelector(".target-count-chip"), String(t.count));
        setText(node.querySelector(".target-meta-left"), t.metaLeft);
        const attnEl = node.querySelector(".target-attn-tag");
        if (t.attnText) {
          setText(attnEl, t.attnText);
          setClass(attnEl, `target-attn-tag${t.hasErr ? " err" : ""}`);
        } else {
          setClass(attnEl, "target-attn-tag hidden");
        }
      },
      ""
    );
  }

  function selectTarget(targetName) {
    state.selectedTarget = targetName || "all";
    const sessions = visibleSessions();
    if (!sessions.some((p) => paneKeyStr(p.key) === state.selectedKey)) {
      state.selectedKey = sessions.length ? paneKeyStr(sessions[0].key) : null;
    }
    renderAll();
    if (state.selectedKey) {
      syncSelectedPaneBackend(state.selectedKey);
    }
  }

  function renderSessions() {
    const sessions = visibleSessions();
    const hosts = state.snapshot.hosts || [];
    const targetObj = hosts.find((h) => h.name === state.selectedTarget);

    setText(
      el("session-scope-title"),
      state.selectedTarget === "all" ? "All targets" : state.selectedTarget
    );
    if (targetObj) {
      const health = (targetObj.health && targetObj.health.status) === "connected"
        ? "online"
        : (targetObj.health && targetObj.health.status) || "connecting";
      setText(
        el("session-scope-subtitle"),
        `${health} · ${sessions.length} session${sessions.length === 1 ? "" : "s"}`
      );
    } else {
      setText(
        el("session-scope-subtitle"),
        `${sessions.length} session${sessions.length === 1 ? "" : "s"} across ${hosts.length} target${hosts.length === 1 ? "" : "s"}`
      );
    }

    const prevSelectedKey = state.selectedKey;
    const prevPinnedKey = state.pinnedKey;
    if (!state.selectedKey || !findPane(state.selectedKey)) {
      state.selectedKey = sessions.length ? paneKeyStr(sessions[0].key) : null;
    }
    if (state.pinnedKey && !findPane(state.pinnedKey)) {
      state.pinnedKey = null;
    }
    if (
      (state.selectedKey !== prevSelectedKey || state.pinnedKey !== prevPinnedKey) &&
      state.eventSource
    ) {
      syncWatchedPanes();
    }

    const targetHint =
      state.selectedTarget === "all" ? "any target" : `target ${state.selectedTarget}`;
    const canLaunch = !state.config.read_only;
    const emptyHtml =
      '<div class="empty-state">' +
      '<div class="empty-state-title">No sessions found</div>' +
      `<div class="empty-state-body">No matching agent sessions on ${escapeHtml(targetHint)}.</div>` +
      (canLaunch ? '<button class="mini-btn accent" type="button" data-action="launch">+ Launch session</button>' : "") +
      "</div>";

    reconcileKeyedList(
      el("session-list"),
      sessions,
      (p) => paneKeyStr(p.key),
      (_p, k) => {
        const btn = document.createElement("button");
        btn.type = "button";
        btn.setAttribute("data-key", k);
        btn.innerHTML =
          '<div class="session-row-top">' +
          '<span class="state-badge"></span>' +
          '<span class="session-title"></span>' +
          "</div>" +
          '<div class="session-row-meta">' +
          '<span class="agent-tag"></span>' +
          '<span class="session-host hidden"></span>' +
          '<span class="pin-badge hidden">PIN</span>' +
          '<span class="conflict-pill hidden"></span>' +
          '<span class="pr-badge hidden"></span>' +
          "</div>" +
          '<div class="session-path hidden"></div>';
        return btn;
      },
      (node, p, k) => {
        const st = stateInfo(p.state);
        const pr = prForPane(k);
        const conflicts = conflictsForPane(k);
        const isSel = k === state.selectedKey;
        const isPin = k === state.pinnedKey;
        const shortDir = shortenPath(p.raw.pane_current_path);

        setClass(node, `session-item${isSel ? " selected" : ""}`);
        node.setAttribute("data-key", k);

        const badge = node.querySelector(".state-badge");
        setClass(badge, `state-badge ${st.kind}`);
        setText(badge, st.label);
        setText(node.querySelector(".session-title"), paneDisplayTitle(p));
        setText(node.querySelector(".agent-tag"), p.agent);

        const hostEl = node.querySelector(".session-host");
        if (state.selectedTarget === "all") {
          setText(hostEl, p.key.host);
          hostEl.classList.remove("hidden");
        } else {
          hostEl.classList.add("hidden");
        }

        node.querySelector(".pin-badge").classList.toggle("hidden", !isPin);

        const confEl = node.querySelector(".conflict-pill");
        if (conflicts.length) {
          setText(confEl, `!${conflicts.length}`);
          confEl.classList.remove("hidden");
        } else {
          confEl.classList.add("hidden");
        }

        const prEl = node.querySelector(".pr-badge");
        if (pr) {
          setText(prEl, `#${pr.badge.number}`);
          setClass(prEl, `pr-badge ${pr.badge.ci}`);
        } else {
          setClass(prEl, "pr-badge hidden");
        }

        const pathEl = node.querySelector(".session-path");
        if (shortDir) {
          setText(pathEl, shortDir);
          pathEl.classList.remove("hidden");
        } else {
          pathEl.classList.add("hidden");
        }
      },
      emptyHtml
    );
  }

  function renderContextFooter(active) {
    const metricEl = el("context-metric");
    const trackEl = el("context-bar-track");
    const fillEl = el("context-bar-fill");
    const detailEl = el("context-detail");

    if (!active) {
      metricEl.className = "context-metric muted";
      metricEl.textContent = "No active session";
      trackEl.classList.add("hidden");
      detailEl.textContent = "Select a session to view context and telemetry.";
      return;
    }

    const tok = active.tokens;
    const pct =
      tok && tok.context_percent != null
        ? tok.context_percent
        : tok && tok.context_used != null && tok.context_limit > 0
          ? Math.min(100, Math.round((tok.context_used / tok.context_limit) * 100))
          : null;

    if (pct != null) {
      const tone = pct >= 90 ? "danger" : pct >= 75 ? "warn" : "";
      metricEl.className = `context-metric ${tone}`;
      metricEl.textContent = `${pct}%`;
      trackEl.classList.remove("hidden");
      fillEl.className = `context-bar-fill ${tone}`;
      fillEl.style.width = `${Math.max(2, Math.min(100, pct))}%`;
      const parts = [];
      if (tok.context_used != null && tok.context_limit != null) {
        parts.push(`${formatCompactCount(tok.context_used)} / ${formatCompactCount(tok.context_limit)}`);
      } else if (tok.context_used != null) {
        parts.push(`${formatCompactCount(tok.context_used)} ctx`);
      }
      const model = paneModelName(active);
      if (model) parts.push(model);
      if (tok.cache_read_tokens != null) {
        parts.push(`cache ${formatCompactCount(tok.cache_read_tokens)}`);
      }
      detailEl.textContent = parts.join(" · ") || `${active.agent} on ${active.key.host}`;
      return;
    }

    trackEl.classList.add("hidden");
    metricEl.className = "context-metric muted";
    metricEl.textContent = `${active.agent} · ${active.key.host}`;
    const model = paneModelName(active);
    const coords = `${active.raw.session_name}:${active.raw.window_index}.${active.raw.pane_index}`;
    detailEl.textContent = [model, coords].filter(Boolean).join(" · ");
  }

  function applyPreviewColors(mode, persist = true) {
    const normalized = PREVIEW_COLOR_MODES.includes(mode) ? mode : "adapt";
    state.previewColors = normalized;
    if (persist) {
      localStorage.setItem("atm_preview_colors", normalized);
    }
    const btn = el("colors-btn");
    if (btn) {
      setText(btn, `Colors: ${PREVIEW_COLOR_LABELS[normalized]}`);
    }
    renderPreviews();
  }

  function renderHistoryHtml(historyText) {
    const lines = String(historyText).replace(/\r\n/g, "\n").split("\n");
    const body = lines
      .map((line) => {
        if (line.startsWith("❯ ")) {
          return `<span class="term-hist-prompt">❯ </span><span class="term-hist-user">${escapeHtml(line.slice(2))}</span>`;
        }
        if (line.startsWith("  ● ")) {
          return `<span class="term-hist-tool">${escapeHtml(line)}</span>`;
        }
        return escapeHtml(line);
      })
      .join("\n");
    return (
      '<div class="term-divider"><span>Earlier session history</span></div>' +
      `${body}\n` +
      '<div class="term-divider live"><span>Live terminal viewport</span></div>'
    );
  }

  function renderTerminalInto(container, pane) {
    const paneKey = pane ? paneKeyStr(pane.key) : "";
    const rawAnsi = pane ? (pane.raw.captured_ansi || "") : "";
    const rawHistory =
      pane && pane.raw.pane_alternate_on && pane.raw.history_text && pane.raw.history_text.trim()
        ? pane.raw.history_text
        : "";
    const theme = document.documentElement.getAttribute("data-theme") || "";
    const sig = `${paneKey}|${theme}|${state.previewColors}|${state.wrap ? 1 : 0}|${rawHistory.length}:${rawHistory.slice(0, 64)}:${rawHistory.slice(-64)}|${rawAnsi}`;
    container.classList.toggle("nowrap", !state.wrap);
    if (container._lastRenderSig === sig) {
      return;
    }

    const paneChanged = container._lastPaneKey !== paneKey;
    const prevScrollTop = container.scrollTop;
    const prevScrollHeight = container.scrollHeight;
    const distFromBottom = prevScrollHeight - prevScrollTop - container.clientHeight;
    const atBottom = paneChanged || distFromBottom <= 16;

    const headSample = rawHistory
      ? `H:${rawHistory.slice(0, 80)}`
      : `A:${rawAnsi.slice(0, 80)}`;
    const prependedAbove =
      !paneChanged &&
      Boolean(container._lastHeadSample) &&
      container._lastHeadSample !== headSample &&
      (rawHistory.length > (container._lastHistoryLen || 0) ||
        rawAnsi.length > (container._lastAnsiLen || 0));

    container._lastRenderSig = sig;
    container._lastPaneKey = paneKey;
    container._lastHeadSample = headSample;
    container._lastHistoryLen = rawHistory.length;
    container._lastAnsiLen = rawAnsi.length;

    const liveHtml = ansiToHtml(rawAnsi, state.previewColors);
    container.innerHTML = rawHistory ? `${renderHistoryHtml(rawHistory)}${liveHtml}` : liveHtml;

    if (atBottom) {
      container.scrollTop = container.scrollHeight;
    } else if (prependedAbove) {
      const delta = container.scrollHeight - prevScrollHeight;
      container.scrollTop = Math.max(0, prevScrollTop + delta);
    } else {
      container.scrollTop = prevScrollTop;
    }
  }

  function renderPreviews() {
    const active = findPane(state.selectedKey);
    const pinned =
      state.pinnedKey && state.pinnedKey !== state.selectedKey
        ? findPane(state.pinnedKey)
        : null;

    const grid = el("preview-grid");
    grid.classList.toggle("split", Boolean(pinned));
    el("pinned-stage").classList.toggle("hidden", !pinned);
    if (pinned) {
      el("pinned-title").textContent = `${paneDisplayTitle(pinned)} · ${pinned.key.host} (${pinned.raw.session_name}:${pinned.raw.window_index}.${pinned.raw.pane_index})`;
      renderTerminalInto(el("pinned-terminal"), pinned);
    }

    renderContextFooter(active);

    const badge = el("active-state-badge");
    const prEl = el("active-pr-badge");
    const confEl = el("conflict-banner");
    const copyPathBtn = el("copy-path-btn");
    const pinBtn = el("pin-btn");
    const diffBtn = el("diff-btn");

    pinBtn.classList.toggle("active", Boolean(active && state.pinnedKey === state.selectedKey));
    pinBtn.textContent = active && state.pinnedKey === state.selectedKey ? "Pinned" : "Pin";
    diffBtn.classList.toggle("active", state.diffOpen);

    if (!active) {
      badge.className = "state-badge idle";
      badge.textContent = "IDLE";
      el("active-title").textContent = "No session selected";
      el("active-meta").textContent = "Choose a session from the workspace rail or launch a new one.";
      prEl.classList.add("hidden");
      confEl.classList.add("hidden");
      copyPathBtn.classList.add("hidden");
      el("composer-bar").classList.add("hidden");
      el("qa-bar").classList.add("hidden");
      el("terminal-container").classList.remove("hidden");
      el("diff-container").classList.add("hidden");
      const canLaunch = !state.config.read_only;
      const term = el("terminal-container");
      const emptySig = `__empty__|${canLaunch ? 1 : 0}`;
      if (term._lastRenderSig !== emptySig) {
        term._lastRenderSig = emptySig;
        term.innerHTML = `
          <div class="stage-empty">
            <h3>Calm workspace ready</h3>
            <p>Select a target or session on the left to monitor terminal output, review git diffs, and send prompts.</p>
            ${canLaunch ? '<button id="stage-empty-launch" class="tool-btn primary" type="button" data-action="launch">+ Launch Session</button>' : ""}
          </div>`;
      }
      return;
    }

    const st = stateInfo(active.state);
    setClass(badge, `state-badge ${st.kind}`);
    setText(badge, st.label);
    setText(el("active-title"), paneDisplayTitle(active));

    const model = paneModelName(active);
    const metaParts = [
      active.key.host,
      active.agent,
      `${active.raw.session_name}:${active.raw.window_index}.${active.raw.pane_index}`,
      shortenPath(active.raw.pane_current_path),
      model,
    ].filter(Boolean);
    setText(el("active-meta"), metaParts.join(" · "));
    copyPathBtn.classList.toggle("hidden", !active.raw.pane_current_path);

    const pr = prForPane(state.selectedKey);
    if (pr) {
      setClass(prEl, `pr-badge ${pr.badge.ci}`);
      setText(prEl, `${pr.branch} #${pr.badge.number}`);
    } else {
      setClass(prEl, "pr-badge hidden");
    }

    const conflicts = conflictsForPane(state.selectedKey);
    if (conflicts.length) {
      const first = conflicts[0].path;
      const extra = conflicts.length > 1 ? ` (+${conflicts.length - 1} more)` : "";
      setText(confEl, `Worktree conflict: ${first}${extra} also modified in another active worktree`);
      confEl.classList.remove("hidden");
    } else {
      confEl.classList.add("hidden");
    }

    const showComposer = !state.config.read_only && state.composeOpen;
    el("composer-bar").classList.toggle("hidden", !showComposer);
    el("compose-toggle-btn").classList.toggle("active", showComposer);
    el("qa-bar").classList.toggle("hidden", state.config.read_only || !state.qaOpen);
    el("qa-toggle-btn").classList.toggle("active", !state.config.read_only && state.qaOpen);

    el("terminal-container").classList.toggle("hidden", state.diffOpen);
    el("diff-container").classList.toggle("hidden", !state.diffOpen);
    if (!state.diffOpen) {
      renderTerminalInto(el("terminal-container"), active);
    }
  }

  function renderSearchPopover() {
    const pop = el("search-popover");
    pop.classList.toggle("hidden", !state.searchOpen);
    if (!state.searchOpen) return;

    const q = state.search.trim().toLowerCase();
    const matches = allPanes()
      .filter((p) => {
        if (state.searchTarget !== "all" && p.key.host !== state.searchTarget) return false;
        const st = stateInfo(p.state);
        if (state.searchState === "attention" && !isAttentionPane(p)) return false;
        if (state.searchState === "working" && st.kind !== "working") return false;
        if (state.searchState === "idle" && st.kind !== "idle") return false;
        return matchesQuery(p, q);
      })
      .sort((a, b) => urgencyRank(a) - urgencyRank(b))
      .slice(0, 12);

    reconcileKeyedList(
      el("search-results"),
      matches,
      (p) => paneKeyStr(p.key),
      (_p, k) => {
        const btn = document.createElement("button");
        btn.type = "button";
        btn.className = "search-result-item";
        btn.setAttribute("data-key", k);
        btn.innerHTML =
          '<div class="search-result-top">' +
          '<span class="search-result-title"></span>' +
          '<span class="state-badge"></span>' +
          "</div>" +
          '<div class="search-result-meta"></div>' +
          '<div class="search-result-snippet hidden"></div>';
        return btn;
      },
      (node, p, k) => {
        const st = stateInfo(p.state);
        const when = formatRelativeTime(p.state_since || p.last_seen);
        const snippet = st.detail || stripAnsi(p.raw.captured_ansi || "").trim().split("\n").pop() || "";
        node.setAttribute("data-key", k);
        setText(node.querySelector(".search-result-title"), paneDisplayTitle(p));
        const badge = node.querySelector(".state-badge");
        setClass(badge, `state-badge ${st.kind}`);
        setText(badge, st.label);
        const metaParts = [p.key.host, shortenPath(p.raw.pane_current_path) || p.raw.session_name];
        if (when) metaParts.push(when);
        setText(node.querySelector(".search-result-meta"), metaParts.join(" · "));
        const snipEl = node.querySelector(".search-result-snippet");
        if (snippet) {
          setText(snipEl, snippet.slice(0, 120));
          snipEl.classList.remove("hidden");
        } else {
          snipEl.classList.add("hidden");
        }
      },
      '<div class="empty-state"><div class="empty-state-body">No matching sessions.</div></div>'
    );
  }

  function renderAll() {
    renderAttentionQueue();
    renderTargets();
    renderSessions();
    renderPreviews();
    renderSearchPopover();
  }

  function renderDiff() {
    const data = state.diffData;
    const filesEl = el("diff-files");
    const contentEl = el("diff-content");
    el("diff-scope-btn").textContent =
      state.diffScope === "branch" ? "Scope: Branch vs Base" : "Scope: Working Tree";
    el("diff-layout-btn").textContent =
      state.diffLayout === "split" ? "Layout: Side-by-Side" : "Layout: Unified";

    if (!data) {
      filesEl.innerHTML = "";
      contentEl.innerHTML = '<div class="muted" style="padding:14px;">Loading git diff...</div>';
      return;
    }
    if (!data.is_git_repo) {
      el("diff-branch").textContent = "Not a git repository";
      el("diff-stats").textContent = "";
      filesEl.innerHTML = "";
      contentEl.innerHTML = '<div class="muted" style="padding:14px;">Selected session directory is not a git repository.</div>';
      return;
    }

    el("diff-branch").textContent = data.branch || "HEAD";
    el("diff-stats").textContent = `${data.files.length} file(s)  +${data.total_additions} -${data.total_deletions}`;

    if (!data.files.length) {
      filesEl.innerHTML = "";
      contentEl.innerHTML = '<div class="muted" style="padding:14px;">No changes in selected diff scope.</div>';
      return;
    }

    filesEl.innerHTML = data.files
      .map(
        (f, i) =>
          `<button class="diff-file-btn" type="button" data-file-idx="${i}"><span>${escapeHtml(f.path)}</span><span class="muted">+${f.additions}/-${f.deletions}</span></button>`
      )
      .join("");
    filesEl.querySelectorAll(".diff-file-btn").forEach((btn) => {
      btn.addEventListener("click", () => {
        const target = el(`diff-file-${btn.getAttribute("data-file-idx")}`);
        if (target) target.scrollIntoView({ behavior: "smooth", block: "start" });
      });
    });

    contentEl.innerHTML = data.files
      .map((f, idx) => {
        let html = `<div id="diff-file-${idx}" class="diff-file-header">${escapeHtml(f.path)} (+${f.additions} -${f.deletions})</div>`;
        if (f.is_binary) {
          return html + '<div class="muted" style="padding:8px 12px;">Binary file changed.</div>';
        }
        for (const hunk of f.hunks || []) {
          html += `<div class="diff-hunk-header">${escapeHtml(hunk.header)}</div>`;
          if (state.diffLayout === "split") {
            for (const line of hunk.lines || []) {
              if (line.kind === "deletion") {
                html += `<div class="diff-split-row"><span class="ln">${line.old_line ?? ""}</span><span class="diff-split-cell deletion">${escapeHtml(line.text)}</span><span class="ln"></span><span class="diff-split-cell"></span></div>`;
              } else if (line.kind === "addition") {
                html += `<div class="diff-split-row"><span class="ln"></span><span class="diff-split-cell"></span><span class="ln">${line.new_line ?? ""}</span><span class="diff-split-cell addition">${escapeHtml(line.text)}</span></div>`;
              } else {
                html += `<div class="diff-split-row"><span class="ln">${line.old_line ?? ""}</span><span class="diff-split-cell">${escapeHtml(line.text)}</span><span class="ln">${line.new_line ?? ""}</span><span class="diff-split-cell">${escapeHtml(line.text)}</span></div>`;
              }
            }
          } else {
            for (const line of hunk.lines || []) {
              const prefix = line.kind === "addition" ? "+" : line.kind === "deletion" ? "-" : " ";
              html += `<div class="diff-line ${line.kind}"><span class="ln">${line.old_line ?? ""}</span><span class="ln">${line.new_line ?? ""}</span><span>${prefix}${escapeHtml(line.text)}</span></div>`;
            }
          }
        }
        return html;
      })
      .join("");
  }

  async function loadDiff() {
    const pane = findPane(state.selectedKey);
    if (!pane) return;
    state.diffData = null;
    renderDiff();
    try {
      const host = encodeURIComponent(pane.key.host);
      const pid = encodeURIComponent(pane.key.pane_id);
      state.diffData = await api(`/api/v1/panes/${host}/${pid}/diff?scope=${state.diffScope}`);
      renderDiff();
    } catch (err) {
      setStatus(`Diff error: ${err.message}`);
    }
  }

  function syncWatchedPanes(keyStr) {
    const pane = findPane(keyStr || state.selectedKey);
    if (!pane) return;
    const watch = Array.from(new Set([state.selectedKey, state.pinnedKey].filter(Boolean)));
    const sig = watch.join(",");
    state.lastSyncedWatchSig = sig;
    const host = encodeURIComponent(pane.key.host);
    const pid = encodeURIComponent(pane.key.pane_id);
    const params = new URLSearchParams();
    params.set("client_id", CLIENT_ID);
    if (sig) params.set("watch", sig);
    api(`/api/v1/panes/${host}/${pid}?${params.toString()}`).catch(() => {});
  }

  function syncSelectedPaneBackend(keyStr) {
    const pane = findPane(keyStr);
    if (!pane) return;
    syncWatchedPanes(keyStr);
    if (pane.unacked_done && !state.config.read_only) {
      const host = encodeURIComponent(pane.key.host);
      const pid = encodeURIComponent(pane.key.pane_id);
      api(`/api/v1/panes/${host}/${pid}/ack`, { method: "POST" }).catch(() => {});
    }
    if (state.diffOpen) loadDiff();
  }

  function selectPane(keyStr) {
    if (!keyStr) return;
    state.selectedKey = keyStr;
    renderAll();
    syncSelectedPaneBackend(keyStr);
  }

  function connectEvents() {
    if (state.eventSource) {
      state.eventSource.close();
      state.eventSource = null;
    }
    const watch = Array.from(new Set([state.selectedKey, state.pinnedKey].filter(Boolean)));
    const sig = watch.join(",");
    const initialWatchSig = sig;
    let hasOpenedOnce = false;
    state.lastSyncedWatchSig = sig;
    const params = new URLSearchParams();
    params.set("client_id", CLIENT_ID);
    if (sig) params.set("watch", sig);
    const es = new EventSource(`/api/v1/events?${params.toString()}`);
    state.eventSource = es;

    es.onopen = () => {
      const pill = el("conn-pill");
      setText(pill, "Live");
      setClass(pill, "conn-pill live");
      const curWatch = Array.from(new Set([state.selectedKey, state.pinnedKey].filter(Boolean))).join(",");
      if (
        curWatch &&
        (curWatch !== state.lastSyncedWatchSig || (hasOpenedOnce && curWatch !== initialWatchSig))
      ) {
        syncWatchedPanes();
      }
      hasOpenedOnce = true;
    };

    es.addEventListener("snapshot", (ev) => {
      try {
        state.snapshot = JSON.parse(ev.data);
        renderAll();
      } catch (_) {}
    });

    es.addEventListener("event", (ev) => {
      try {
        const supEv = JSON.parse(ev.data);
        maybeNotify(supEv);
      } catch (_) {}
    });

    es.onerror = () => {
      const pill = el("conn-pill");
      setText(pill, "Reconnecting");
      setClass(pill, "conn-pill offline");
    };
  }

  function maybeNotify(supEv) {
    if (!state.notifyEnabled || typeof Notification === "undefined" || Notification.permission !== "granted") {
      return;
    }
    if (supEv.kind !== "state" || !supEv.type) return;
    const key = supEv.key ? paneKeyStr(supEv.key) : null;
    let title = "";
    let body = supEv.detail || "";
    if (supEv.type === "became_waiting") title = `Session Waiting (${supEv.agent || "agent"})`;
    else if (supEv.type === "became_error") title = `Session Error (${supEv.agent || "agent"})`;
    else if (supEv.type === "became_done") title = `Session Done (${supEv.agent || "agent"})`;
    else return;

    const n = new Notification(title, { body });
    n.onclick = () => {
      window.focus();
      if (key) selectPane(key);
      n.close();
    };
  }

  async function sendQuickKey(k) {
    const pane = findPane(state.selectedKey);
    if (!pane) return;
    try {
      const host = encodeURIComponent(pane.key.host);
      const pid = encodeURIComponent(pane.key.pane_id);
      await api(`/api/v1/panes/${host}/${pid}/keys`, {
        method: "POST",
        body: JSON.stringify({ key: k }),
      });
      setStatus(`Sent key '${k}' to ${paneDisplayTitle(pane)}`);
    } catch (err) {
      setStatus(`Key error: ${err.message}`);
    }
  }

  function renderAttachments() {
    const strip = el("attachment-strip");
    strip.classList.toggle("hidden", state.attachments.length === 0);
    strip.innerHTML = state.attachments
      .map(
        (a, i) =>
          `<span class="attachment-chip">${escapeHtml(a.filename)} <button class="mini-btn" type="button" data-rm="${i}">x</button></span>`
      )
      .join("");
    strip.querySelectorAll("[data-rm]").forEach((btn) => {
      btn.addEventListener("click", () => {
        state.attachments.splice(Number(btn.getAttribute("data-rm")), 1);
        renderAttachments();
      });
    });
  }

  function addImageFiles(fileList) {
    for (const file of Array.from(fileList || [])) {
      if (!file.type.startsWith("image/")) continue;
      if (state.attachments.length >= 8) break;
      const reader = new FileReader();
      reader.onload = () => {
        const result = String(reader.result || "");
        const b64 = result.includes(",") ? result.split(",")[1] : result;
        const ext = (file.name.split(".").pop() || "png").toLowerCase();
        state.attachments.push({
          filename: file.name || `paste-${Date.now()}.png`,
          extension: ext,
          data_base64: b64,
        });
        renderAttachments();
      };
      reader.readAsDataURL(file);
    }
  }

  async function sendPrompt() {
    const pane = findPane(state.selectedKey);
    if (!pane) return;
    const text = el("composer-input").value;
    if (!text.trim() && !state.attachments.length) return;
    try {
      const host = encodeURIComponent(pane.key.host);
      const pid = encodeURIComponent(pane.key.pane_id);
      await api(`/api/v1/panes/${host}/${pid}/prompt`, {
        method: "POST",
        body: JSON.stringify({ text, images: state.attachments }),
      });
      el("composer-input").value = "";
      state.attachments = [];
      renderAttachments();
      setStatus(`Sent prompt to ${paneDisplayTitle(pane)}`);
    } catch (err) {
      setStatus(`Prompt error: ${err.message}`);
    }
  }

  async function openLaunchModal() {
    if (state.config.read_only) return;
    const hostSel = el("launch-host");
    const hosts = (state.snapshot.hosts || []).map((h) => h.name);
    if (!hosts.length) hosts.push("local");
    hostSel.innerHTML = hosts.map((h) => `<option value="${escapeHtml(h)}">${escapeHtml(h)}</option>`).join("");
    if (state.selectedTarget !== "all" && hosts.includes(state.selectedTarget)) {
      hostSel.value = state.selectedTarget;
    }
    el("launch-error").classList.add("hidden");
    el("launch-modal").classList.remove("hidden");
    await inspectLaunchHost();
  }

  async function inspectLaunchHost() {
    const host = el("launch-host").value;
    el("launch-status").textContent = `Inspecting ${host}...`;
    try {
      const info = await api(`/api/v1/launch/hosts/${encodeURIComponent(host)}`);
      const agentSel = el("launch-agent");
      agentSel.innerHTML = (info.installed_agents || [])
        .map(
          (a) =>
            `<option value="${escapeHtml(a.kind)}" data-cmd="${escapeHtml(a.launch_command)}">${escapeHtml(a.display_name)} (${escapeHtml(a.launch_command)})</option>`
        )
        .join("");
      const dl = el("launch-dir-list");
      dl.innerHTML = (info.suggested_dirs || [])
        .map((d) => `<option value="${escapeHtml(d)}"></option>`)
        .join("");
      if (!el("launch-dir").value && info.suggested_dirs && info.suggested_dirs.length) {
        el("launch-dir").value = info.suggested_dirs[0];
      }
      el("launch-status").textContent = `${(info.installed_agents || []).length} installed agent(s) on ${host}.`;
    } catch (err) {
      el("launch-status").textContent = "";
      el("launch-error").textContent = err.message;
      el("launch-error").classList.remove("hidden");
    }
  }

  async function inspectLaunchDir() {
    const host = el("launch-host").value;
    const dir = el("launch-dir").value.trim();
    const agent = el("launch-agent").value;
    if (!dir) return;
    el("launch-status").textContent = `Inspecting ${dir}...`;
    try {
      const res = await api(
        `/api/v1/launch/hosts/${encodeURIComponent(host)}/git?path=${encodeURIComponent(dir)}&agent=${encodeURIComponent(agent)}`
      );
      state.launchDirInfo = res.dir_info;
      state.launchIssues = res.github_issues || [];
      const info = res.dir_info;
      el("launch-dir").value = info.abs_path;
      if (!el("launch-session").value) {
        el("launch-session").value = `${info.project_name}-${agent}`;
      }
      if (info.is_git_repo && info.is_protected_branch) {
        el("launch-git-mode").value = "create_worktree";
      }
      const issuesWrap = el("launch-issues-wrap");
      const issueSel = el("launch-issue-select");
      if (state.launchIssues.length) {
        issueSel.innerHTML =
          '<option value="">-- Optional: select GitHub issue to auto-fill branch --</option>' +
          state.launchIssues
            .map((iss) => `<option value="${iss.number}">#${iss.number} ${escapeHtml(iss.title)}</option>`)
            .join("");
        issuesWrap.classList.remove("hidden");
      } else {
        issuesWrap.classList.add("hidden");
      }
      el("launch-status").textContent = info.is_git_repo
        ? `Git repo on branch '${info.current_branch || "HEAD"}'${info.is_dirty ? " (dirty)" : ""}.`
        : "Directory is not a git repository.";
    } catch (err) {
      el("launch-error").textContent = err.message;
      el("launch-error").classList.remove("hidden");
    }
  }

  async function submitLaunch() {
    const host = el("launch-host").value;
    const agentSel = el("launch-agent");
    const opt = agentSel.selectedOptions[0];
    if (!opt) return;
    const payload = {
      host,
      agent: opt.value,
      launch_command: opt.getAttribute("data-cmd") || opt.value,
      base_dir: el("launch-dir").value.trim(),
      repo_root: state.launchDirInfo ? state.launchDirInfo.repo_root : null,
      repo_parent: state.launchDirInfo ? state.launchDirInfo.repo_parent : null,
      repo_name: state.launchDirInfo ? state.launchDirInfo.repo_name : null,
      git_mode: el("launch-git-mode").value,
      branch: el("launch-branch").value.trim() || null,
      tmux_mode: el("launch-tmux-mode").value,
      session_name: el("launch-session").value.trim() || "agent",
    };
    try {
      const res = await api("/api/v1/launch", { method: "POST", body: JSON.stringify(payload) });
      el("launch-modal").classList.add("hidden");
      setStatus(`Launched ${res.agent} on ${res.host} (${res.session_name}, ${res.pane_id})`);
      state.selectedTarget = res.host;
      selectPane(`${res.host}:${res.pane_id}`);
    } catch (err) {
      el("launch-error").textContent = err.message;
      el("launch-error").classList.remove("hidden");
    }
  }

  function wireControls() {
    // Event delegation on static list containers so clicks survive live SSE updates.
    el("attention-list").addEventListener("click", (e) => {
      const card = e.target.closest(".attention-card");
      if (!card) return;
      const key = card.getAttribute("data-key");
      const pane = findPane(key);
      if (pane && state.selectedTarget !== "all" && state.selectedTarget !== pane.key.host) {
        state.selectedTarget = pane.key.host;
      }
      selectPane(key);
      setMobileDrawerOpen(false);
    });

    el("target-list").addEventListener("click", (e) => {
      const card = e.target.closest(".target-card");
      if (!card) return;
      selectTarget(card.getAttribute("data-target"));
    });

    el("session-list").addEventListener("click", (e) => {
      const launchBtn = e.target.closest('[data-action="launch"]');
      if (launchBtn) {
        openLaunchModal();
        return;
      }
      const item = e.target.closest(".session-item");
      if (!item) return;
      selectPane(item.getAttribute("data-key"));
      setMobileDrawerOpen(false);
    });

    el("terminal-container").addEventListener("click", (e) => {
      if (e.target.closest('[data-action="launch"]')) {
        openLaunchModal();
      }
    });

    el("search-results").addEventListener("click", (e) => {
      const item = e.target.closest(".search-result-item");
      if (!item) return;
      const key = item.getAttribute("data-key");
      const pane = findPane(key);
      if (pane && state.selectedTarget !== "all" && state.selectedTarget !== pane.key.host) {
        state.selectedTarget = pane.key.host;
      }
      state.searchOpen = false;
      el("search-popover").classList.add("hidden");
      selectPane(key);
    });

    el("mobile-nav-btn").addEventListener("click", () => {
      const open = !el("nav-drawer").classList.contains("open");
      setMobileDrawerOpen(open);
    });
    el("mobile-drawer-close").addEventListener("click", () => setMobileDrawerOpen(false));
    el("mobile-backdrop").addEventListener("click", () => setMobileDrawerOpen(false));

    // Search & discovery popover
    const searchInput = el("search-input");
    searchInput.addEventListener("focus", () => {
      state.searchOpen = true;
      renderSearchPopover();
    });
    searchInput.addEventListener("input", (e) => {
      state.search = e.target.value;
      state.searchOpen = true;
      renderSessions();
      renderSearchPopover();
    });
    el("scope-pill").addEventListener("click", () => {
      if (state.selectedTarget !== "all") {
        selectTarget("all");
      } else {
        state.searchOpen = !state.searchOpen;
        renderSearchPopover();
      }
    });
    el("search-target-filter").addEventListener("change", (e) => {
      state.searchTarget = e.target.value;
      renderSearchPopover();
    });
    el("search-state-filter").addEventListener("change", (e) => {
      state.searchState = e.target.value;
      renderSearchPopover();
    });
    document.addEventListener("click", (e) => {
      if (!state.searchOpen) return;
      const cluster = el("search-box").parentElement;
      if (cluster && !cluster.contains(e.target)) {
        state.searchOpen = false;
        el("search-popover").classList.add("hidden");
      }
    });

    // Session filters
    document.querySelectorAll(".session-filters .chip").forEach((btn) => {
      btn.addEventListener("click", () => {
        state.filter = btn.getAttribute("data-filter");
        document.querySelectorAll(".session-filters .chip").forEach((b) =>
          b.classList.toggle("active", b === btn)
        );
        renderSessions();
        renderPreviews();
      });
    });

    el("theme-select").addEventListener("change", (e) => applyTheme(e.target.value, true));

    el("notify-btn").addEventListener("click", async () => {
      if (typeof Notification === "undefined") {
        setStatus("Browser Notifications API unavailable.");
        return;
      }
      if (!state.notifyEnabled) {
        const perm = await Notification.requestPermission();
        state.notifyEnabled = perm === "granted";
      } else {
        state.notifyEnabled = false;
      }
      el("notify-btn").textContent = state.notifyEnabled ? "Notify: On" : "Notify: Off";
    });

    el("copy-path-btn").addEventListener("click", async () => {
      const pane = findPane(state.selectedKey);
      if (!pane || !pane.raw.pane_current_path) return;
      try {
        await navigator.clipboard.writeText(pane.raw.pane_current_path);
        setStatus(`Copied path: ${pane.raw.pane_current_path}`);
      } catch (_) {
        setStatus(pane.raw.pane_current_path);
      }
    });

    el("pin-btn").addEventListener("click", () => {
      if (!state.selectedKey) return;
      state.pinnedKey = state.pinnedKey === state.selectedKey ? null : state.selectedKey;
      renderSessions();
      renderPreviews();
      syncWatchedPanes();
    });

    el("focus-pinned-btn").addEventListener("click", () => {
      if (state.pinnedKey) selectPane(state.pinnedKey);
    });

    el("unpin-btn").addEventListener("click", () => {
      state.pinnedKey = null;
      renderSessions();
      renderPreviews();
      syncWatchedPanes();
    });

    el("diff-btn").addEventListener("click", () => {
      state.diffOpen = !state.diffOpen;
      renderPreviews();
      if (state.diffOpen) loadDiff();
    });
    el("diff-close-btn").addEventListener("click", () => {
      state.diffOpen = false;
      renderPreviews();
    });
    el("diff-scope-btn").addEventListener("click", () => {
      state.diffScope = state.diffScope === "working" ? "branch" : "working";
      loadDiff();
    });
    el("diff-layout-btn").addEventListener("click", () => {
      state.diffLayout = state.diffLayout === "unified" ? "split" : "unified";
      renderDiff();
    });
    el("diff-refresh-btn").addEventListener("click", loadDiff);

    el("colors-btn").addEventListener("click", () => {
      const idx = PREVIEW_COLOR_MODES.indexOf(state.previewColors);
      const next = PREVIEW_COLOR_MODES[(idx + 1) % PREVIEW_COLOR_MODES.length];
      applyPreviewColors(next, true);
      setStatus(`Preview colors: ${PREVIEW_COLOR_LABELS[next]}`);
    });

    el("wrap-btn").addEventListener("click", () => {
      state.wrap = !state.wrap;
      el("wrap-btn").textContent = state.wrap ? "Wrap: On" : "Wrap: Off";
      renderPreviews();
    });

    el("qa-toggle-btn").addEventListener("click", () => {
      state.qaOpen = !state.qaOpen;
      renderPreviews();
    });

    el("compose-toggle-btn").addEventListener("click", () => {
      state.composeOpen = !state.composeOpen;
      renderPreviews();
      if (state.composeOpen) el("composer-input").focus();
    });

    document.querySelectorAll(".qa-key").forEach((btn) => {
      btn.addEventListener("click", () => sendQuickKey(btn.getAttribute("data-key")));
    });

    el("composer-send-btn").addEventListener("click", sendPrompt);
    el("composer-input").addEventListener("keydown", (e) => {
      if ((e.ctrlKey || e.metaKey) && e.key === "Enter") {
        e.preventDefault();
        sendPrompt();
      }
    });
    el("composer-input").addEventListener("paste", (e) => {
      if (e.clipboardData && e.clipboardData.files && e.clipboardData.files.length) {
        addImageFiles(e.clipboardData.files);
      }
    });
    el("image-file-input").addEventListener("change", (e) => {
      addImageFiles(e.target.files);
      e.target.value = "";
    });

    const compBar = el("composer-bar");
    compBar.addEventListener("dragover", (e) => {
      e.preventDefault();
      compBar.classList.add("drag-over");
    });
    compBar.addEventListener("dragleave", () => compBar.classList.remove("drag-over"));
    compBar.addEventListener("drop", (e) => {
      e.preventDefault();
      compBar.classList.remove("drag-over");
      addImageFiles(e.dataTransfer.files);
    });

    el("refresh-btn").addEventListener("click", () => {
      api("/api/v1/refresh", { method: "POST" }).catch(() => {});
    });

    // Rename modal
    el("rename-btn").addEventListener("click", () => {
      const pane = findPane(state.selectedKey);
      if (!pane) return;
      el("rename-input").value = pane.raw.custom_name || "";
      el("rename-modal").classList.remove("hidden");
      el("rename-input").focus();
    });
    el("rename-cancel-btn").addEventListener("click", () => el("rename-modal").classList.add("hidden"));
    el("rename-save-btn").addEventListener("click", async () => {
      const pane = findPane(state.selectedKey);
      if (!pane) return;
      try {
        const host = encodeURIComponent(pane.key.host);
        const pid = encodeURIComponent(pane.key.pane_id);
        await api(`/api/v1/panes/${host}/${pid}/name`, {
          method: "PATCH",
          body: JSON.stringify({ name: el("rename-input").value }),
        });
        el("rename-modal").classList.add("hidden");
        setStatus("Renamed session.");
      } catch (err) {
        setStatus(`Rename failed: ${err.message}`);
      }
    });

    // Launch wizard
    el("launch-btn").addEventListener("click", openLaunchModal);
    el("new-session-btn").addEventListener("click", openLaunchModal);
    el("launch-cancel-btn").addEventListener("click", () => el("launch-modal").classList.add("hidden"));
    el("launch-host").addEventListener("change", inspectLaunchHost);
    el("launch-inspect-dir-btn").addEventListener("click", inspectLaunchDir);
    el("launch-issue-select").addEventListener("change", (e) => {
      const num = Number(e.target.value);
      const iss = state.launchIssues.find((x) => x.number === num);
      if (!iss) return;
      const slug = iss.title.toLowerCase().replace(/[^a-z0-9]+/g, "-").replace(/^-|-$/g, "").slice(0, 36);
      const isBug = (iss.labels || []).some((l) => /bug|fix/i.test(l));
      el("launch-branch").value = `${isBug ? "fix" : "feat"}/issue-${iss.number}-${slug}`;
      if (el("launch-git-mode").value === "use_as_is") {
        el("launch-git-mode").value = "create_worktree";
      }
    });
    el("launch-submit-btn").addEventListener("click", submitLaunch);

    // Auth modal
    el("auth-submit-btn").addEventListener("click", async () => {
      const tok = el("auth-token-input").value.trim();
      try {
        await api("/api/v1/auth", { method: "POST", body: JSON.stringify({ token: tok }) });
        el("auth-modal").classList.add("hidden");
        el("auth-error").classList.add("hidden");
        await bootstrap();
      } catch (err) {
        el("auth-error").textContent = err.message;
        el("auth-error").classList.remove("hidden");
      }
    });

    // Keyboard shortcuts
    window.addEventListener("keydown", (e) => {
      const tag = (e.target && e.target.tagName) || "";
      if (["INPUT", "TEXTAREA", "SELECT"].includes(tag)) {
        if (e.key === "Escape") {
          e.target.blur();
          state.searchOpen = false;
          el("search-popover").classList.add("hidden");
        }
        return;
      }
      if (e.ctrlKey || e.metaKey || e.altKey) return;

      const sessions = visibleSessions();
      const idx = sessions.findIndex((p) => paneKeyStr(p.key) === state.selectedKey);

      if (e.key === "j" && sessions.length) {
        e.preventDefault();
        selectPane(paneKeyStr(sessions[(idx + 1) % sessions.length].key));
      } else if (e.key === "k" && sessions.length) {
        e.preventDefault();
        selectPane(paneKeyStr(sessions[(idx - 1 + sessions.length) % sessions.length].key));
      } else if (e.key === "Tab") {
        const attn = attentionPanes();
        if (attn.length) {
          e.preventDefault();
          const cur = attn.findIndex((p) => paneKeyStr(p.key) === state.selectedKey);
          const next = attn[(cur + 1) % attn.length];
          if (state.selectedTarget !== "all" && state.selectedTarget !== next.key.host) {
            state.selectedTarget = next.key.host;
          }
          selectPane(paneKeyStr(next.key));
        }
      } else if (e.key === "a" && !state.config.read_only) {
        e.preventDefault();
        el("qa-toggle-btn").click();
      } else if (e.key === "i" && !state.config.read_only) {
        e.preventDefault();
        state.composeOpen = true;
        renderPreviews();
        el("composer-input").focus();
      } else if (e.key === "c") {
        e.preventDefault();
        el("colors-btn").click();
      } else if (e.key === "w") {
        e.preventDefault();
        el("wrap-btn").click();
      } else if (e.key === "r") {
        e.preventDefault();
        el("refresh-btn").click();
      } else if (e.key === "D") {
        e.preventDefault();
        el("diff-btn").click();
      } else if (e.key === "S" && state.diffOpen) {
        e.preventDefault();
        el("diff-layout-btn").click();
      } else if (e.key === "N" && !state.config.read_only) {
        e.preventDefault();
        openLaunchModal();
      } else if (e.key === "," && !state.config.read_only) {
        e.preventDefault();
        el("rename-btn").click();
      } else if (e.key === "t") {
        e.preventDefault();
        const themes = state.config.themes || [DEFAULT_WEB_THEME];
        const cur = themes.indexOf(document.documentElement.getAttribute("data-theme"));
        applyTheme(themes[(cur + 1) % themes.length], true);
      } else if (e.key === "p") {
        e.preventDefault();
        el("pin-btn").click();
      } else if (e.key === "/") {
        e.preventDefault();
        el("search-input").focus();
      } else if (e.key === "Escape") {
        state.searchOpen = false;
        el("search-popover").classList.add("hidden");
        el("rename-modal").classList.add("hidden");
        el("launch-modal").classList.add("hidden");
        setMobileDrawerOpen(false);
      }
    });
  }

  async function bootstrap() {
    try {
      const cfg = await api("/api/v1/config");
      state.config = cfg;
      el("version-label").textContent = `atm v${cfg.version}`;
      el("readonly-pill").classList.toggle("hidden", !cfg.read_only);

      const themes = Array.isArray(cfg.themes) && cfg.themes.length
        ? cfg.themes
        : [DEFAULT_WEB_THEME];
      const sel = el("theme-select");
      sel.innerHTML = themes
        .map((t) => `<option value="${escapeHtml(t)}">${escapeHtml(THEME_LABELS[t] || t)}</option>`)
        .join("");

      const savedTheme = localStorage.getItem("atm_theme");
      const defaultTheme = cfg.default_theme || DEFAULT_WEB_THEME;
      const activeTheme = savedTheme && themes.includes(savedTheme) ? savedTheme : defaultTheme;
      applyTheme(activeTheme, Boolean(savedTheme));

      const savedPreviewColors = localStorage.getItem("atm_preview_colors");
      const defaultPreviewColors = PREVIEW_COLOR_MODES.includes(cfg.preview_colors)
        ? cfg.preview_colors
        : "adapt";
      const activePreviewColors =
        savedPreviewColors && PREVIEW_COLOR_MODES.includes(savedPreviewColors)
          ? savedPreviewColors
          : defaultPreviewColors;
      applyPreviewColors(activePreviewColors, Boolean(savedPreviewColors));

      if (cfg.read_only) {
        el("launch-btn").classList.add("hidden");
        el("new-session-btn").classList.add("hidden");
        el("qa-toggle-btn").classList.add("hidden");
        el("compose-toggle-btn").classList.add("hidden");
        el("rename-btn").classList.add("hidden");
        state.composeOpen = false;
      }

      state.snapshot = await api("/api/v1/snapshot");
      renderAll();
      connectEvents();
    } catch (_) {
      // Auth modal is shown automatically on 401.
    }
  }

  wireControls();
  bootstrap();
})();
