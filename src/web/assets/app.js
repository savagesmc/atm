(() => {
  "use strict";

  const state = {
    snapshot: { hosts: [], panes: [], worktree_conflicts: [], pr_statuses: [] },
    config: { themes: ["tokyo-night"], read_only: false, default_theme: "tokyo-night", version: "" },
    selectedKey: null,
    pinnedKey: null,
    filter: "all",
    search: "",
    wrap: true,
    diffOpen: false,
    diffScope: "working",
    diffLayout: "unified",
    diffData: null,
    qaOpen: false,
    composeOpen: false,
    attachments: [],
    notifyEnabled: false,
    eventSource: null,
    launchDirInfo: null,
    launchIssues: [],
  };

  const el = (id) => document.getElementById(id);
  const paneKeyStr = (k) => (k ? `${k.host}:${k.pane_id}` : "");

  function escapeHtml(str) {
    return String(str)
      .replace(/&/g, "&amp;")
      .replace(/</g, "&lt;")
      .replace(/>/g, "&gt;")
      .replace(/"/g, "&quot;");
  }

  // ANSI-to-HTML pipeline supporting 16-color, 256-color, truecolor, and SGR attributes.
  const ANSI_16 = [
    "#1e222a", "#e06c75", "#98c379", "#e5c07b", "#61afef", "#c678dd", "#56b6c2", "#dcdfe4",
    "#5c6370", "#f7768e", "#9ece6a", "#e0af68", "#7aa2f7", "#bb9af7", "#7dcfff", "#ffffff",
  ];

  function ansi256ToHex(n) {
    if (n < 16) return ANSI_16[n] || "#dcdfe4";
    if (n >= 232) {
      const v = 8 + (n - 232) * 10;
      return `rgb(${v},${v},${v})`;
    }
    const idx = n - 16;
    const r = Math.floor(idx / 36);
    const g = Math.floor((idx % 36) / 6);
    const b = idx % 6;
    const steps = [0, 95, 135, 175, 215, 255];
    return `rgb(${steps[r]},${steps[g]},${steps[b]})`;
  }

  function ansiToHtml(raw) {
    if (!raw) return '<span class="muted">(waiting for pane capture...)</span>';
    // Strip OSC and non-SGR CSI sequences safely before SGR rendering.
    const cleaned = raw
      .replace(/\x1b\][^\x07\x1b]*(?:\x07|\x1b\\)/g, "")
      .replace(/\x1b\[[0-9;?]*[A-LN-Za-ln-z]/g, "");

    const re = /\x1b\[([0-9;]*)m/g;
    let last = 0;
    let out = "";
    let fg = null;
    let bg = null;
    let bold = false;
    let dim = false;
    let italic = false;
    let underline = false;

    const emit = (chunk) => {
      if (!chunk) return;
      const styles = [];
      if (fg) styles.push(`color:${fg}`);
      if (bg) styles.push(`background:${bg}`);
      if (bold) styles.push("font-weight:700");
      if (dim) styles.push("opacity:0.7");
      if (italic) styles.push("font-style:italic");
      if (underline) styles.push("text-decoration:underline");
      const safe = escapeHtml(chunk);
      out += styles.length ? `<span style="${styles.join(";")}">${safe}</span>` : safe;
    };

    let m;
    while ((m = re.exec(cleaned)) !== null) {
      emit(cleaned.slice(last, m.index));
      last = re.lastIndex;
      const codes = m[1] === "" ? [0] : m[1].split(";").map((x) => parseInt(x, 10) || 0);
      for (let i = 0; i < codes.length; i++) {
        const c = codes[i];
        if (c === 0) {
          fg = bg = null;
          bold = dim = italic = underline = false;
        } else if (c === 1) bold = true;
        else if (c === 2) dim = true;
        else if (c === 3) italic = true;
        else if (c === 4) underline = true;
        else if (c === 22) { bold = false; dim = false; }
        else if (c === 23) italic = false;
        else if (c === 24) underline = false;
        else if (c >= 30 && c <= 37) fg = ANSI_16[c - 30];
        else if (c === 39) fg = null;
        else if (c >= 40 && c <= 47) bg = ANSI_16[c - 40];
        else if (c === 49) bg = null;
        else if (c >= 90 && c <= 97) fg = ANSI_16[c - 90 + 8];
        else if (c >= 100 && c <= 107) bg = ANSI_16[c - 100 + 8];
        else if (c === 38 && codes[i + 1] === 5 && i + 2 < codes.length) {
          fg = ansi256ToHex(codes[i + 2]);
          i += 2;
        } else if (c === 48 && codes[i + 1] === 5 && i + 2 < codes.length) {
          bg = ansi256ToHex(codes[i + 2]);
          i += 2;
        } else if (c === 38 && codes[i + 1] === 2 && i + 4 < codes.length) {
          fg = `rgb(${codes[i + 2]},${codes[i + 3]},${codes[i + 4]})`;
          i += 4;
        } else if (c === 48 && codes[i + 1] === 2 && i + 4 < codes.length) {
          bg = `rgb(${codes[i + 2]},${codes[i + 3]},${codes[i + 4]})`;
          i += 4;
        }
      }
    }
    emit(cleaned.slice(last));
    return out;
  }

  function stateInfo(agentState) {
    if (!agentState) return { kind: "idle", label: "IDLE", detail: "" };
    if (typeof agentState === "string") {
      return { kind: agentState.toLowerCase(), label: agentState.toUpperCase(), detail: "" };
    }
    const kind = (agentState.state || "idle").toLowerCase();
    const labelMap = { waiting: "WAIT", error: "ERR", done: "DONE", working: "WORK", idle: "IDLE" };
    return {
      kind,
      label: labelMap[kind] || kind.toUpperCase(),
      detail: agentState.detail || "",
    };
  }

  function setStatus(msg) {
    el("status-message").textContent = msg;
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

  function applyTheme(name) {
    document.documentElement.setAttribute("data-theme", name);
    localStorage.setItem("atm_theme", name);
    const sel = el("theme-select");
    if (sel && sel.value !== name) sel.value = name;
  }

  function visiblePanes() {
    const q = state.search.trim().toLowerCase();
    return (state.snapshot.panes || []).filter((p) => {
      const st = stateInfo(p.state);
      if (state.filter === "attention" && !["waiting", "error", "done"].includes(st.kind)) {
        return false;
      }
      if (!q) return true;
      const hay = [
        p.key.host,
        p.key.pane_id,
        p.agent,
        p.raw.session_name,
        p.raw.custom_name || "",
        p.raw.pane_current_path,
        p.raw.pane_title,
        st.detail,
      ].join(" ").toLowerCase();
      return hay.includes(q);
    });
  }

  function findPane(keyStr) {
    return (state.snapshot.panes || []).find((p) => paneKeyStr(p.key) === keyStr) || null;
  }

  function prForPane(keyStr) {
    return (state.snapshot.pr_statuses || []).find((s) => paneKeyStr(s.pane) === keyStr) || null;
  }

  function conflictsForPane(keyStr) {
    return (state.snapshot.worktree_conflicts || []).filter((c) =>
      (c.panes || []).some((pk) => paneKeyStr(pk) === keyStr)
    );
  }

  function renderHosts() {
    const wrap = el("host-pills");
    wrap.innerHTML = (state.snapshot.hosts || [])
      .map((h) => {
        const ok = h.health && h.health.status === "connected";
        const cls = ok ? "ok" : h.health && h.health.status === "offline" ? "err" : "";
        return `<span class="host-pill ${cls}">${escapeHtml(h.name)} (${h.agent_count})</span>`;
      })
      .join("");
  }

  function renderRoster() {
    const panes = visiblePanes();
    el("roster-title").textContent = `AGENTS (${panes.length})`;
    if (!state.selectedKey || !findPane(state.selectedKey)) {
      state.selectedKey = panes.length ? paneKeyStr(panes[0].key) : null;
    }
    if (state.pinnedKey && !findPane(state.pinnedKey)) {
      state.pinnedKey = null;
    }

    const list = el("roster-list");
    if (!panes.length) {
      list.innerHTML = '<div class="muted" style="padding:14px;">No active agent panes.</div>';
      return;
    }

    list.innerHTML = panes
      .map((p) => {
        const k = paneKeyStr(p.key);
        const st = stateInfo(p.state);
        const title = p.raw.custom_name || p.raw.pane_title || p.raw.session_name;
        const pr = prForPane(k);
        const conflicts = conflictsForPane(k);
        const isSel = k === state.selectedKey;
        const isPin = k === state.pinnedKey;
        const prHtml = pr
          ? `<span class="pr-badge ${pr.badge.ci}">#${pr.badge.number}</span>`
          : "";
        const confHtml = conflicts.length
          ? `<span class="conflict-pill">!${conflicts.length} conflict</span>`
          : "";
        const pinHtml = isPin ? '<span class="pin-badge">PIN</span>' : "";
        return `
          <div class="roster-item ${isSel ? "selected" : ""}" data-key="${escapeHtml(k)}">
            <div class="roster-row-top">
              <span class="state-badge ${st.kind}">${st.label}</span>
              <span class="roster-title">${escapeHtml(title)}</span>
            </div>
            <div class="roster-row-meta">
              ${pinHtml}${confHtml}${prHtml}
              <span>${escapeHtml(p.agent)}</span>
              <span>${escapeHtml(p.key.host)}/${escapeHtml(p.raw.session_name)}:${p.raw.window_index}.${p.raw.pane_index}</span>
            </div>
          </div>`;
      })
      .join("");

    list.querySelectorAll(".roster-item").forEach((node) => {
      node.addEventListener("click", () => {
        selectPane(node.getAttribute("data-key"));
        el("roster-panel").classList.remove("open");
      });
    });
  }

  function renderTerminalInto(container, pane) {
    const atBottom =
      container.scrollHeight - container.scrollTop - container.clientHeight < 48;
    container.classList.toggle("nowrap", !state.wrap);
    container.innerHTML = ansiToHtml(pane ? pane.raw.captured_ansi : "");
    if (atBottom) {
      container.scrollTop = container.scrollHeight;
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
      el("pinned-title").textContent = `${pinned.key.host} | ${pinned.raw.session_name}:${pinned.raw.window_index}.${pinned.raw.pane_index} | ${pinned.agent}`;
      renderTerminalInto(el("pinned-terminal"), pinned);
    }

    const badge = el("active-state-badge");
    const prEl = el("active-pr-badge");
    const tokEl = el("active-tokens");
    const confEl = el("conflict-banner");

    if (!active) {
      badge.className = "state-badge idle";
      badge.textContent = "IDLE";
      el("active-title").textContent = "Select an agent pane";
      prEl.classList.add("hidden");
      tokEl.classList.add("hidden");
      confEl.classList.add("hidden");
      el("terminal-container").innerHTML =
        '<span class="muted">No active agent pane selected. Press N to launch a new agent.</span>';
      return;
    }

    const st = stateInfo(active.state);
    badge.className = `state-badge ${st.kind}`;
    badge.textContent = st.label;

    const namePart = active.raw.custom_name ? `${active.raw.custom_name} | ` : "";
    el("active-title").textContent = `${active.key.host} | ${namePart}${active.raw.session_name}:${active.raw.window_index}.${active.raw.pane_index} | ${active.agent} | ${active.raw.pane_current_path}`;

    const pr = prForPane(state.selectedKey);
    if (pr) {
      prEl.className = `pr-badge ${pr.badge.ci}`;
      prEl.textContent = `${pr.branch} #${pr.badge.number}`;
    } else {
      prEl.className = "pr-badge hidden";
    }

    if (active.tokens && active.tokens.context_percent != null) {
      tokEl.textContent = `ctx ${active.tokens.context_percent}%`;
      tokEl.classList.remove("hidden");
    } else {
      tokEl.classList.add("hidden");
    }

    const conflicts = conflictsForPane(state.selectedKey);
    if (conflicts.length) {
      const first = conflicts[0].path;
      const extra = conflicts.length > 1 ? ` (+${conflicts.length - 1} more)` : "";
      confEl.textContent = `! Worktree conflict: ${first}${extra} also modified in another active worktree`;
      confEl.classList.remove("hidden");
    } else {
      confEl.classList.add("hidden");
    }

    el("terminal-container").classList.toggle("hidden", state.diffOpen);
    el("diff-container").classList.toggle("hidden", !state.diffOpen);
    if (!state.diffOpen) {
      renderTerminalInto(el("terminal-container"), active);
    }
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
      contentEl.innerHTML = '<div class="muted" style="padding:14px;">Selected pane directory is not a git repository.</div>';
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
          `<button class="diff-file-btn" data-file-idx="${i}"><span>${escapeHtml(f.path)}</span><span class="muted">+${f.additions}/-${f.deletions}</span></button>`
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

  function selectPane(keyStr) {
    if (!keyStr) return;
    state.selectedKey = keyStr;
    renderRoster();
    renderPreviews();
    const pane = findPane(keyStr);
    if (pane) {
      const host = encodeURIComponent(pane.key.host);
      const pid = encodeURIComponent(pane.key.pane_id);
      api(`/api/v1/panes/${host}/${pid}`).catch(() => {});
      if (pane.unacked_done && !state.config.read_only) {
        api(`/api/v1/panes/${host}/${pid}/ack`, { method: "POST" }).catch(() => {});
      }
    }
    if (state.diffOpen) loadDiff();
    reconnectEvents();
  }

  function reconnectEvents() {
    if (state.eventSource) {
      state.eventSource.close();
      state.eventSource = null;
    }
    const watch = [state.selectedKey, state.pinnedKey].filter(Boolean);
    const qs = watch.length ? `?watch=${encodeURIComponent(watch.join(","))}` : "";
    const es = new EventSource(`/api/v1/events${qs}`);
    state.eventSource = es;

    es.onopen = () => {
      const pill = el("conn-pill");
      pill.textContent = "LIVE";
      pill.className = "conn-pill live";
    };

    es.addEventListener("snapshot", (ev) => {
      try {
        state.snapshot = JSON.parse(ev.data);
        renderHosts();
        renderRoster();
        renderPreviews();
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
      pill.textContent = "RECONNECTING";
      pill.className = "conn-pill offline";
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
    if (supEv.type === "became_waiting") title = `Agent Waiting (${supEv.agent || "agent"})`;
    else if (supEv.type === "became_error") title = `Agent Error (${supEv.agent || "agent"})`;
    else if (supEv.type === "became_done") title = `Agent Done (${supEv.agent || "agent"})`;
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
      setStatus(`Sent key '${k}' to ${pane.agent} (${pane.key.pane_id})`);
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
          `<span class="attachment-chip">${escapeHtml(a.filename)} <button class="mini-btn" data-rm="${i}">x</button></span>`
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
      setStatus(`Sent prompt to ${pane.agent} (${pane.key.pane_id})`);
    } catch (err) {
      setStatus(`Prompt error: ${err.message}`);
    }
  }

  async function openLaunchModal() {
    const hostSel = el("launch-host");
    const hosts = (state.snapshot.hosts || []).map((h) => h.name);
    if (!hosts.length) hosts.push("local");
    hostSel.innerHTML = hosts.map((h) => `<option value="${escapeHtml(h)}">${escapeHtml(h)}</option>`).join("");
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
      selectPane(`${res.host}:${res.pane_id}`);
    } catch (err) {
      el("launch-error").textContent = err.message;
      el("launch-error").classList.remove("hidden");
    }
  }

  function wireControls() {
    el("mobile-roster-btn").addEventListener("click", () => {
      el("roster-panel").classList.toggle("open");
    });

    el("search-input").addEventListener("input", (e) => {
      state.search = e.target.value;
      renderRoster();
    });

    document.querySelectorAll(".roster-filters .chip").forEach((btn) => {
      btn.addEventListener("click", () => {
        state.filter = btn.getAttribute("data-filter");
        document.querySelectorAll(".roster-filters .chip").forEach((b) =>
          b.classList.toggle("active", b === btn)
        );
        renderRoster();
      });
    });

    el("theme-select").addEventListener("change", (e) => applyTheme(e.target.value));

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

    el("pin-btn").addEventListener("click", () => {
      if (!state.selectedKey) return;
      state.pinnedKey = state.pinnedKey === state.selectedKey ? null : state.selectedKey;
      renderRoster();
      renderPreviews();
      reconnectEvents();
    });

    el("unpin-btn").addEventListener("click", () => {
      state.pinnedKey = null;
      renderRoster();
      renderPreviews();
      reconnectEvents();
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

    el("wrap-btn").addEventListener("click", () => {
      state.wrap = !state.wrap;
      el("wrap-btn").textContent = state.wrap ? "Wrap: On" : "Wrap: Off";
      renderPreviews();
    });

    el("qa-toggle-btn").addEventListener("click", () => {
      state.qaOpen = !state.qaOpen;
      el("qa-bar").classList.toggle("hidden", !state.qaOpen);
    });

    el("compose-toggle-btn").addEventListener("click", () => {
      state.composeOpen = !state.composeOpen;
      el("composer-bar").classList.toggle("hidden", !state.composeOpen);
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
        setStatus("Renamed pane.");
      } catch (err) {
        setStatus(`Rename failed: ${err.message}`);
      }
    });

    // Launch wizard
    el("launch-btn").addEventListener("click", openLaunchModal);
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

    // TUI-parity keyboard shortcuts
    window.addEventListener("keydown", (e) => {
      const tag = (e.target && e.target.tagName) || "";
      if (["INPUT", "TEXTAREA", "SELECT"].includes(tag)) {
        if (e.key === "Escape") e.target.blur();
        return;
      }
      if (e.ctrlKey || e.metaKey || e.altKey) return;

      const panes = visiblePanes();
      const idx = panes.findIndex((p) => paneKeyStr(p.key) === state.selectedKey);

      if (e.key === "j" && panes.length) {
        e.preventDefault();
        selectPane(paneKeyStr(panes[(idx + 1) % panes.length].key));
      } else if (e.key === "k" && panes.length) {
        e.preventDefault();
        selectPane(paneKeyStr(panes[(idx - 1 + panes.length) % panes.length].key));
      } else if (e.key === "Tab" && panes.length) {
        e.preventDefault();
        const attn = panes.filter((p) => ["waiting", "error", "done"].includes(stateInfo(p.state).kind));
        if (attn.length) {
          const cur = attn.findIndex((p) => paneKeyStr(p.key) === state.selectedKey);
          selectPane(paneKeyStr(attn[(cur + 1) % attn.length].key));
        }
      } else if (e.key === "a") {
        e.preventDefault();
        el("qa-toggle-btn").click();
      } else if (e.key === "i") {
        e.preventDefault();
        el("compose-toggle-btn").click();
      } else if (e.key === "D") {
        e.preventDefault();
        el("diff-btn").click();
      } else if (e.key === "S" && state.diffOpen) {
        e.preventDefault();
        el("diff-layout-btn").click();
      } else if (e.key === "N") {
        e.preventDefault();
        openLaunchModal();
      } else if (e.key === ",") {
        e.preventDefault();
        el("rename-btn").click();
      } else if (e.key === "t") {
        e.preventDefault();
        const themes = state.config.themes || ["tokyo-night"];
        const cur = themes.indexOf(document.documentElement.getAttribute("data-theme"));
        applyTheme(themes[(cur + 1) % themes.length]);
      } else if (e.key === "p") {
        e.preventDefault();
        el("pin-btn").click();
      } else if (e.key === "/") {
        e.preventDefault();
        el("search-input").focus();
      } else if (e.key === "Escape") {
        el("rename-modal").classList.add("hidden");
        el("launch-modal").classList.add("hidden");
      }
    });
  }

  async function bootstrap() {
    try {
      const cfg = await api("/api/v1/config");
      state.config = cfg;
      el("version-label").textContent = `atm v${cfg.version}`;
      el("readonly-pill").classList.toggle("hidden", !cfg.read_only);
      const sel = el("theme-select");
      sel.innerHTML = (cfg.themes || [])
        .map((t) => `<option value="${escapeHtml(t)}">${escapeHtml(t)}</option>`)
        .join("");
      const savedTheme = localStorage.getItem("atm_theme") || cfg.default_theme || "tokyo-night";
      applyTheme(savedTheme);

      if (cfg.read_only) {
        el("launch-btn").classList.add("hidden");
        el("qa-toggle-btn").classList.add("hidden");
        el("compose-toggle-btn").classList.add("hidden");
        el("rename-btn").classList.add("hidden");
      }

      state.snapshot = await api("/api/v1/snapshot");
      renderHosts();
      renderRoster();
      renderPreviews();
      reconnectEvents();
    } catch (_) {
      // Auth modal is shown automatically on 401.
    }
  }

  wireControls();
  bootstrap();
})();
