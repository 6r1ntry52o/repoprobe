(function () {
  "use strict";

  const vscode = acquireVsCodeApi();
  const app = document.getElementById("app");
  let state = null;
  let showOrphans = false;
  let selected = new Set();
  let focused = 0;
  let anchor = null;
  let detailKey = null;
  let checkResults = new Map();
  const filters = { targetOnly: false, showHidden: false };
  const post = (type, value = {}) => vscode.postMessage({ type, ...value });
  const label = (key) => state?.strings?.[key] ?? key;
  const number = (value) => Number(value).toLocaleString("en-US");

  function node(tag, className, text) {
    const element = document.createElement(tag);
    if (className) element.className = className;
    if (text !== undefined) element.textContent = String(text);
    return element;
  }

  function button(text, action, className = "") {
    const element = node("button", className, text);
    element.type = "button";
    element.addEventListener("click", action);
    return element;
  }

  function copyButton(path) {
    const element = button(path, () => post("copyPath", { path }), "link-button");
    element.title = label("copyPath");
    return element;
  }

  function header(title, actions) {
    const element = node("header", "toolbar");
    element.append(node("h1", "", title));
    const controls = node("div", "toolbar-actions");
    actions.forEach((action) => controls.append(action));
    element.append(controls);
    return element;
  }

  function notices(fragment) {
    if (state.loading) {
      const loading = node("div", "notice loading", label("loading"));
      loading.setAttribute("role", "status");
      fragment.append(loading);
    }
    if (state.notice) {
      const notice = node("div", "notice previous", state.notice);
      notice.setAttribute("role", "status");
      fragment.append(notice);
    }
    if (state.error) {
      const error = node("div", "notice error", state.error);
      error.setAttribute("role", "alert");
      fragment.append(error);
    }
  }

  function renderList() {
    const data = state.data ?? {};
    const rows = data.workspaceRows ?? [];
    const fragment = document.createDocumentFragment();
    fragment.append(header(label("workspaces"), [
      button(`＋ ${label("register")}`, () => post("register")),
      button(label("refresh"), () => post("refresh"), "secondary")
    ]));
    notices(fragment);
    const table = node("table", "workspace-table");
    const heading = node("tr");
    ["", label("name"), label("file"), label("repositories"), label("patterns"), label("hidden"), label("complete"), label("lastChecked")]
      .forEach((value) => heading.append(node("th", "", value)));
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
      row.append(
        name,
        file,
        node("td", "number", number(workspace.repositoryCount)),
        node("td", "number", `${number(workspace.targetPatterns)}/${number(workspace.allPatterns)}`),
        node("td", "number", number(workspace.hiddenCount)),
        node("td", workspace.gapCount > 0 ? "mark-bad" : "", workspace.gapCount > 0 ? `✕ 漏れ ${number(workspace.gapCount)}` : "-"),
        node("td", "time", workspace.lastChecked)
      );
      row.addEventListener("click", (event) => {
        if (event.target.closest("button")) return;
        focused = index;
        post("openWorkspace", { file: workspace.file });
      });
      row.addEventListener("focus", () => {
        table.querySelectorAll("tbody tr").forEach((item) => item.classList.remove("selected"));
        row.classList.add("selected");
        focused = index;
      });
      row.addEventListener("keydown", (event) => {
        if (event.key === "ArrowDown" || event.key === "ArrowUp") {
          event.preventDefault();
          focused = Math.max(0, Math.min(rows.length - 1, index + (event.key === "ArrowDown" ? 1 : -1)));
          body.querySelector(`[data-index="${focused}"]`)?.focus();
        } else if (event.key === "Enter") {
          event.preventDefault();
          post("openWorkspace", { file: workspace.file });
        }
      });
      body.append(row);
    });
    table.append(body);
    fragment.append(table);
    if (data.orphans?.length > 0) {
      const summary = node("section", "orphan-summary");
      summary.append(node("strong", "", `${label("orphans")} ${number(data.orphans.length)}（${data.orphanTotal}）`));
      summary.append(button(`[${label("view")}]`, () => {
        showOrphans = !showOrphans;
        renderList();
      }, "secondary"));
      fragment.append(summary);
      if (showOrphans) fragment.append(renderOrphanList(data.orphans));
    }
    app.replaceChildren(fragment);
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

  function renderManagement() {
    const model = state.data?.model;
    const fragment = document.createDocumentFragment();
    if (!model) {
      fragment.append(header(label("workspaces"), [button(label("refresh"), () => post("refresh"))]));
      notices(fragment);
      app.replaceChildren(fragment);
      return;
    }
    const breadcrumb = button(label("workspaces"), () => post("back"), "link-button");
    const actions = node("div", "toolbar-actions");
    const targets = operationRows(model.rows);
    const switchButton = button(label("switch"), () => operate("switch", model.rows), "secondary");
    switchButton.disabled = targets.length !== 1;
    const buildButton = button(label("build"), () => operate("build", model.rows), "secondary");
    const databaseButton = button(label("makeDatabase"), () => operate("db", model.rows), "secondary");
    const indexButton = button(label("makeIndex"), () => operate("index", model.rows), "secondary");
    const mirrorButton = button(label("mirrorNow"), () => operate("mirror", model.rows), "secondary");
    for (const element of [buildButton, databaseButton, indexButton]) element.disabled = targets.length === 0;
    mirrorButton.disabled = mirrorOperationRows(model.rows).length === 0;
    actions.append(
      breadcrumb, node("span", "", "＞"), switchButton, buildButton, databaseButton, indexButton, mirrorButton,
      button(label("refresh"), () => post("refresh"), "secondary")
    );
    const titlebar = node("header", "toolbar");
    titlebar.append(node("h1", "", model.workspace.name), actions);
    fragment.append(titlebar);
    notices(fragment);
    const toolbar = node("div", "filter-bar");
    const gapSummary = model.gapCount > 0 ? `漏れ ${number(model.gapCount)}・` : "";
    toolbar.append(node("span", "summary", `${gapSummary}${label("target")} ${number(model.targetCount)}/${number(model.patternCount)}・${label("hidden")} ${number(model.hiddenCount)}`));
    addFilter(toolbar, "targetOnly", label("targetOnly"));
    addFilter(toolbar, "showHidden", label("showHidden"));
    fragment.append(toolbar, renderTable(model), renderJobs(state.data?.jobs ?? []));
    app.replaceChildren(fragment);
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

  function renderTable(model) {
    const scroller = node("div", "table-scroll");
    const table = node("table", "repository-table");
    table.tabIndex = 0;
    const columns = [label("repository"), label("buildUnit"), label("configuration"), label("platform"), label("target"), label("build"), label("database"), label("coverage"), label("analysedFiles"), label("index"), label("matchRate"), label("drift"), label("mirror"), label("clangdDatabase"), label("complete")];
    const helps = [label("repositoryHelp"), "", "", "", label("targetHelp"), label("buildHelp"), label("databaseHelp"), label("coverageHelp"), label("analysedFilesHelp"), label("indexHelp"), label("matchRateHelp"), label("driftHelp"), label("mirrorHelp"), label("clangdDatabaseHelp"), label("completeHelp")];
    const headerRow = node("tr");
    columns.forEach((value, index) => {
      const th = node("th", index < 4 ? "fixed-column" : "", value);
      th.title = helps[index] || value;
      if ([7, 8, 10, 11].includes(index)) th.classList.add("numeric");
      if ([5, 6, 9].includes(index)) th.classList.add("time");
      if (index === 3) th.append(node("span", "more-columns", "›"));
      if (index < 4) th.style.setProperty("--fixed-index", String(index));
      headerRow.append(th);
    });
    const thead = node("thead");
    thead.append(headerRow);
    table.append(thead);
    const body = node("tbody");
    model.headings.forEach((heading) => {
      const headingRow = node("tr", "repo-heading-row");
      const headingCell = node("td");
      headingCell.colSpan = columns.length;
      headingCell.append(renderRepoHeading(heading));
      headingRow.append(headingCell);
      body.append(headingRow);
      model.rows.filter((row) => row.repoId === heading.repoId).forEach((rowModel) => appendPatternRow(body, rowModel, model.rows));
    });
    table.append(body);
    scroller.append(table);
    return scroller;
  }

  function appendPatternRow(body, rowModel, rows) {
    const index = rows.indexOf(rowModel);
    const row = node("tr", selected.has(rowModel.key) ? "selected" : "");
    row.tabIndex = index === focused ? 0 : -1;
    row.dataset.index = String(index);
    if (rowModel.active) row.classList.add("active-row");
    rowModel.cells.forEach((cell, cellIndex) => {
      const td = node("td", `${cellIndex < 4 ? "fixed-column " : ""}mark-${cell.mark}`);
      if (cellIndex < 4) td.style.setProperty("--fixed-index", String(cellIndex));
      if (cellIndex === 0 && rowModel.active) td.append(node("span", "active-marker", "▶"));
      if (cell.text) {
        const prefix = cellIndex === 0 && rowModel.active ? " " : "";
        if (cell.log) {
          td.append(button(`${prefix}${cell.text}`, (event) => {
            event.stopPropagation();
            post("openLog", { path: cell.log });
          }, "link-button"));
        } else {
          td.append(node("span", "", `${prefix}${cell.text}`));
        }
      }
      if (cell.title) td.title = cell.title;
      if ([7, 8, 10, 11].includes(cellIndex)) td.classList.add("numeric");
      if ([5, 6, 9].includes(cellIndex)) td.classList.add("time");
      row.append(td);
    });
    row.addEventListener("click", (event) => selectRow(event, rowModel.key, index, rows));
    if (rowModel.isPattern) row.addEventListener("contextmenu", (event) => openContextMenu(event, rowModel, index, rows));
    row.addEventListener("keydown", (event) => rowKeydown(event, rowModel, index, rows));
    body.append(row);
    if (detailKey === rowModel.key) body.append(detailRow(rowModel));
  }

  function selectRow(event, key, index, rows) {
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
    renderManagement();
    document.querySelector(`.repository-table tbody tr[data-index="${index}"]`)?.focus();
  }

  function rowKeydown(event, rowModel, index, rows) {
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
      renderManagement();
      document.querySelector(`.repository-table tbody tr[data-index="${focused}"]`)?.focus();
    } else if (event.key === "Enter") {
      event.preventDefault();
      selected = new Set([rowModel.key]);
      detailKey = rowModel.key;
      renderManagement();
      if (!checkResults.has(rowModel.key)) post("check", rowModel.detail.checkRef);
    } else if (event.key === "Escape") {
      detailKey = null;
      renderManagement();
    } else if (event.key === "s" || event.key === "S") {
      event.preventDefault();
      if (operationRows(rows).length === 1) operate("switch", rows);
    } else if (event.key === "b" || event.key === "B") {
      event.preventDefault();
      operate("build", rows);
    } else if (event.key === "d" || event.key === "D") {
      event.preventDefault();
      operate("db", rows);
    } else if (event.key === "i" || event.key === "I") {
      event.preventDefault();
      operate("index", rows);
    } else if (event.key === "F5") {
      event.preventDefault();
      post("refresh");
    }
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

  function operate(operation, rows) {
    let targets = operation === "mirror" ? mirrorOperationRows(rows) : operationRows(rows);
    if (operation === "switch") targets = targets.slice(0, 1);
    post("operation", { operation, rows: targets.map((row) => ({
      repoId: row.repoId,
      unitPath: row.unitPath,
      patternProfile: row.patternProfile
    })) });
  }

  function openContextMenu(event, rowModel, index, rows) {
    event.preventDefault();
    if (!selected.has(rowModel.key)) {
      selected = new Set([rowModel.key]);
      anchor = index;
      focused = index;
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
      ["mirror", label("mirrorNow")]
    ].forEach(([operation, text]) => {
      const item = button(text, () => {
        menu.remove();
        operate(operation, rows);
      });
      if (operation === "switch" && operationRows(rows).length !== 1) item.disabled = true;
      if (operation === "mirror" && mirrorOperationRows(rows).length === 0) item.disabled = true;
      menu.append(item);
    });
    document.body.append(menu);
    const close = () => menu.remove();
    window.addEventListener("click", close, { once: true });
  }

  function renderJobs(jobs) {
    const section = node("section", "jobs-band");
    if (jobs.length === 0) {
      section.hidden = true;
      return section;
    }
    section.append(node("h2", "", label("jobs")));
    for (const job of jobs) {
      const row = node("div", `job-row job-${job.state}`);
      const kindName = job.kindName ?? (job.kind === "db" ? "DB" : job.kind === "build" ? "ビルド" : "索引");
      const summary = node("span", "job-summary", [job.repoName, job.unit, job.profile, kindName].filter(Boolean).join("・"));
      const result = node(job.state === "queued" || job.state === "running" ? "span" : "button",
        `job-result ${job.log ? "link-button" : ""}`,
        job.state === "queued" || job.state === "running"
          ? `… ${job.progress}・${job.elapsed}`
          : `${job.result}・${job.elapsed}`);
      result.title = job.detail;
      if (job.log && job.state !== "queued" && job.state !== "running") result.addEventListener("click", () => post("openLog", { path: job.log }));
      row.append(summary, result);
      if (job.state === "queued" || job.state === "running") row.append(button(label("cancel"), () => post("cancelJob", { jobId: job.id }), "secondary"));
      section.append(row);
    }
    return section;
  }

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

    function appendRepositoryDetails(cell, rowModel, detail) {
      const CLANGD_REASONS = {
        not_entry: "入口でない（UTF-8 でないリポは mixenc の入口で読む）",
        no_database: "DB なし",
        other_database: "別の DB",
        no_mirror: "写しなし",
        clangd_not_found: "clangd が見つからない",
        clangd_failed: "clangd が失敗した",
        no_database_report: "clangd が DB を言わなかった"
      };
      const mirror = detail.mirror;
      if (mirror?.needed) {
        const section = node("section", "repository-detail mirror-summary");
        section.append(node("h4", "", label("mirror")));
        section.append(node(
          "p",
          "",
          `写した ${number(mirror.mirrored)}/${number(mirror.files)}・保留 ${number(mirror.undecided)}・失敗 ${number(mirror.failed)}・推定 ${number(mirror.estimated)}・古い ${number(mirror.stale)}・写す物に無い ${number(mirror.not_listed)}・バイナリ ${number(mirror.binary)}・外した ${number(mirror.skipped)}`
        ));
        section.append(node("p", "muted", `${label("lastSync")}: ${detailTime(mirror.synced_at)}`));
        const rerun = button(label("mirrorAgain"), () => operate("mirror", [rowModel]), "secondary");
        rerun.disabled = !rowModel.canMirror;
        section.append(rerun);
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
        cell.append(section);
      }
    }

    function detailTime(value) {
      const match = /^(\d{4})-(\d{2})-(\d{2})T(\d{2}):(\d{2})/.exec(value ?? "");
      return match ? `${match[2]}/${match[3]} ${match[4]}:${match[5]}` : "-";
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

  window.addEventListener("message", (event) => {
    if (event.data?.type !== "state") return;
    const previousScreen = state?.screen;
    const previousGeneration = state?.data?.generatedAt;
    state = event.data;
    if (previousScreen !== state.screen) {
      selected.clear();
      focused = 0;
      anchor = null;
      detailKey = null;
      showOrphans = false;
    }
    const generationChanged = previousGeneration !== state.data?.generatedAt;
    if (generationChanged) checkResults.clear();
    if (state.screen === "management") {
      renderManagement();
      const row = state.data?.model?.rows?.find((item) => item.key === detailKey);
      if (generationChanged && detailKey && row) post("check", row.detail.checkRef);
    }
    else renderList();
  });
  window.addEventListener("message", (event) => {
    if (event.data?.type !== "checkResult") return;
    const key = event.data.unitPath && event.data.patternProfile
      ? `${event.data.repoId}\0${event.data.unitPath}\0${event.data.patternProfile}`
      : `${event.data.repoId}\0unassigned`;
    checkResults.set(key, {
      groups: event.data.groups ?? [],
      gapsTotal: event.data.gapsTotal ?? 0,
      checked: event.data.checked ?? "",
      unchecked: event.data.unchecked ?? "",
      unassignedGroups: event.data.unassignedGroups ?? []
    });
    if (state?.screen === "management") renderManagement();
  });
  window.addEventListener("keydown", (event) => {
    if (event.key === "F5" && state?.screen === "management") {
      event.preventDefault();
      post("refresh");
    }
  });
  post("ready");
}());
