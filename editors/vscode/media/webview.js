(function () {
  "use strict";

  const vscode = acquireVsCodeApi();
  const app = document.getElementById("app");
  /** The last whole state (screen, strings, data). */
  let state = null;
  /** What changes with the jobs alone: notices, the jobs band, the cells running jobs change. */
  let live = { error: undefined, notice: undefined, loading: false, jobs: [], overlay: {} };
  let showOrphans = false;
  let selected = new Set();
  let focused = 0;
  let anchor = null;
  let detailKey = null;
  const checkResults = new Map();
  /** Rows with an operation sent and not yet answered (a switch shows "Switching…" on its row). */
  const pending = new Map();
  const filters = { targetOnly: false, showHidden: false };
  // The management screen's elements, kept so that a selection or a jobs poll changes only them.
  let view = null;
  // The list screen's notice area and reading indicator.
  let listView = null;

  const post = (type, value = {}) => vscode.postMessage({ type, ...value });
  const label = (key) => state?.strings?.[key] ?? key;
  const number = (value) => Number(value).toLocaleString("en-US");
  const NUMERIC_COLUMNS = new Set([7, 8, 10, 11]);
  const TIME_COLUMNS = new Set([5, 6, 9]);
  const FIXED_COLUMNS = 4;

  function node(tag, className, text) {
    const element = document.createElement(tag);
    if (className) element.className = className;
    if (text !== undefined) element.textContent = String(text);
    return element;
  }

  function button(text, action, className = "") {
    const element = node("button", className, text);
    element.type = "button";
    if (action) element.addEventListener("click", action);
    return element;
  }

  function copyButton(path) {
    const element = button(path, () => post("copyPath", { path }), "link-button");
    element.title = label("copyPath");
    return element;
  }

  function workspaceError(error, workspace) {
    if (!error) return null;
    const area = node("div", "workspace-error");
    area.setAttribute("role", "alert");
    area.append(node("span", "", `.code-workspace が読めません: ${number(error.line)} 行 ${number(error.column)} 列 — ${error.text || error.message}`));
    area.append(button(`[${label("openFile")}]`, () => post("openPath", {
      path: workspace.file,
      line: error.line,
      column: error.column
    }), "link-button"));
    return area;
  }

  function toolbar(title, actions) {
    const element = node("header", "toolbar");
    element.append(title);
    const controls = node("div", "toolbar-actions");
    actions.forEach((action) => controls.append(action));
    element.append(controls);
    return element;
  }

  // --- Notices (status reading, previous results, errors): their own area, updated in place ---

  function renderNotices(area) {
    area.replaceChildren();
    if (live.notice) {
      const notice = node("div", "notice previous", live.notice);
      notice.setAttribute("role", "status");
      area.append(notice);
    }
    if (live.error) {
      const error = node("div", "notice error", live.error);
      error.setAttribute("role", "alert");
      area.append(error);
    }
  }

  function renderLoading(element) {
    element.textContent = live.loading ? label("loading") : "";
  }

  function noticeArea() {
    const area = node("div", "notices");
    renderNotices(area);
    return area;
  }

  function loadingIndicator() {
    const element = node("span", "loading-indicator");
    element.setAttribute("role", "status");
    renderLoading(element);
    return element;
  }

  /** Keeps a scroller's position and the focused row across a whole redraw. */
  function keepPlace(selector, draw) {
    const scroller = app.querySelector(selector);
    const top = scroller?.scrollTop ?? 0;
    const left = scroller?.scrollLeft ?? 0;
    const focusedKey = document.activeElement?.closest?.("tr[data-key]")?.dataset.key;
    draw();
    const next = app.querySelector(selector);
    if (next) {
      next.scrollTop = top;
      next.scrollLeft = left;
    }
    if (focusedKey) view?.rowByKey.get(focusedKey)?.focus({ preventScroll: true });
  }

  // --- The workspace list ---

  function renderList() {
    view = null;
    const data = state.data ?? {};
    const rows = data.workspaceRows ?? [];
    const fragment = document.createDocumentFragment();
    const loading = loadingIndicator();
    fragment.append(toolbar(node("h1", "", label("workspaces")), [
      loading,
      button(`＋ ${label("register")}`, () => post("register")),
      button(label("refresh"), () => post("refresh"), "secondary")
    ]));
    const notices = noticeArea();
    fragment.append(notices);
    const scroller = node("div", "screen-scroll");
    const table = node("table", "workspace-table");
    const heading = node("tr");
    ["", label("name"), label("file"), label("repositories"), label("patterns"), label("hidden"), label("complete"), label("lastChecked")]
      .forEach((value) => heading.append(node("th", "", value)));
    heading.append(node("th", "", ""));
    const thead = node("thead");
    thead.append(heading);
    table.append(thead);
    const body = node("tbody");
    rows.forEach((workspace, index) => {
      const row = node("tr", workspace.current ? "current-workspace selected" : "");
      row.tabIndex = 0;
      row.dataset.index = String(index);
      row.append(node("td", "workspace-marker", workspace.current ? "▶" : ""));
      const name = node("td");
      name.append(button(workspace.name, () => post("openWorkspace", { file: workspace.file }), "link-button"));
      const file = node("td", "path-cell");
      file.append(copyButton(workspace.file));
      if (workspace.notes?.length) {
        file.append(node("div", "workspace-notes", workspace.notes.join("・")));
      }
      const error = workspaceError(workspace.error, workspace);
      if (error) file.append(error);
      const actions = node("td", "workspace-actions");
      actions.append(
        button(label("repair"), () => post("repairWorkspace", { file: workspace.file }), "secondary"),
        button(label("prepare"), () => post("prepareWorkspace", { file: workspace.file })),
        button(label("reloadWorkspace"), () => post("reloadWorkspace", { file: workspace.file }), "secondary"),
        button(label("removeWorkspace"), () => post("removeWorkspace", { file: workspace.file }), "danger")
      );
      row.append(
        name,
        file,
        node("td", "number", number(workspace.repositoryCount)),
        node("td", "number", `${number(workspace.targetPatterns)}/${number(workspace.allPatterns)}`),
        node("td", "number", number(workspace.hiddenCount)),
        node("td", workspace.gapCount > 0 ? "mark-bad" : "", workspace.gapCount > 0 ? `✕ 漏れ ${number(workspace.gapCount)}` : "-"),
        node("td", "time", workspace.lastChecked),
        actions
      );
      body.append(row);
    });
    body.addEventListener("click", (event) => {
      const row = event.target.closest("tr[data-index]");
      if (!row || event.target.closest("button")) return;
      focused = Number(row.dataset.index);
      post("openWorkspace", { file: rows[focused].file });
    });
    body.addEventListener("focusin", (event) => {
      const row = event.target.closest("tr[data-index]");
      if (!row) return;
      body.querySelectorAll("tr.selected").forEach((item) => item.classList.remove("selected"));
      row.classList.add("selected");
      focused = Number(row.dataset.index);
    });
    body.addEventListener("keydown", (event) => {
      const row = event.target.closest("tr[data-index]");
      if (!row) return;
      const index = Number(row.dataset.index);
      if (event.key === "ArrowDown" || event.key === "ArrowUp") {
        event.preventDefault();
        focused = Math.max(0, Math.min(rows.length - 1, index + (event.key === "ArrowDown" ? 1 : -1)));
        body.querySelector(`[data-index="${focused}"]`)?.focus();
      } else if (event.key === "Enter" && !event.target.closest("button")) {
        event.preventDefault();
        post("openWorkspace", { file: rows[index].file });
      }
    });
    table.append(body);
    scroller.append(table);
    if (data.orphans?.length > 0) {
      const summary = node("section", "orphan-summary");
      summary.append(node("strong", "", `${label("orphans")} ${number(data.orphans.length)}（${data.orphanTotal}）`));
      summary.append(button(`[${label("view")}]`, () => {
        showOrphans = !showOrphans;
        keepPlace(".screen-scroll", renderList);
      }, "secondary"));
      scroller.append(summary);
      if (showOrphans) scroller.append(renderOrphanList(data.orphans));
    }
    fragment.append(scroller);
    app.replaceChildren(fragment);
    listView = { notices, loading };
  }

  function renderOrphanList(orphans) {
    const section = node("section", "orphans-panel");
    const table = node("table", "orphan-table");
    const heading = node("tr");
    ["ID", label("sourcePath"), label("size"), label("reason"), ""].forEach((value) => heading.append(node("th", "", value)));
    const thead = node("thead");
    thead.append(heading);
    table.append(thead);
    const body = node("tbody");
    orphans.forEach((orphan) => {
      const row = node("tr");
      const path = node("td", "path-cell");
      path.append(orphan.path ? copyButton(orphan.path) : node("span", "muted", "-"));
      const action = node("td");
      action.append(button(label("delete"), () => post("deleteOrphan", { id: orphan.id, size: orphan.size }), "danger"));
      row.append(node("td", "code", orphan.id), path, node("td", "number", orphan.sizeText), node("td", "", orphan.reason), action);
      body.append(row);
    });
    table.append(body);
    section.append(table);
    return section;
  }

  // --- The management screen ---

  function renderManagement() {
    const model = state.data?.model;
    const fragment = document.createDocumentFragment();
    const loading = loadingIndicator();
    if (!model) {
      view = null;
      fragment.append(toolbar(node("h1", "", label("workspaces")), [loading, button(label("refresh"), () => post("refresh"))]));
      const notices = noticeArea();
      fragment.append(notices);
      app.replaceChildren(fragment);
      listView = { notices, loading };
      return;
    }
    listView = null;
    const rows = model.rows;
    const rowIndex = new Map(rows.map((row, index) => [row.key, index]));
    if (focused >= rows.length) focused = Math.max(0, rows.length - 1);
    const breadcrumb = button(label("workspaces"), () => post("back"), "link-button");
    const actions = node("div", "toolbar-actions");
    const buttons = {
      switch: button(label("switch"), () => operate("switch"), "secondary"),
      build: button(label("build"), () => operate("build"), "secondary"),
      db: button(label("makeDatabase"), () => operate("db"), "secondary"),
      index: button(label("makeIndex"), () => operate("index"), "secondary"),
      rebuildIndex: button(label("rebuildIndex"), () => operate("rebuildIndex"), "secondary"),
      mirror: button(label("mirrorNow"), () => operate("mirror"), "secondary")
    };
    actions.append(
      loading, breadcrumb, node("span", "", "＞"), buttons.switch, buttons.build, buttons.db, buttons.index, buttons.rebuildIndex, buttons.mirror,
      button(label("refresh"), () => post("refresh"), "secondary")
    );
    const titlebar = node("header", "toolbar");
    titlebar.append(node("h1", "", model.workspace.name), actions);
    fragment.append(titlebar);
    const notices = noticeArea();
    fragment.append(notices);
    const workspaceErrorNotice = workspaceError(model.workspace.error, model.workspace);
    if (workspaceErrorNotice) fragment.append(workspaceErrorNotice);
    if (model.workspace.notes?.length) {
      fragment.append(node("div", "workspace-notes notice", model.workspace.notes.join("・")));
    }
    const filterBar = node("div", "filter-bar");
    const gapSummary = model.gapCount > 0 ? `漏れ ${number(model.gapCount)}・` : "";
    filterBar.append(node("span", "summary", `${gapSummary}${label("target")} ${number(model.targetCount)}/${number(model.patternCount)}・${label("hidden")} ${number(model.hiddenCount)}`));
    addFilter(filterBar, "targetOnly", label("targetOnly"));
    addFilter(filterBar, "showHidden", label("showHidden"));
    fragment.append(filterBar);
    view = { model, rows, rowIndex, rowByKey: new Map(), headingByRepo: new Map(), buttons, notices, loading, overlay: {} };
    const table = renderTable(model);
    fragment.append(table);
    view.jobsBand = node("section", "jobs-band");
    fragment.append(view.jobsBand);
    app.replaceChildren(fragment);
    applyLive();
    updateSelection();
  }

  function addFilter(container, key, text) {
    const wrapper = node("label", "filter-option");
    const checkbox = node("input");
    checkbox.type = "checkbox";
    checkbox.checked = filters[key];
    checkbox.addEventListener("change", () => {
      filters[key] = checkbox.checked;
      post("filters", { filters: { ...filters } });
    });
    wrapper.append(checkbox, node("span", "", text));
    container.append(wrapper);
  }

  function renderRepoHeading(heading) {
    const line = node("div", `repo-heading repo-${heading.kind}`);
    line.append(node("span", "", heading.text));
    if (heading.moved) line.append(node("span", "badge warning", `${label("moved")}: ${heading.path}`));
    if (heading.skippedUnits.length) {
      const skipped = node("span", "badge", `${label("skippedUnits")} ${number(heading.skippedUnits.length)}`);
      skipped.title = heading.skippedUnits.map((unit) => `${unit.path}: ${unit.reason}`).join("\n");
      line.append(skipped);
    }
    return line;
  }

  const COLUMN_KEYS = ["repository", "buildUnit", "configuration", "platform", "target", "build", "database", "coverage", "analysedFiles", "index", "matchRate", "drift", "mirror", "clangdDatabase", "complete"];
  const HELP_KEYS = ["repositoryHelp", "", "", "", "targetHelp", "buildHelp", "databaseHelp", "coverageHelp", "analysedFilesHelp", "indexHelp", "matchRateHelp", "driftHelp", "mirrorHelp", "clangdDatabaseHelp", "completeHelp"];

  function renderTable(model) {
    const scroller = node("div", "table-scroll");
    const table = node("table", "repository-table");
    table.tabIndex = -1;
    const headerRow = node("tr");
    COLUMN_KEYS.forEach((key, index) => {
      const th = node("th", index < FIXED_COLUMNS ? `fixed-column fixed-${index}` : "", label(key));
      th.title = (HELP_KEYS[index] && label(HELP_KEYS[index])) || label(key);
      if (NUMERIC_COLUMNS.has(index)) th.classList.add("numeric");
      if (TIME_COLUMNS.has(index)) th.classList.add("time");
      if (index === FIXED_COLUMNS - 1) th.append(node("span", "more-columns", "›"));
      headerRow.append(th);
    });
    const thead = node("thead");
    thead.append(headerRow);
    table.append(thead);
    const body = node("tbody");
    const rowsByRepo = new Map();
    for (const row of model.rows) {
      const list = rowsByRepo.get(row.repoId);
      if (list) list.push(row);
      else rowsByRepo.set(row.repoId, [row]);
    }
    model.headings.forEach((heading) => {
      const headingRow = node("tr", "repo-heading-row");
      headingRow.dataset.repo = heading.repoId;
      const headingCell = node("td");
      headingCell.colSpan = COLUMN_KEYS.length;
      headingCell.append(renderRepoHeading(heading));
      headingRow.append(headingCell);
      body.append(headingRow);
      view.headingByRepo.set(heading.repoId, headingRow);
      for (const rowModel of rowsByRepo.get(heading.repoId) ?? []) appendPatternRow(body, rowModel);
    });
    body.addEventListener("click", tableClick);
    body.addEventListener("contextmenu", tableContextMenu);
    table.addEventListener("keydown", tableKeydown);
    table.append(body);
    scroller.append(table);
    view.scroller = scroller;
    view.thead = thead;
    view.body = body;
    return scroller;
  }

  function appendPatternRow(body, rowModel) {
    const index = view.rowIndex.get(rowModel.key);
    const row = node("tr");
    row.dataset.key = rowModel.key;
    row.dataset.index = String(index);
    row.tabIndex = index === focused ? 0 : -1;
    if (rowModel.active) row.classList.add("active-row");
    rowModel.cells.forEach((cell, cellIndex) => {
      const td = node("td");
      fillCell(td, rowModel, cellIndex, cell);
      row.append(td);
    });
    view.rowByKey.set(rowModel.key, row);
    body.append(row);
    if (detailKey === rowModel.key) body.append(detailRow(rowModel));
  }

  /** Draws one cell; a cell already showing the same thing is left alone. */
  function fillCell(td, rowModel, cellIndex, cell) {
    const signature = JSON.stringify(cell);
    if (td.dataset.signature === signature) return;
    // A running job's cell changes every second: only the text inside its fixed-size, contained box
    // changes, so the browser does not lay the whole table out again (77 ms → about 1 ms at 1,200 rows).
    const jobLink = cell.jobId ? td.querySelector(":scope > .job-link") : null;
    if (jobLink && td.classList.contains(`mark-${cell.mark}`)) {
      td.dataset.signature = signature;
      jobLink.firstChild.textContent = cell.text;
      jobLink.dataset.job = cell.jobId;
      jobLink.title = `${cell.title ? `${cell.title}\n` : ""}${label("followLogHelp")}`;
      return;
    }
    td.dataset.signature = signature;
    td.className = `${cellIndex < FIXED_COLUMNS ? `fixed-column fixed-${cellIndex} ` : ""}mark-${cell.mark}`;
    if (NUMERIC_COLUMNS.has(cellIndex)) td.classList.add("numeric");
    if (TIME_COLUMNS.has(cellIndex)) td.classList.add("time");
    td.replaceChildren();
    const isActive = cellIndex === 0 && rowModel.active;
    if (isActive) td.append(node("span", "active-marker", "▶"));
    if (cell.text) {
      const text = `${isActive ? " " : ""}${cell.text}`;
      if (cell.jobId) {
        const link = button(undefined, null, "link-button job-link");
        link.append(node("span", "job-link-text", text));
        link.dataset.job = cell.jobId;
        link.title = `${cell.title ? `${cell.title}\n` : ""}${label("followLogHelp")}`;
        td.append(link);
      } else if (cell.log) {
        const link = button(text, null, "link-button");
        link.dataset.log = cell.log;
        td.append(link);
      } else {
        td.append(node("span", "", text));
      }
    }
    if (cell.title && !cell.jobId) td.title = cell.title;
    else td.removeAttribute("title");
  }

  function tableClick(event) {
    const jobLink = event.target.closest("[data-job]");
    if (jobLink) {
      event.stopPropagation();
      post("followLog", { jobId: jobLink.dataset.job });
      return;
    }
    const logLink = event.target.closest("[data-log]");
    if (logLink) {
      event.stopPropagation();
      post("openLog", { path: logLink.dataset.log });
      return;
    }
    const row = event.target.closest("tr[data-key]");
    if (!row || event.target.closest(".detail-row")) return;
    selectRow(event, Number(row.dataset.index));
  }

  function tableContextMenu(event) {
    const row = event.target.closest("tr[data-key]");
    if (!row) return;
    const rowModel = view.rows[Number(row.dataset.index)];
    if (rowModel.isPattern) openContextMenu(event, rowModel, Number(row.dataset.index));
  }

  function tableKeydown(event) {
    const row = event.target.closest("tr[data-key]");
    if (!row || event.target.closest("button, input")) return;
    rowKeydown(event, view.rows[Number(row.dataset.index)], Number(row.dataset.index));
  }

  /** Puts the selection, focus and button states on the rows that are there (no redraw). */
  function updateSelection() {
    if (!view) return;
    for (const [key, row] of view.rowByKey) {
      row.classList.toggle("selected", selected.has(key));
      const index = view.rowIndex.get(key);
      row.tabIndex = index === focused ? 0 : -1;
      const operation = pending.get(key);
      row.classList.toggle("is-pending", operation !== undefined);
    }
    const rows = view.rows;
    const targets = operationRows(rows);
    view.buttons.switch.disabled = targets.length !== 1;
    for (const name of ["build", "db", "index", "rebuildIndex"]) view.buttons[name].disabled = targets.length === 0;
    view.buttons.mirror.disabled = mirrorOperationRows(rows).length === 0;
  }

  /** Scrolls the table so that the row is fully in sight below the fixed header. */
  function ensureVisible(row) {
    const scroller = view?.scroller;
    if (!scroller || !row) return;
    const box = scroller.getBoundingClientRect();
    const rect = row.getBoundingClientRect();
    const head = view.thead.getBoundingClientRect().height;
    if (rect.top < box.top + head) scroller.scrollTop -= box.top + head - rect.top;
    else if (rect.bottom > box.bottom) scroller.scrollTop += rect.bottom - box.bottom;
  }

  function focusRow(index) {
    const row = view?.rowByKey.get(view.rows[index]?.key);
    if (!row) return;
    row.focus({ preventScroll: true });
    ensureVisible(row);
  }

  function selectRow(event, index) {
    const rows = view.rows;
    const key = rows[index].key;
    if (event.ctrlKey || event.metaKey) {
      if (selected.has(key)) selected.delete(key);
      else selected.add(key);
      anchor = index;
    } else if (event.shiftKey && anchor !== null) {
      selected.clear();
      for (let cursor = Math.min(anchor, index); cursor <= Math.max(anchor, index); cursor += 1) selected.add(rows[cursor].key);
    } else {
      selected.clear();
      selected.add(key);
      anchor = index;
    }
    focused = index;
    updateSelection();
    focusRow(index);
  }

  function rowKeydown(event, rowModel, index) {
    const rows = view.rows;
    if (event.key === "ArrowDown" || event.key === "ArrowUp") {
      event.preventDefault();
      focused = Math.max(0, Math.min(rows.length - 1, index + (event.key === "ArrowDown" ? 1 : -1)));
      if (event.shiftKey && anchor !== null) {
        selected.clear();
        for (let cursor = Math.min(anchor, focused); cursor <= Math.max(anchor, focused); cursor += 1) selected.add(rows[cursor].key);
      } else {
        selected = new Set([rows[focused].key]);
        anchor = focused;
      }
      updateSelection();
      focusRow(focused);
    } else if (event.key === "Enter") {
      event.preventDefault();
      selected = new Set([rowModel.key]);
      updateSelection();
      openDetail(rowModel);
    } else if (event.key === "Escape") {
      closeDetail();
    } else if (event.key === "s" || event.key === "S") {
      event.preventDefault();
      if (operationRows(rows).length === 1) operate("switch");
    } else if (event.key === "b" || event.key === "B") {
      event.preventDefault();
      operate("build");
    } else if (event.key === "d" || event.key === "D") {
      event.preventDefault();
      operate("db");
    } else if (event.key === "i" || event.key === "I") {
      event.preventDefault();
      operate("index");
    } else if (event.key === "F5") {
      event.preventDefault();
      post("refresh");
    }
  }

  function openDetail(rowModel) {
    closeDetail();
    detailKey = rowModel.key;
    const row = view.rowByKey.get(rowModel.key);
    row?.after(detailRow(rowModel));
    if (!checkResults.has(rowModel.key)) post("check", rowModel.detail.checkRef);
  }

  function closeDetail() {
    detailKey = null;
    view?.body.querySelector(".detail-row")?.remove();
  }

  function redrawDetail() {
    if (!view || !detailKey) return;
    const rowModel = view.rows[view.rowIndex.get(detailKey)];
    const old = view.body.querySelector(".detail-row");
    if (rowModel && old) old.replaceWith(detailRow(rowModel));
  }

  function operationRows(rows) {
    if (selected.size > 0) return rows.filter((row) => row.isPattern && selected.has(row.key));
    const focusedRow = rows[focused];
    return focusedRow?.isPattern ? [focusedRow] : [];
  }

  function mirrorOperationRows(rows) {
    const candidates = selected.size > 0
      ? rows.filter((row) => selected.has(row.key))
      : (rows[focused] ? [rows[focused]] : []);
    const repos = new Map();
    for (const row of candidates) {
      if (row.canMirror && !repos.has(row.repoId)) repos.set(row.repoId, row);
    }
    return [...repos.values()];
  }

  function operate(operation, only) {
    if (!view) return;
    const rows = view.rows;
    let targets = only ?? (operation === "mirror" ? mirrorOperationRows(rows) : operationRows(rows));
    if (operation === "switch") targets = targets.slice(0, 1);
    if (targets.length === 0) return;
    for (const row of targets) pending.set(row.key, operation);
    if (operation === "switch") {
      const row = view.rowByKey.get(targets[0].key);
      const cell = row?.children[2];
      if (cell) {
        cell.dataset.signature = "";
        cell.replaceChildren(node("span", "mark-progress", label("switching")));
      }
    }
    updateSelection();
    post("operation", { operation, rows: targets.map((row) => ({
      repoId: row.repoId,
      unitPath: row.unitPath,
      patternProfile: row.patternProfile
    })) });
  }

  function openContextMenu(event, rowModel, index) {
    event.preventDefault();
    const rows = view.rows;
    if (!selected.has(rowModel.key)) {
      selected = new Set([rowModel.key]);
      anchor = index;
      focused = index;
      updateSelection();
    }
    document.querySelector(".context-menu")?.remove();
    const menu = node("div", "context-menu");
    menu.style.left = `${event.clientX}px`;
    menu.style.top = `${event.clientY}px`;
    [
      ["switch", label("switch")],
      ["build", label("build")],
      ["db", label("makeDatabase")],
      ["index", label("makeIndex")],
      ["rebuildIndex", label("rebuildIndex")],
      ["mirror", label("mirrorNow")]
    ].forEach(([operation, text]) => {
      const item = button(text, () => {
        menu.remove();
        operate(operation);
      });
      if (operation === "switch" && operationRows(rows).length !== 1) item.disabled = true;
      if (operation === "mirror" && mirrorOperationRows(rows).length === 0) item.disabled = true;
      menu.append(item);
    });
    document.body.append(menu);
    const close = () => menu.remove();
    window.addEventListener("click", close, { once: true });
  }

  // --- Jobs: the band, and the cells they change (applied on every poll without a redraw) ---

  function applyLive() {
    const target = view ?? listView;
    if (target) {
      renderNotices(target.notices);
      renderLoading(target.loading);
    }
    if (!view) return;
    applyOverlay(live.overlay ?? {});
    renderJobs(live.jobs ?? []);
  }

  function applyOverlay(overlay) {
    const previous = view.overlay;
    const keys = new Set([...Object.keys(previous), ...Object.keys(overlay)]);
    for (const key of keys) {
      const row = view.rowByKey.get(key);
      const rowModel = view.rows[view.rowIndex.get(key)];
      if (!row || !rowModel) continue;
      const entry = overlay[key];
      const columns = new Set([...Object.keys(previous[key]?.cells ?? {}), ...Object.keys(entry?.cells ?? {})]);
      for (const column of columns) {
        const index = Number(column);
        if (index === 2 && pending.get(key) === "switch") continue;
        fillCell(row.children[index], rowModel, index, entry?.cells?.[column] ?? rowModel.cells[index]);
      }
      row.classList.toggle("has-job", entry !== undefined);
      row.classList.toggle("job-running", entry?.running === true);
    }
    view.overlay = overlay;
  }

  function renderJobs(jobs) {
    const section = view.jobsBand;
    section.replaceChildren();
    section.hidden = jobs.length === 0;
    if (jobs.length === 0) return;
    const running = jobs.filter((job) => job.state === "running").length;
    const waiting = jobs.filter((job) => job.state === "queued").length;
    const counts = [running > 0 ? `${label("running")} ${number(running)}` : "", waiting > 0 ? `${label("waiting")} ${number(waiting)}` : ""]
      .filter(Boolean).join("・");
    section.append(node("h2", "", `${label("jobs")}${counts ? `（${counts}）` : ""}`));
    const list = node("div", "job-list");
    // Running first, then waiting, then the ones that ended (newest first).
    const order = { running: 0, queued: 1 };
    const sorted = [...jobs].sort((left, right) =>
      (order[left.state] ?? 2) - (order[right.state] ?? 2) || right.id.localeCompare(left.id));
    for (const job of sorted) list.append(jobRow(job));
    section.append(list);
  }

  function jobRow(job) {
    const running = job.state === "queued" || job.state === "running";
    const row = node("div", `job-row job-${job.state}`);
    row.append(node("span", `job-kind job-kind-${job.kind}`, job.kindName));
    // Which repository and which pattern: the pattern (configuration|platform) is never cut off.
    const target = node(job.rowKey || job.repoId ? "button" : "span", "job-target link-button");
    target.type = "button";
    target.append(node("span", "job-repo", job.repoName));
    if (job.unitName) target.append(node("span", "job-unit", job.unitName));
    if (job.profile) target.append(node("strong", "job-profile", job.profile));
    target.title = [job.repoName, job.unit, job.profile].filter(Boolean).join("\n") + `\n${label("showRow")}`;
    target.addEventListener("click", () => showJobRow(job));
    row.append(target);
    if (running) {
      const progress = node("span", "job-progress");
      if (job.state === "queued") {
        progress.append(node("span", "muted", label("waiting")));
      } else if (job.percentage !== null && job.percentage !== undefined) {
        const bar = node("span", "job-bar");
        const fill = node("span", "job-bar-fill");
        fill.style.width = `${job.percentage}%`;
        bar.append(fill);
        progress.append(bar, node("span", "job-percent", `${job.percentage}%`));
      } else {
        progress.append(node("span", "job-percent", label("running")));
      }
      row.append(progress, node("span", "job-elapsed", job.elapsed));
      const message = node("span", "job-message", job.message || "");
      message.title = job.message || "";
      row.append(message);
      const controls = node("span", "job-controls");
      if (job.hasLog) {
        const follow = button(label("followLog"), () => post("followLog", { jobId: job.id }), "secondary");
        follow.title = label("followLogHelp");
        controls.append(follow);
      }
      controls.append(button(label("cancel"), () => post("cancelJob", { jobId: job.id }), "secondary"));
      row.append(controls);
    } else {
      const result = node(job.log ? "button" : "span", `job-result ${job.log ? "link-button" : ""}`, job.result);
      result.title = job.detail || (job.log ? label("openLog") : "");
      if (job.log) result.addEventListener("click", () => post("openLog", { path: job.log }));
      row.append(result, node("span", "job-elapsed", job.elapsed), node("span", "job-message", ""));
      const controls = node("span", "job-controls");
      if (job.hasLog) {
        const follow = button(label("followLog"), () => post("followLog", { jobId: job.id }), "secondary");
        follow.title = label("followLogHelp");
        controls.append(follow);
      }
      row.append(controls);
    }
    return row;
  }

  /** Brings the job's pattern row (or its repository, for a mirror) into sight and selects it. */
  function showJobRow(job) {
    if (!view) return;
    const row = job.rowKey ? view.rowByKey.get(job.rowKey) : undefined;
    if (row) {
      const index = Number(row.dataset.index);
      selected = new Set([job.rowKey]);
      anchor = index;
      focused = index;
      updateSelection();
      focusRow(index);
      return;
    }
    const heading = view.headingByRepo.get(job.repoId);
    if (heading) ensureVisible(heading);
  }

  // --- Details of a row ---

  function detailRow(rowModel) {
    const outer = node("tr", "detail-row");
    const cell = node("td");
    cell.colSpan = rowModel.cells.length;
    const detail = rowModel.detail;
    cell.append(node("h3", "", `${detail.unit}${detail.profile ? ` ${detail.profile}` : ""}`));
    appendRepositoryDetails(cell, rowModel, detail);
    if (detail.unassigned) {
      appendCheckSummary(cell, rowModel, detail);
      outer.append(cell);
      return outer;
    }
    const grid = node("dl", "detail-grid");
    [["databasePath", detail.databasePath], ["entries", detail.entries === null ? null : number(detail.entries)], ["coverage", detail.coverage ? `${number(detail.coverage[0])}/${number(detail.coverage[1])}` : null], ["staleProjects", detail.staleProjects === null ? null : number(detail.staleProjects)]]
      .forEach(([term, value]) => grid.append(node("dt", "", label(term)), node("dd", "", value ?? "-")));
    grid.append(node("dt", "", label("lastBuild")));
    const build = node("dd");
    if (detail.build) {
      build.append(node(
        "span",
        detail.build.state === "succeeded" ? "mark-good" : "mark-bad",
        `${detail.build.state === "succeeded" ? "✓ 成功" : "✕ 失敗"}・${detail.build.at}・エラー ${number(detail.build.errors)}・警告 ${number(detail.build.warnings)}`
      ));
      build.append(node("span", "", "・"), copyButton(detail.build.log));
      if (detail.build.binlog) build.append(node("span", "", "・"), copyButton(detail.build.binlog));
    } else {
      build.append(node("span", "muted", "-"));
    }
    grid.append(build);
    cell.append(grid);
    const outside = node("section", "outside-folders");
    outside.append(node("h4", "", label("outsideFolders")));
    detail.outsideFolders.forEach((folder) => {
      const line = node("div", "outside-line");
      line.append(
        node("span", "badge", `${folder.kind} ${number(folder.folders)}・翻訳単位 ${number(folder.translationUnits)}`),
        copyButton(folder.path)
      );
      outside.append(line);
    });
    cell.append(outside);
    const index = node("div", "index-summary");
    index.append(
      node("strong", "", `${label("indexSummary")}: `),
      node(
        "span",
        detail.index?.state === "stale" ? "mark-warning time" : "time",
        detail.index
          ? `一致 ${number(detail.index.matched)}/${number(detail.index.analysed)}・古い ${number(detail.index.stale)}・未索引 ${number(detail.index.unindexed)}・保存できない ${number(detail.index.tooLong)}（${detail.index.digestMode === "mtime" ? "時刻で比べた" : "中身のハッシュで比べた"}）`
          : "-"
      )
    );
    cell.append(index);
    appendCheckSummary(cell, rowModel, detail);
    outer.append(cell);
    return outer;
  }

  const CLANGD_REASONS = {
    clangd_path_missing: "設定した clangd のパスが見つからない",
    entry_missing: "mixenc の入口がまだ無い",
    not_entry: "入口でない（UTF-8 でないリポは mixenc の入口で読む）",
    no_database: "DB なし",
    other_database: "別の DB",
    no_mirror: "写しなし",
    clangd_not_found: "clangd が見つからない",
    clangd_failed: "clangd が失敗した",
    no_database_report: "clangd が DB を言わなかった"
  };

  const MIRROR_KINDS = [
    ["undecided", "保留"],
    ["failed", "失敗"],
    ["estimated", "推定"],
    ["stale", "古い"],
    ["not_listed", "写す物に無い"],
    ["skipped", "外した"]
  ];
  const MIRROR_KIND_HELP = {
    undecided: "CP932 か EUC-JP か決まらない。見比べて読み方を決める",
    failed: "写せなかった。理由を見て、使用中ならそのプログラムを閉じて写し直す",
    estimated: "読み方を推して写した。見比べて、合っていれば推定どおりに決める",
    stale: "原本が最後の同期より新しい。写し直す",
    not_listed: "git が無視する生成物など。足して写す（fix は解析が使うものを自動で足す）",
    skipped: "上書き表で写さないと決めたファイル"
  };
  const READING_CHOICES = [["cp932", "CP932"], ["euc-jp", "EUC-JP"], ["utf8", "UTF-8"], ["skip", "写さない"]];
  // repoId → { kind, files, error, loading, readings: Map(path → readings | { error } | "loading") }
  const mirrorLists = new Map();
  // repoId → { host, rowModel } of the detail drawn last.
  const mirrorHosts = new Map();

  function toggleMirrorList(rowModel, kind) {
    const list = mirrorLists.get(rowModel.repoId);
    if (list?.kind === kind) {
      mirrorLists.delete(rowModel.repoId);
    } else {
      mirrorLists.set(rowModel.repoId, { kind, files: [], loading: true, readings: new Map() });
      post("mirrorFiles", { repoId: rowModel.repoId, kind });
    }
    document.querySelectorAll(".mirror-kind.open").forEach((chip) => chip.classList.remove("open"));
    fillMirrorList(rowModel.repoId);
  }

  function shortPath(path, rowModel) {
    const repo = (rowModel.repoPath ?? "").replace(/[\\/]+$/, "");
    if (repo && path.toLowerCase().startsWith(repo.toLowerCase() + "\\")) return path.slice(repo.length + 1);
    return path;
  }

  function mirrorAction(type, repoId, value) {
    const list = mirrorLists.get(repoId);
    if (list) list.loading = true;
    fillMirrorList(repoId);
    post(type, { repoId, kind: list?.kind, ...value });
  }

  function fillMirrorList(repoId) {
    const place = mirrorHosts.get(repoId);
    if (!place) return;
    const { host, rowModel } = place;
    host.replaceChildren();
    const list = mirrorLists.get(repoId);
    if (!list) return;
    const name = MIRROR_KINDS.find(([kind]) => kind === list.kind)?.[1] ?? list.kind;
    const head = node("div", "mirror-list-head");
    head.append(node("strong", "", `${name}: ${list.loading ? "読み込み中…" : `${number(list.files.length)} 件`}`));
    head.append(node("span", "muted", MIRROR_KIND_HELP[list.kind] ?? ""));
    const paths = list.files.map((file) => file.path);
    if (!list.loading && paths.length) {
      if (list.kind === "estimated") {
        head.append(button("推定どおりに全部決める", () => mirrorAction("mirrorReading", repoId, { files: paths, reading: "estimate" })));
      } else if (list.kind === "not_listed") {
        head.append(button("全部足して写す", () => mirrorAction("mirrorExtra", repoId, { files: paths })));
      } else if (list.kind === "stale" || list.kind === "failed") {
        const again = button("写し直す", () => operate("mirror", [rowModel]));
        again.disabled = !rowModel.canMirror;
        head.append(again);
      }
    }
    head.append(button("閉じる", () => toggleMirrorList(rowModel, list.kind), "secondary"));
    host.append(head);
    if (list.error) host.append(node("p", "mark-error", list.error));
    const table = node("table", "mirror-files");
    list.files.slice(0, 500).forEach((file) => {
      const row = node("tr");
      const where = node("td", "code", shortPath(file.path, rowModel));
      where.title = file.path;
      const facts = [];
      if (file.judged) facts.push(file.judged);
      if (list.kind === "estimated") {
        const reading = file.judged === "ambiguous-utf8-cp932" ? "utf8" : file.guess;
        if (reading) facts.push(`推定 ${reading}`);
      }
      if (file.problem && file.problem !== list.kind) facts.push(file.problem);
      if (file.detail) facts.push(file.detail);
      const actions = node("td", "mirror-actions");
      if (list.kind === "undecided" || list.kind === "estimated" || file.problem === "override-mismatch") {
        actions.append(button("見比べる", () => {
          list.readings.set(file.path, "loading");
          fillMirrorList(repoId);
          post("mirrorReadings", { repoId, path: file.path });
        }, "secondary"));
        if (list.kind === "estimated") {
          actions.append(button("推定どおり", () => mirrorAction("mirrorReading", repoId, { files: [file.path], reading: "estimate" })));
        }
        READING_CHOICES.forEach(([reading, text]) => {
          actions.append(button(text, () => mirrorAction("mirrorReading", repoId, { files: [file.path], reading }), "secondary"));
        });
      } else if (list.kind === "not_listed") {
        actions.append(button("足して写す", () => mirrorAction("mirrorExtra", repoId, { files: [file.path] })));
      }
      row.append(where, node("td", "muted", facts.join("・")), actions);
      table.append(row);
      const readings = list.readings.get(file.path);
      if (readings) {
        const more = node("tr", "mirror-readings");
        const cell = node("td");
        cell.colSpan = 3;
        if (readings === "loading") cell.append(node("span", "muted", "読み比べ中…"));
        else if (readings.error) cell.append(node("span", "mark-error", readings.error));
        else {
          const diff = node("table", "readings-diff");
          const header = node("tr");
          header.append(node("th", "", "行"), ...readings.readings.map((name) => node("th", "", name)));
          diff.append(header);
          readings.lines.forEach(([line, texts]) => {
            const tr = node("tr");
            tr.append(node("td", "muted", line), ...texts.map((text) => node("td", "code", text)));
            diff.append(tr);
          });
          if (!readings.lines.length) cell.append(node("span", "muted", "読み方で違う行はありません"));
          else cell.append(diff);
          if (readings.more) cell.append(node("span", "muted", "…ほかにも違う行があります"));
        }
        more.append(cell);
        table.append(more);
      }
    });
    host.append(table);
    if (list.files.length > 500) host.append(node("p", "muted", `ほか ${number(list.files.length - 500)} 件（repoprobe files --repo … --kind ${list.kind}）`));
  }

  function appendRepositoryDetails(cell, rowModel, detail) {
    const mirror = detail.mirror;
    if (mirror?.needed) {
      const section = node("section", "repository-detail mirror-summary");
      section.append(node("h4", "", label("mirror")));
      section.append(node(
        "p",
        "",
        `写した ${number(mirror.mirrored)}/${number(mirror.files)}・バイナリ ${number(mirror.binary)}`
      ));
      // Each count opens the list of its files, with what can be done about each.
      const counts = node("div", "mirror-kinds");
      MIRROR_KINDS.forEach(([kind, name]) => {
        const count = mirror[kind] ?? 0;
        const open = mirrorLists.get(rowModel.repoId)?.kind === kind;
        const chip = button(`${name} ${number(count)}`, () => toggleMirrorList(rowModel, kind), `secondary mirror-kind${count && kind === "failed" ? " mark-error" : count && kind !== "skipped" ? " mark-warning" : ""}${open ? " open" : ""}`);
        chip.disabled = !count;
        chip.title = MIRROR_KIND_HELP[kind];
        counts.append(chip);
      });
      section.append(counts);
      section.append(node("p", "muted", `${label("lastSync")}: ${detailTime(mirror.synced_at)}`));
      const rerun = button(label("mirrorAgain"), () => operate("mirror", [rowModel]), "secondary");
      rerun.disabled = !rowModel.canMirror;
      section.append(rerun);
      const host = node("div", "mirror-list");
      mirrorHosts.set(rowModel.repoId, { host, rowModel });
      fillMirrorList(rowModel.repoId);
      section.append(host);
      cell.append(section);
    }
    const clangd = detail.clangd;
    if (clangd) {
      const section = node("section", "repository-detail clangd-database-summary");
      section.append(node("h4", "", label("clangdDatabase")));
      const stateText = clangd.state === "correct" ? "正しい"
        : clangd.state === "entry" ? "入口"
          : clangd.state === "wrong" ? `違う${clangd.reason ? `・${CLANGD_REASONS[clangd.reason] ?? clangd.reason}` : ""}`
            : "不明";
      const grid = node("dl", "detail-grid");
      [
        [label("clangdDatabaseState"), stateText],
        [label("expectedDatabase"), clangd.expected],
        [label("loadedDatabase"), clangd.loaded],
        [label("checkedFile"), clangd.file],
        [label("checkedAt"), detailTime(clangd.checked_at)]
      ].forEach(([term, value]) => grid.append(node("dt", "", term), node("dd", "", value ?? "-")));
      if (clangd.config_errors?.length) {
        grid.append(node("dt", "", label("clangdConfigErrors")));
        const errors = node("dd");
        clangd.config_errors.forEach((error) => {
          errors.append(node("div", "code", `${error.file}:${error.line}:${error.column} ${error.message}`));
        });
        grid.append(errors);
      }
      section.append(grid);
      if (clangd.reason === "clangd_path_missing") {
        section.append(button("準備する", () => post("fixClangd", { file: state.data.model.workspace.file, path: clangd.reason })));
      } else if (clangd.reason === "entry_missing") {
        section.append(button("部品を入れ直す", () => post("fixClangd", { file: state.data.model.workspace.file, path: clangd.reason }), "secondary"));
      }
      cell.append(section);
    }
  }

  function detailTime(value) {
    const match = /^(\d{4})-(\d{2})-(\d{2})T(\d{2}):(\d{2})/.exec(value ?? "");
    return match ? `${match[2]}/${match[3]} ${match[4]}:${match[5]}` : "-";
  }

  function appendCheckSummary(cell, rowModel, detail) {
    const check = node("section", "check-summary");
    const result = checkResults.get(rowModel.key);
    check.append(button(label("check"), () => {
      check.replaceChildren(node("span", "muted", label("checking")));
      post("check", detail.checkRef);
    }, "secondary"));
    if (!result) {
      cell.append(check);
      return;
    }
    const list = node("ul", "check-paths");
    if (detail.unassigned) {
      for (const group of result.unassignedGroups ?? []) {
        const heading = node("li", "check-kind", `${group.name} ${number(group.count)}`);
        list.append(heading);
        let shown = 0;
        for (const folder of group.folders ?? []) {
          if ((folder.items ?? []).length === 0) continue;
          list.append(node("li", "check-folder", `${folder.name} ${number(folder.count)}`));
          for (const item of folder.items) {
            shown += 1;
            const pathItem = node("li", "check-item check-deep");
            pathItem.append(button(item.label, () => post("openPath", { path: item.path }), "link-button"));
            list.append(pathItem);
          }
        }
        if (group.count > shown) list.append(node("li", "muted check-item", `ほか ${number(group.count - shown)}`));
      }
    } else {
      if ((result.gapsTotal ?? 0) === 0) {
        list.append(node("li", "mark-good", `漏れ 0${result.checked ? `（確かめた層: ${result.checked}）` : ""}`));
      }
      for (const group of result.groups ?? []) {
        list.append(node("li", "check-kind", `${group.name} ${number(group.count)}${group.action ? ` — ${group.action}` : ""}`));
        for (const item of group.items ?? []) {
          const pathItem = node("li", "check-item");
          if (item.path) pathItem.append(button(item.label, () => post("openPath", { path: item.path }), "link-button"));
          else pathItem.append(node("span", "", item.label));
          list.append(pathItem);
          for (const source of item.from ?? []) {
            const sourceItem = node("li", "check-item check-deep");
            sourceItem.append(button(`← ${source.label}`, () => post("openPath", { path: source.path }), "link-button"));
            list.append(sourceItem);
          }
        }
        if (group.count > (group.items ?? []).length) {
          list.append(node("li", "muted check-item", `ほか ${number(group.count - group.items.length)}`));
        }
      }
      if (result.unchecked) list.append(node("li", "muted check-kind", `確かめていない: ${result.unchecked}`));
    }
    check.append(list);
    cell.append(check);
  }

  // --- Messages from the extension ---

  function takeLive(message) {
    live = {
      error: message.error,
      notice: message.notice,
      loading: message.loading === true,
      jobs: message.jobs ?? [],
      overlay: message.overlay ?? {}
    };
  }

  function renderScreen() {
    if (state.screen === "management") keepPlace(".table-scroll", renderManagement);
    else keepPlace(".screen-scroll", renderList);
  }

  window.addEventListener("message", (event) => {
    const message = event.data;
    if (message?.type === "state") {
      const previousScreen = state?.screen;
      const previousWorkspace = state?.data?.model?.workspace?.file;
      const previousGeneration = state?.data?.generatedAt;
      state = message;
      takeLive(message);
      const workspace = state.data?.model?.workspace?.file;
      if (previousScreen !== state.screen || previousWorkspace !== workspace) {
        selected.clear();
        focused = 0;
        anchor = null;
        detailKey = null;
        showOrphans = false;
      }
      const generationChanged = previousGeneration !== state.data?.generatedAt;
      if (generationChanged) checkResults.clear();
      if (state.screen === "management" && detailKey && !state.data?.model?.rows?.some((row) => row.key === detailKey)) detailKey = null;
      renderScreen();
      if (state.screen === "management" && generationChanged && detailKey) {
        const row = state.data.model.rows.find((item) => item.key === detailKey);
        if (row) post("check", row.detail.checkRef);
      }
    } else if (message?.type === "live") {
      if (!state || message.revision !== state.revision) return;
      takeLive(message);
      applyLive();
    } else if (message?.type === "operationDone") {
      pending.clear();
      // A switch that failed leaves the table as it was: redraw its cells from the model.
      if (view) {
        for (const [key, row] of view.rowByKey) {
          const cell = row.children[2];
          if (cell && cell.dataset.signature === "") {
            const rowModel = view.rows[view.rowIndex.get(key)];
            fillCell(cell, rowModel, 2, rowModel.cells[2]);
          }
        }
        updateSelection();
      }
    } else if (message?.type === "mirrorFiles") {
      const list = mirrorLists.get(message.repoId);
      if (list && (!message.kind || list.kind === message.kind)) {
        list.files = message.files ?? [];
        list.error = message.error;
        list.loading = false;
        fillMirrorList(message.repoId);
      }
    } else if (message?.type === "mirrorReadings") {
      const list = mirrorLists.get(message.repoId);
      if (list) {
        list.readings.set(message.path, message.error ? { error: message.error } : message.readings);
        fillMirrorList(message.repoId);
      }
    } else if (message?.type === "checkResult") {
      const key = message.unitPath && message.patternProfile
        ? `${message.repoId}\0${message.unitPath}\0${message.patternProfile}`
        : `${message.repoId}\0unassigned`;
      checkResults.set(key, {
        groups: message.groups ?? [],
        gapsTotal: message.gapsTotal ?? 0,
        checked: message.checked ?? "",
        unchecked: message.unchecked ?? "",
        unassignedGroups: message.unassignedGroups ?? []
      });
      if (key === detailKey) redrawDetail();
    }
  });
  window.addEventListener("keydown", (event) => {
    if (event.key === "F5" && state?.screen === "management") {
      event.preventDefault();
      post("refresh");
    }
  });
  post("ready");
}());
