//! Embedded browser assets (`gh #364`): one HTML document with inline CSS and
//! JavaScript. No network imports, no CDN, no external URL of any kind.
//!
//! All fetches are relative (`api/board`) because the host strips the
//! `/<session-id>/<extension-name>` mount prefix before the guest sees the
//! path; a leading slash would escape this extension's namespace.

/// The complete single-page board: markup, styles, and script inline.
pub const INDEX_HTML: &str = r####"<!doctype html>
<html lang="en">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<title>LCA Kanban</title>
<style>
:root {
  --bg: #f4f1ea;
  --panel: #fbf9f4;
  --card: #fffdf8;
  --ink: #1f2328;
  --muted: #6b6459;
  --line: #d9d2c4;
  --accent: #b45309;
  --accent-soft: #fce7c8;
  --shadow: 0 1px 2px rgba(30, 25, 15, .08), 0 4px 14px rgba(30, 25, 15, .06);
  --low: #5b7f6a;
  --medium: #8a6d1f;
  --high: #b45309;
  --urgent: #a52a2a;
}
@media (prefers-color-scheme: dark) {
  :root {
    --bg: #171614;
    --panel: #1f1d1a;
    --card: #26231f;
    --ink: #eee9df;
    --muted: #a9a091;
    --line: #3a352e;
    --accent: #f0a35e;
    --accent-soft: #3d2c1c;
    --shadow: 0 1px 2px rgba(0, 0, 0, .4), 0 6px 18px rgba(0, 0, 0, .25);
    --low: #84b39a;
    --medium: #d8b65c;
    --high: #f0a35e;
    --urgent: #ef7b7b;
  }
}
* { box-sizing: border-box; }
body {
  margin: 0;
  min-height: 100vh;
  background: var(--bg);
  color: var(--ink);
  font: 14px/1.45 ui-sans-serif, system-ui, -apple-system, "Segoe UI", sans-serif;
}
header {
  display: flex;
  align-items: center;
  gap: 14px;
  padding: 16px 22px;
  border-bottom: 1px solid var(--line);
  background: var(--panel);
  position: sticky;
  top: 0;
  z-index: 2;
}
h1 { margin: 0; font-size: 18px; letter-spacing: .02em; }
.spacer { flex: 1; }
.status { color: var(--muted); font-size: 12px; }
button {
  font: inherit;
  color: var(--ink);
  background: var(--card);
  border: 1px solid var(--line);
  border-radius: 8px;
  padding: 6px 11px;
  cursor: pointer;
}
button:hover { border-color: var(--accent); }
button.primary { background: var(--accent); border-color: var(--accent); color: #fff; }
button.primary:hover { filter: brightness(1.08); }
button.danger { color: var(--urgent); border-color: var(--urgent); }
button.ghost { background: transparent; border-color: transparent; color: var(--muted); }
button.ghost:hover { color: var(--ink); border-color: var(--line); }
main { padding: 20px; overflow-x: auto; }
.board {
  display: flex;
  align-items: flex-start;
  gap: 16px;
  min-width: min-content;
}
.column {
  width: 288px;
  flex: 0 0 288px;
  background: var(--panel);
  border: 1px solid var(--line);
  border-radius: 12px;
  box-shadow: var(--shadow);
  padding: 10px;
  transition: border-color .12s ease, background .12s ease;
}
.column.drop-target { border-color: var(--accent); background: var(--accent-soft); }
.col-head {
  display: flex;
  align-items: center;
  gap: 8px;
  padding: 2px 4px 10px;
}
.col-name { font-weight: 650; overflow-wrap: anywhere; }
.count {
  color: var(--muted);
  font-size: 12px;
  background: var(--bg);
  border: 1px solid var(--line);
  border-radius: 999px;
  padding: 1px 7px;
}
.col-add { margin-left: auto; }
.col-body { display: flex; flex-direction: column; gap: 9px; min-height: 48px; }
.empty { color: var(--muted); font-size: 12px; padding: 8px 4px; }
.card {
  background: var(--card);
  border: 1px solid var(--line);
  border-radius: 9px;
  padding: 10px;
  cursor: grab;
  box-shadow: var(--shadow);
  transition: transform .08s ease, opacity .08s ease;
}
.card:hover { border-color: var(--accent); }
.card.dragging { opacity: .45; transform: rotate(1deg); }
.card-top { display: flex; align-items: flex-start; gap: 8px; }
.card-title { font-weight: 600; flex: 1; overflow-wrap: anywhere; }
.badge {
  font-size: 10px;
  text-transform: uppercase;
  letter-spacing: .05em;
  border: 1px solid currentColor;
  border-radius: 999px;
  padding: 1px 6px;
  white-space: nowrap;
}
.badge.low { color: var(--low); }
.badge.medium { color: var(--medium); }
.badge.high { color: var(--high); }
.badge.urgent { color: var(--urgent); }
.card-desc { color: var(--muted); font-size: 12px; margin-top: 5px; overflow-wrap: anywhere; }
.card-tags { display: flex; flex-wrap: wrap; gap: 5px; margin-top: 8px; }
.tag { font-size: 11px; color: var(--accent); background: var(--accent-soft); border-radius: 5px; padding: 1px 6px; }
.card-meta { color: var(--muted); font-size: 10px; margin-top: 7px; }
.overlay {
  position: fixed;
  inset: 0;
  background: rgba(15, 13, 10, .45);
  display: flex;
  align-items: center;
  justify-content: center;
  padding: 18px;
  z-index: 10;
}
.overlay.hidden { display: none; }
.modal {
  width: min(760px, 100%);
  max-height: calc(100vh - 36px);
  overflow: auto;
  background: var(--panel);
  border: 1px solid var(--line);
  border-radius: 14px;
  box-shadow: 0 18px 60px rgba(0, 0, 0, .35);
  padding: 18px;
}
.modal h2 { margin: 0 0 14px; font-size: 16px; }
.form-grid { display: grid; grid-template-columns: 1fr 1fr; gap: 12px; }
.field { display: flex; flex-direction: column; gap: 5px; }
.field.wide { grid-column: 1 / -1; }
label { color: var(--muted); font-size: 12px; }
input, select, textarea {
  font: inherit;
  color: var(--ink);
  background: var(--card);
  border: 1px solid var(--line);
  border-radius: 8px;
  padding: 7px 9px;
  width: 100%;
}
textarea { min-height: 120px; resize: vertical; font-family: ui-monospace, SFMono-Regular, Menlo, Consolas, monospace; font-size: 13px; }
.preview {
  border: 1px dashed var(--line);
  border-radius: 8px;
  padding: 10px 12px;
  min-height: 60px;
  background: var(--card);
  overflow-wrap: anywhere;
}
.preview h1, .preview h2, .preview h3, .preview h4 { margin: 8px 0 4px; font-size: 14px; }
.preview p { margin: 6px 0; }
.preview ul { margin: 6px 0; padding-left: 20px; }
.preview code { font-family: ui-monospace, SFMono-Regular, Menlo, Consolas, monospace; font-size: 12px; background: var(--bg); padding: 1px 4px; border-radius: 4px; }
.preview pre { background: var(--bg); padding: 9px; border-radius: 7px; overflow-x: auto; }
.preview pre code { background: transparent; padding: 0; }
.actions { display: flex; align-items: center; gap: 8px; margin-top: 16px; }
.actions .spacer { flex: 1; }
.notice {
  margin: 0 20px 12px;
  padding: 8px 11px;
  border-radius: 8px;
  border: 1px solid var(--urgent);
  color: var(--urgent);
  background: var(--card);
  font-size: 12px;
}
.notice.hidden { display: none; }
@media (max-width: 680px) {
  .form-grid { grid-template-columns: 1fr; }
  header { flex-wrap: wrap; }
}
</style>
</head>
<body>
<header>
  <h1>Kanban</h1>
  <span class="status" id="status">connecting…</span>
  <span class="spacer"></span>
  <button id="new-card" class="primary" type="button">+ New card</button>
</header>
<div id="notice" class="notice hidden" role="alert"></div>
<main>
  <div id="board" class="board" aria-live="polite"></div>
</main>
<div id="overlay" class="overlay hidden" role="dialog" aria-modal="true" aria-labelledby="modal-title">
  <div class="modal">
    <h2 id="modal-title">New card</h2>
    <form id="card-form">
      <div class="form-grid">
        <div class="field wide">
          <label for="f-title">Title</label>
          <input id="f-title" name="title" required maxlength="300" autocomplete="off">
        </div>
        <div class="field">
          <label for="f-column">Column</label>
          <input id="f-column" name="column" list="column-list" autocomplete="off" placeholder="todo">
          <datalist id="column-list"></datalist>
        </div>
        <div class="field">
          <label for="f-priority">Priority</label>
          <select id="f-priority" name="priority">
            <option value="low">low</option>
            <option value="medium" selected>medium</option>
            <option value="high">high</option>
            <option value="urgent">urgent</option>
          </select>
        </div>
        <div class="field wide">
          <label for="f-tags">Tags (comma separated)</label>
          <input id="f-tags" name="tags" autocomplete="off" placeholder="frontend, refactor">
        </div>
        <div class="field wide">
          <label for="f-description">Description (Markdown)</label>
          <textarea id="f-description" name="description" placeholder="Notes, checklist, links…"></textarea>
        </div>
        <div class="field wide">
          <label>Preview</label>
          <div id="f-preview" class="preview"></div>
        </div>
      </div>
      <div class="actions">
        <button id="delete-card" class="danger hidden" type="button">Delete</button>
        <span class="spacer"></span>
        <button id="cancel-card" class="ghost" type="button">Cancel</button>
        <button class="primary" type="submit">Save</button>
      </div>
    </form>
  </div>
</div>
<script>
(function () {
  "use strict";
  var API = "api/board";
  var POLL_MS = 2000;
  var board = { version: 1, columns: ["todo", "in_progress", "done"], items: [] };
  var editingId = null;
  var draggedId = null;
  var loading = false;
  var lastOk = null;

  var $ = function (id) { return document.getElementById(id); };
  var boardEl = $("board");
  var statusEl = $("status");
  var noticeEl = $("notice");
  var overlay = $("overlay");
  var form = $("card-form");
  var titleInput = $("f-title");
  var columnInput = $("f-column");
  var priorityInput = $("f-priority");
  var tagsInput = $("f-tags");
  var descInput = $("f-description");
  var previewEl = $("f-preview");
  var deleteBtn = $("delete-card");
  var modalTitle = $("modal-title");
  var columnList = $("column-list");

  function escapeHtml(text) {
    return String(text == null ? "" : text)
      .replace(/&/g, "&amp;")
      .replace(/</g, "&lt;")
      .replace(/>/g, "&gt;")
      .replace(/"/g, "&quot;")
      .replace(/'/g, "&#39;");
  }

  function inlineMarkdown(text) {
    var out = escapeHtml(text);
    out = out.replace(/`([^`]+)`/g, "<code>$1</code>");
    out = out.replace(/\*\*([^*]+)\*\*/g, "<strong>$1</strong>");
    out = out.replace(/\*([^*]+)\*/g, "<em>$1</em>");
    return out;
  }

  function renderMarkdown(source) {
    var lines = String(source == null ? "" : source).split(/\r?\n/);
    var html = "";
    var inCode = false;
    var inList = false;
    for (var i = 0; i < lines.length; i++) {
      var line = lines[i];
      if (/^\s*```/.test(line)) {
        if (inCode) {
          html += "</code></pre>";
          inCode = false;
        } else {
          if (inList) { html += "</ul>"; inList = false; }
          html += '<pre><code>';
          inCode = true;
        }
        continue;
      }
      if (inCode) {
        html += escapeHtml(line) + "\n";
        continue;
      }
      if (/^\s*[-*]\s+/.test(line)) {
        if (!inList) { html += "<ul>"; inList = true; }
        html += "<li>" + inlineMarkdown(line.replace(/^\s*[-*]\s+/, "")) + "</li>";
        continue;
      }
      if (inList) { html += "</ul>"; inList = false; }
      var heading = line.match(/^(#{1,4})\s+(.*)$/);
      if (heading) {
        var level = heading[1].length;
        html += "<h" + level + ">" + inlineMarkdown(heading[2]) + "</h" + level + ">";
        continue;
      }
      if (line.trim() === "") {
        continue;
      }
      html += "<p>" + inlineMarkdown(line) + "</p>";
    }
    if (inList) { html += "</ul>"; }
    if (inCode) { html += "</code></pre>"; }
    return html || '<span class="empty">No description</span>';
  }

  function showNotice(message) {
    if (!message) {
      noticeEl.classList.add("hidden");
      noticeEl.textContent = "";
      return;
    }
    noticeEl.textContent = message;
    noticeEl.classList.remove("hidden");
  }

  function setStatus(text) {
    statusEl.textContent = text;
  }

  function columnsFor(data) {
    var cols = Array.isArray(data.columns) ? data.columns.slice() : [];
    (data.items || []).forEach(function (item) {
      if (cols.indexOf(item.column) === -1) { cols.push(item.column); }
    });
    if (cols.length === 0) { cols = ["todo", "in_progress", "done"]; }
    return cols;
  }

  function makeCard(item) {
    var card = document.createElement("article");
    card.className = "card";
    card.draggable = true;
    card.dataset.id = item.id;
    card.tabIndex = 0;

    var top = document.createElement("div");
    top.className = "card-top";
    var title = document.createElement("div");
    title.className = "card-title";
    title.textContent = item.title;
    var badge = document.createElement("span");
    badge.className = "badge " + item.priority;
    badge.textContent = item.priority;
    top.appendChild(title);
    top.appendChild(badge);
    card.appendChild(top);

    if (item.description) {
      var desc = document.createElement("div");
      desc.className = "card-desc";
      var plain = item.description.replace(/[#*`>\[\]]/g, " ").replace(/\s+/g, " ").trim();
      desc.textContent = plain.length > 90 ? plain.slice(0, 87) + "…" : plain;
      card.appendChild(desc);
    }
    if (item.tags && item.tags.length) {
      var tags = document.createElement("div");
      tags.className = "card-tags";
      item.tags.forEach(function (tag) {
        var chip = document.createElement("span");
        chip.className = "tag";
        chip.textContent = "#" + tag;
        tags.appendChild(chip);
      });
      card.appendChild(tags);
    }
    var meta = document.createElement("div");
    meta.className = "card-meta";
    meta.textContent = item.id;
    card.appendChild(meta);

    card.addEventListener("dragstart", function (event) {
      draggedId = item.id;
      card.classList.add("dragging");
      if (event.dataTransfer) {
        event.dataTransfer.effectAllowed = "move";
        event.dataTransfer.setData("text/plain", item.id);
      }
    });
    card.addEventListener("dragend", function () {
      draggedId = null;
      card.classList.remove("dragging");
      document.querySelectorAll(".column.drop-target").forEach(function (col) {
        col.classList.remove("drop-target");
      });
    });
    card.addEventListener("click", function () { openEditor(item); });
    card.addEventListener("keydown", function (event) {
      if (event.key === "Enter" || event.key === " ") {
        event.preventDefault();
        openEditor(item);
      }
    });
    return card;
  }

  function makeColumn(name, items) {
    var col = document.createElement("section");
    col.className = "column";
    col.dataset.column = name;

    var head = document.createElement("div");
    head.className = "col-head";
    var label = document.createElement("span");
    label.className = "col-name";
    label.textContent = name;
    var count = document.createElement("span");
    count.className = "count";
    count.textContent = String(items.length);
    var add = document.createElement("button");
    add.type = "button";
    add.className = "ghost col-add";
    add.textContent = "+";
    add.title = "Add a card to " + name;
    add.setAttribute("aria-label", "Add a card to " + name);
    add.addEventListener("click", function () { openCreator(name); });
    head.appendChild(label);
    head.appendChild(count);
    head.appendChild(add);
    col.appendChild(head);

    var body = document.createElement("div");
    body.className = "col-body";
    if (items.length === 0) {
      var empty = document.createElement("div");
      empty.className = "empty";
      empty.textContent = "Drop a card here or add one.";
      body.appendChild(empty);
    } else {
      items.forEach(function (item) { body.appendChild(makeCard(item)); });
    }
    col.appendChild(body);

    col.addEventListener("dragover", function (event) {
      event.preventDefault();
      if (event.dataTransfer) { event.dataTransfer.dropEffect = "move"; }
      col.classList.add("drop-target");
    });
    col.addEventListener("dragleave", function (event) {
      if (!col.contains(event.relatedTarget)) { col.classList.remove("drop-target"); }
    });
    col.addEventListener("drop", function (event) {
      event.preventDefault();
      col.classList.remove("drop-target");
      var id = draggedId || (event.dataTransfer && event.dataTransfer.getData("text/plain"));
      if (!id) { return; }
      var current = (board.items || []).filter(function (item) { return item.id === id; })[0];
      if (current && current.column === name) { return; }
      mutate({ action: "move", item_id: id, column: name });
    });
    return col;
  }

  function renderBoard() {
    var cols = columnsFor(board);
    var items = board.items || [];
    boardEl.textContent = "";
    columnList.textContent = "";
    cols.forEach(function (name) {
      var option = document.createElement("option");
      option.value = name;
      columnList.appendChild(option);
      boardEl.appendChild(makeColumn(name, items.filter(function (item) { return item.column === name; })));
    });
  }

  function openCreator(column) {
    editingId = null;
    modalTitle.textContent = "New card";
    form.reset();
    titleInput.value = "";
    columnInput.value = column || (columnsFor(board)[0] || "todo");
    priorityInput.value = "medium";
    tagsInput.value = "";
    descInput.value = "";
    previewEl.innerHTML = renderMarkdown("");
    deleteBtn.classList.add("hidden");
    overlay.classList.remove("hidden");
    titleInput.focus();
  }

  function openEditor(item) {
    editingId = item.id;
    modalTitle.textContent = item.id;
    titleInput.value = item.title || "";
    columnInput.value = item.column || "todo";
    priorityInput.value = item.priority || "medium";
    tagsInput.value = (item.tags || []).join(", ");
    descInput.value = item.description || "";
    previewEl.innerHTML = renderMarkdown(descInput.value);
    deleteBtn.classList.remove("hidden");
    overlay.classList.remove("hidden");
    titleInput.focus();
  }

  function closeEditor() {
    overlay.classList.add("hidden");
    editingId = null;
  }

  function parseTags(text) {
    return String(text || "").split(",").map(function (part) { return part.trim(); })
      .filter(function (part) { return part.length > 0; });
  }

  async function refresh() {
    if (loading) { return; }
    loading = true;
    try {
      var response = await fetch(API, { cache: "no-store", headers: { accept: "application/json" } });
      var payload = await response.json().catch(function () { return null; });
      if (!response.ok || !payload) {
        throw new Error((payload && payload.error) || ("HTTP " + response.status));
      }
      board = payload;
      lastOk = new Date();
      renderBoard();
      showNotice("");
      setStatus("Synced " + lastOk.toLocaleTimeString() + " · polling every " + (POLL_MS / 1000) + "s");
    } catch (error) {
      setStatus("Offline · retrying");
      showNotice("Cannot reach the board API: " + (error && error.message ? error.message : String(error)));
    } finally {
      loading = false;
    }
  }

  async function mutate(action) {
    try {
      var response = await fetch(API, {
        method: "POST",
        cache: "no-store",
        headers: { "content-type": "application/json", accept: "application/json" },
        body: JSON.stringify(action)
      });
      var payload = await response.json().catch(function () { return null; });
      if (!response.ok || !payload || !payload.ok) {
        throw new Error((payload && payload.error) || ("HTTP " + response.status));
      }
      await refresh();
      return true;
    } catch (error) {
      showNotice((error && error.message ? error.message : String(error)));
      return false;
    }
  }

  form.addEventListener("submit", async function (event) {
    event.preventDefault();
    var action = editingId ? { action: "update", item_id: editingId } : { action: "create" };
    action.title = titleInput.value;
    action.column = columnInput.value.trim() || "todo";
    action.priority = priorityInput.value;
    action.tags = parseTags(tagsInput.value);
    action.description = descInput.value;
    if (await mutate(action)) { closeEditor(); }
  });

  deleteBtn.addEventListener("click", async function () {
    if (!editingId) { return; }
    if (!window.confirm("Delete " + editingId + "?")) { return; }
    if (await mutate({ action: "delete", item_id: editingId })) { closeEditor(); }
  });

  $("new-card").addEventListener("click", function () { openCreator(""); });
  $("cancel-card").addEventListener("click", closeEditor);
  overlay.addEventListener("click", function (event) {
    if (event.target === overlay) { closeEditor(); }
  });
  document.addEventListener("keydown", function (event) {
    if (event.key === "Escape" && !overlay.classList.contains("hidden")) { closeEditor(); }
  });
  descInput.addEventListener("input", function () {
    previewEl.innerHTML = renderMarkdown(descInput.value);
  });

  refresh();
  setInterval(function () {
    if (!document.hidden && overlay.classList.contains("hidden")) { refresh(); }
  }, POLL_MS);
  document.addEventListener("visibilitychange", function () {
    if (!document.hidden) { refresh(); }
  });
})();
</script>
</body>
</html>
"####;
