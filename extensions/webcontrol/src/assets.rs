//! Embedded browser mirror assets (gh #168): one HTML document with inline CSS
//! and JavaScript. No network imports, no CDN, no external URL of any kind.
//!
//! All fetches are relative (`frame`, `key`) because the host strips the
//! `/<session-id>/<extension-name>` mount prefix before the guest sees the
//! request; a leading slash would escape this extension's namespace.

/// The complete single-page mirror: frame renderer, ANSI SGR parser,
/// Termux-style key bar, and view-only toggle, all inline.
pub const INDEX_HTML: &str = r####"<!doctype html>
<html lang="en">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<title>LCA session mirror</title>
<style>
:root {
  --bg: #101216;
  --panel: #171a20;
  --ink: #e6e8ec;
  --muted: #8b93a1;
  --line: #2a303b;
  --accent: #63b3ed;
  --key: #202632;
  --key-active: #2f6f9f;
  --danger: #f28b82;
}
@media (prefers-color-scheme: light) {
  :root {
    --bg: #f5f6f8;
    --panel: #ffffff;
    --ink: #1d2127;
    --muted: #5f6875;
    --line: #d4d9e1;
    --accent: #1f6fb2;
    --key: #eef1f5;
    --key-active: #c6e0f5;
    --danger: #b3261e;
  }
}
* { box-sizing: border-box; }
html, body { height: 100%; margin: 0; }
body {
  display: flex;
  flex-direction: column;
  background: var(--bg);
  color: var(--ink);
  font: 13px/1.35 ui-sans-serif, system-ui, -apple-system, "Segoe UI", sans-serif;
}
header {
  display: flex;
  align-items: center;
  flex-wrap: wrap;
  gap: 10px 14px;
  padding: 8px 14px;
  background: var(--panel);
  border-bottom: 1px solid var(--line);
}
header h1 { margin: 0; font-size: 14px; font-weight: 600; letter-spacing: .01em; }
header .spacer { flex: 1; }
header .status { color: var(--muted); font-size: 12px; white-space: nowrap; }
header label.view-only {
  display: inline-flex;
  align-items: center;
  gap: 6px;
  color: var(--muted);
  font-size: 12px;
  user-select: none;
  cursor: pointer;
}
header input[type="checkbox"] { accent-color: var(--accent); }
header .toolbar-controls { display: inline-flex; align-items: center; gap: 8px; color: var(--muted); font-size: 12px; }
header .toolbar-controls a, header .toolbar-controls button {
  color: var(--ink); background: var(--key); border: 1px solid var(--line);
  border-radius: 5px; padding: 3px 8px; font: inherit; cursor: pointer; text-decoration: none;
}
header .toolbar-controls a:hover, header .toolbar-controls button:hover { border-color: var(--accent); }
main {
  flex: 1;
  min-height: 0;
  overflow: auto;
  padding: 10px 14px;
  background: var(--bg);
}
#screen {
  min-height: 100%;
  outline: none;
  font-family: ui-monospace, SFMono-Regular, Menlo, Consolas, "Liberation Mono", monospace;
  font-size: 13px;
  line-height: 1.3;
  white-space: pre;
  tab-size: 8;
}
#screen .row { min-height: 1.3em; white-space: pre; }
#screen .empty {
  color: var(--muted);
  font-family: ui-sans-serif, system-ui, sans-serif;
  padding: 8px 0;
}
nav.keybar {
  display: flex;
  align-items: center;
  gap: 6px;
  flex-wrap: wrap;
  padding: 7px 10px;
  background: var(--panel);
  border-top: 1px solid var(--line);
  overflow-x: auto;
}
nav.keybar button {
  min-width: 38px;
  height: 32px;
  padding: 0 10px;
  border: 1px solid var(--line);
  border-radius: 6px;
  background: var(--key);
  color: var(--ink);
  font: inherit;
  font-family: ui-monospace, SFMono-Regular, Menlo, Consolas, monospace;
  font-size: 13px;
  cursor: pointer;
  touch-action: manipulation;
}
nav.keybar button:hover { border-color: var(--accent); }
nav.keybar button:active { transform: translateY(1px); }
nav.keybar button.latched {
  background: var(--key-active);
  border-color: var(--accent);
}
nav.keybar .gap { width: 6px; }
#typing {
  position: absolute;
  width: 1px;
  height: 1px;
  margin: -1px;
  padding: 0;
  overflow: hidden;
  clip: rect(0 0 0 0);
  border: 0;
  opacity: 0;
}
header details { position: relative; color: var(--muted); font-size: 12px; }
header details summary { cursor: pointer; user-select: none; }
header details form {
  position: absolute;
  right: 0;
  top: calc(100% + 6px);
  z-index: 5;
  width: min(260px, calc(100vw - 20px));
  display: flex;
  flex-direction: column;
  gap: 8px;
  padding: 10px;
  background: var(--panel);
  border: 1px solid var(--line);
  border-radius: 6px;
  color: var(--ink);
  font-size: 12px;
}
header details form label { display: flex; flex-direction: column; gap: 4px; color: var(--muted); }
header details form label.check { flex-direction: row; align-items: center; gap: 6px; }
header details form input[type="text"],
header details form input[type="password"] {
  padding: 5px 7px;
  border: 1px solid var(--line);
  border-radius: 5px;
  background: var(--bg);
  color: var(--ink);
  font: inherit;
}
header details form button {
  padding: 5px 8px;
  border: 1px solid var(--accent);
  border-radius: 5px;
  background: var(--key);
  color: var(--ink);
  font: inherit;
  cursor: pointer;
}
@media (max-width: 520px) {
  header { padding: 7px 10px; }
  main { padding: 8px 10px; }
  nav.keybar { padding: 6px 8px; }
  nav.keybar button { min-width: 34px; padding: 0 8px; }
}
</style>
</head>
<body>
<header id="toolbar" class="toolbar" role="toolbar" aria-label="Session settings">
  <h1>LCA session mirror</h1>
  <span id="status" class="status" aria-live="polite">connecting…</span>
  <span class="spacer"></span>
  <label class="view-only" title="Ask the server to stop all key input (view-only mode)">
    <input id="view-only" type="checkbox">
    View only
  </label>
  <details id="auth-settings">
    <summary>Auth settings</summary>
    <form id="auth-form">
      <label>Username <input id="auth-username" name="username" type="text" autocomplete="username"></label>
      <label>Password <input id="auth-password" name="password" type="password" autocomplete="new-password"></label>
      <label class="check"><input id="auth-enabled" type="checkbox"> require sign-in</label>
      <label class="check"><input id="auth-view-only-requires-password" type="checkbox"> view-only visitors must sign in</label>
      <button type="submit">Save</button>
    </form>
  </details>
  <span id="auth-controls" class="toolbar-controls"></span>
</header>
<main>
  <div id="screen" tabindex="0" aria-label="Rendered session screen"></div>
</main>
<textarea id="typing" autocapitalize="off" autocomplete="off" autocorrect="off" spellcheck="false" aria-label="Type into the session"></textarea>
<nav class="keybar" aria-label="Extra keys">
  <button type="button" data-key="esc" title="Escape">ESC</button>
  <button type="button" data-key="tab" title="Tab">TAB</button>
  <button type="button" data-key="ctrl" id="latch-ctrl" aria-pressed="false" title="Latch Control for the next key">CTRL</button>
  <button type="button" data-key="alt" id="latch-alt" aria-pressed="false" title="Latch Alt for the next key">ALT</button>
  <span class="gap" aria-hidden="true"></span>
  <button type="button" data-key="up" title="Arrow up">↑</button>
  <button type="button" data-key="down" title="Arrow down">↓</button>
  <button type="button" data-key="left" title="Arrow left">←</button>
  <button type="button" data-key="right" title="Arrow right">→</button>
  <span class="gap" aria-hidden="true"></span>
  <button type="button" data-key="|" title="Pipe">|</button>
  <button type="button" data-key="/" title="Slash">/</button>
  <button type="button" data-key="~" title="Tilde">~</button>
  <button type="button" data-key="-" title="Dash">-</button>
</nav>
<script>
(function () {
  "use strict";

  var POLL_MS = 200;
  var STATUS = document.getElementById("status");
  var SCREEN = document.getElementById("screen");
  var VIEW_ONLY = document.getElementById("view-only");
  var AUTH_CONTROLS = document.getElementById("auth-controls");
  var AUTH_FORM = document.getElementById("auth-form");
  var AUTH_USERNAME = document.getElementById("auth-username");
  var AUTH_PASSWORD = document.getElementById("auth-password");
  var AUTH_ENABLED = document.getElementById("auth-enabled");
  var AUTH_VIEW_ONLY_REQUIRES_PASSWORD = document.getElementById("auth-view-only-requires-password");
  var TYPING = document.getElementById("typing");
  var CTRL_BUTTON = document.getElementById("latch-ctrl");
  var ALT_BUTTON = document.getElementById("latch-alt");
  var latchedCtrl = false;
  var latchedAlt = false;
  var lastStatus = "";
  var noScreenYet = true;
  var settingsState = {
    view_only: false,
    auth_enabled: false,
    username: "",
    view_only_requires_password: true
  };

  function renderAuthControls() {
    AUTH_CONTROLS.replaceChildren();
    if (!settingsState.auth_enabled) {
      return;
    }
    var who = document.createElement("span");
    who.textContent = settingsState.username ? "user: " + settingsState.username : "signed out";
    var signIn = document.createElement("a");
    signIn.href = "login";
    signIn.textContent = "Sign in";
    var signOut = document.createElement("button");
    signOut.type = "button";
    signOut.textContent = "Sign out";
    signOut.addEventListener("click", function () {
      fetch("logout", { method: "POST" }).then(function (response) {
        if (response.ok) {
          window.location = "login";
        } else {
          setStatus("sign out failed: HTTP " + response.status);
        }
      }).catch(function (error) {
        setStatus("sign out failed: " + error.message);
      });
    });
    AUTH_CONTROLS.appendChild(who);
    AUTH_CONTROLS.appendChild(signIn);
    AUTH_CONTROLS.appendChild(signOut);
  }

  function applySettings(data) {
    settingsState = data;
    VIEW_ONLY.checked = !!data.view_only;
    AUTH_USERNAME.value = data.username || "";
    AUTH_ENABLED.checked = !!data.auth_enabled;
    AUTH_VIEW_ONLY_REQUIRES_PASSWORD.checked = data.view_only_requires_password !== false;
    renderAuthControls();
    renderStatus();
  }

  function postSettings(changes, after) {
    fetch("settings", {
      method: "POST",
      headers: { "content-type": "application/json" },
      body: JSON.stringify(changes)
    }).then(function (response) {
      return response.json().catch(function () { return {}; }).then(function (body) {
        if (!response.ok) {
          throw new Error(body.error || ("HTTP " + response.status));
        }
        return body;
      });
    }).then(function () {
      return fetch("settings", { cache: "no-store" });
    }).then(function (response) {
      if (!response.ok) {
        throw new Error("HTTP " + response.status);
      }
      return response.json();
    }).then(function (data) {
      applySettings(data);
      if (after) { after(data); }
    }).catch(function (error) {
      if (Object.prototype.hasOwnProperty.call(changes, "view_only")) {
        VIEW_ONLY.checked = !VIEW_ONLY.checked;
      }
      setStatus("settings change failed: " + error.message);
    });
  }

  VIEW_ONLY.addEventListener("change", function () {
    postSettings({ view_only: VIEW_ONLY.checked });
  });

  AUTH_FORM.addEventListener("submit", function (event) {
    event.preventDefault();
    var wasEnabled = !!settingsState.auth_enabled;
    var changes = {
      username: AUTH_USERNAME.value.trim(),
      auth_enabled: AUTH_ENABLED.checked,
      view_only_requires_password: AUTH_VIEW_ONLY_REQUIRES_PASSWORD.checked
    };
    if (AUTH_PASSWORD.value !== "") {
      changes.password = AUTH_PASSWORD.value;
    }
    postSettings(changes, function (data) {
      AUTH_PASSWORD.value = "";
      if (changes.auth_enabled && !wasEnabled) {
        window.location = "login";
      }
    });
  });

  function setStatus(text) {
    lastStatus = text;
    STATUS.textContent = text;
  }

  function renderStatus() {
    var keys = VIEW_ONLY.checked ? "view only" : "keys enabled";
    setStatus(noScreenYet ? "waiting for screen · " + keys : lastStatus + " · " + keys);
  }

  var keyQueue = "";
  var keyChain = Promise.resolve();
  function postKey(data) {
    if (!data || VIEW_ONLY.checked) {
      return;
    }
    keyQueue += data;
    keyChain = keyChain.then(function () {
      if (!keyQueue || VIEW_ONLY.checked) {
        keyQueue = "";
        return;
      }
      var payload = keyQueue;
      keyQueue = "";
      return fetch("key", {
        method: "POST",
        headers: { "content-type": "application/json" },
        body: JSON.stringify({ data: payload })
      }).then(function (response) {
        if (!response.ok) {
          return response.json().catch(function () { return {}; }).then(function (body) {
            setStatus("key refused: " + (body.error || response.status));
          });
        }
      }).catch(function (error) {
        setStatus("key request failed: " + error.message);
      });
    });
  }

  var FG = [
    "#1d2127", "#b3261e", "#2e7d32", "#a67300",
    "#1f6fb2", "#8e44ad", "#00838f", "#5f6875",
    "#7c8794", "#ef5350", "#66bb6a", "#ffca28",
    "#64b5f6", "#ba68c8", "#4dd0e1", "#e6e8ec"
  ];
  var BG = [
    "#101216", "#7f1d1a", "#1b5e20", "#6d4c00",
    "#123a63", "#4a1f63", "#005b61", "#303640",
    "#5f6875", "#b71c1c", "#2e7d32", "#b26a00",
    "#1565c0", "#6a1b9a", "#00838f", "#e6e8ec"
  ];

  function ansi256(index) {
    if (index < 16) {
      return null;
    }
    if (index >= 232) {
      var gray = 8 + (index - 232) * 10;
      return "rgb(" + gray + "," + gray + "," + gray + ")";
    }
    var n = index - 16;
    var r = Math.floor(n / 36);
    var g = Math.floor((n % 36) / 6);
    var b = n % 6;
    var levels = [0, 95, 135, 175, 215, 255];
    return "rgb(" + levels[r] + "," + levels[g] + "," + levels[b] + ")";
  }

  function resetStyle(state) {
    state.fg = null;
    state.bg = null;
    state.bold = false;
    state.dim = false;
    state.italic = false;
    state.underline = false;
    state.reverse = false;
  }

  function applySgr(state, paramsText) {
    var codes = paramsText === "" ? [0] : paramsText.split(";").map(function (part) {
      return part === "" ? 0 : Number(part);
    });
    for (var i = 0; i < codes.length; i++) {
      var code = codes[i];
      if (code === 0) {
        resetStyle(state);
      } else if (code === 1) {
        state.bold = true;
      } else if (code === 2) {
        state.dim = true;
      } else if (code === 3) {
        state.italic = true;
      } else if (code === 4) {
        state.underline = true;
      } else if (code === 7) {
        state.reverse = true;
      } else if (code === 22) {
        state.bold = false;
        state.dim = false;
      } else if (code === 23) {
        state.italic = false;
      } else if (code === 24) {
        state.underline = false;
      } else if (code === 27) {
        state.reverse = false;
      } else if (code >= 30 && code <= 37) {
        state.fg = FG[code - 30];
      } else if (code >= 90 && code <= 97) {
        state.fg = FG[code - 90 + 8];
      } else if (code === 39) {
        state.fg = null;
      } else if (code >= 40 && code <= 47) {
        state.bg = BG[code - 40];
      } else if (code >= 100 && code <= 107) {
        state.bg = BG[code - 100 + 8];
      } else if (code === 49) {
        state.bg = null;
      } else if (code === 38 || code === 48) {
        var target = code === 38 ? "fg" : "bg";
        var mode = codes[++i];
        if (mode === 5) {
          var index = codes[++i];
          var color = ansi256(index);
          if (index < 16) {
            color = (target === "fg" ? FG : BG)[index];
          }
          state[target] = color;
        } else if (mode === 2) {
          var r = codes[++i];
          var g = codes[++i];
          var b = codes[++i];
          if ([r, g, b].every(function (v) { return Number.isFinite(v); })) {
            state[target] = "rgb(" + r + "," + g + "," + b + ")";
          }
        }
      }
    }
  }

  function applyStyle(span, state) {
    var fg = state.fg;
    var bg = state.bg;
    if (state.reverse) {
      var swappedFg = bg || "var(--bg)";
      var swappedBg = fg || "var(--ink)";
      fg = swappedFg;
      bg = swappedBg;
    }
    if (fg) { span.style.color = fg; }
    if (bg) { span.style.backgroundColor = bg; }
    if (state.bold) { span.style.fontWeight = "700"; }
    if (state.dim) { span.style.opacity = "0.65"; }
    if (state.italic) { span.style.fontStyle = "italic"; }
    if (state.underline) { span.style.textDecoration = "underline"; }
  }

  function renderLine(text) {
    var row = document.createElement("div");
    row.className = "row";
    var state = {};
    resetStyle(state);
    var buffer = "";
    function flush() {
      if (!buffer) { return; }
      var span = document.createElement("span");
      span.textContent = buffer;
      applyStyle(span, state);
      row.appendChild(span);
      buffer = "";
    }
    var i = 0;
    while (i < text.length) {
      var ch = text[i];
      if (ch === "\x1b") {
        if (text[i + 1] === "[") {
          var j = i + 2;
          while (j < text.length && !/[A-Za-z@`~]/.test(text[j])) {
            j++;
          }
          if (j < text.length && text[j] === "m") {
            flush();
            applySgr(state, text.slice(i + 2, j));
            i = j + 1;
            continue;
          }
          i = Math.min(j + 1, text.length);
          continue;
        }
        var k = i + 1;
        while (k < text.length && text[k] !== "\x07" &&
               !(text[k] === "\x1b" && text[k + 1] === "\\")) {
          k++;
        }
        if (k >= text.length) {
          break;
        }
        i = text[k] === "\x07" ? k + 1 : k + 2;
        continue;
      }
      if (ch === "\t") {
        buffer += "\t";
        i++;
        continue;
      }
      if (ch < " ") {
        i++;
        continue;
      }
      buffer += ch;
      i++;
    }
    flush();
    if (!row.childNodes.length) {
      row.textContent = "";
    }
    return row;
  }

  function renderFrame(frame) {
    var lines = Array.isArray(frame.lines) ? frame.lines : [];
    var fragment = document.createDocumentFragment();
    if (!lines.length || !frame.rows) {
      var empty = document.createElement("div");
      empty.className = "empty";
      empty.textContent = "No live interface is attached to this session.";
      fragment.appendChild(empty);
      noScreenYet = true;
    } else {
      for (var row = 0; row < lines.length; row++) {
        fragment.appendChild(renderLine(String(lines[row])));
      }
      noScreenYet = false;
    }
    SCREEN.replaceChildren(fragment);
  }

  function poll() {
    fetch("frame", { cache: "no-store" }).then(function (response) {
      if (response.status === 401) {
        window.location = "login";
        return null;
      }
      return response.json().then(function (body) {
        if (!response.ok) {
          throw new Error(body.error || ("HTTP " + response.status));
        }
        return body;
      });
    }).then(function (frame) {
      if (!frame) { return; }
      renderFrame(frame);
      if (!noScreenYet) {
        setStatus("live · " + frame.cols + "×" + frame.rows);
      }
      renderStatus();
      window.setTimeout(poll, POLL_MS);
    }).catch(function (error) {
      setStatus("frame failed: " + error.message);
      window.setTimeout(poll, POLL_MS * 2);
    });
  }

  function loadSettings() {
    fetch("settings", { cache: "no-store" }).then(function (response) {
      if (response.status === 401) {
        window.location = "login";
        return null;
      }
      if (!response.ok) {
        throw new Error("HTTP " + response.status);
      }
      return response.json();
    }).then(function (data) {
      if (data) { applySettings(data); }
      poll();
    }).catch(function (error) {
      setStatus("settings failed: " + error.message);
      poll();
    });
  }

  function updateLatches() {
    CTRL_BUTTON.classList.toggle("latched", latchedCtrl);
    CTRL_BUTTON.setAttribute("aria-pressed", latchedCtrl ? "true" : "false");
    ALT_BUTTON.classList.toggle("latched", latchedAlt);
    ALT_BUTTON.setAttribute("aria-pressed", latchedAlt ? "true" : "false");
  }

  function takeModifiers(event) {
    var ctrl = latchedCtrl || event.ctrlKey;
    var alt = latchedAlt || event.altKey;
    latchedCtrl = false;
    latchedAlt = false;
    updateLatches();
    return { ctrl: ctrl, alt: alt };
  }

  function ctrlCode(ch) {
    if (ch === "@" || ch === " ") { return "\x00"; }
    if (ch === "[") { return "\x1b"; }
    if (ch === "\\") { return "\x1c"; }
    if (ch === "]") { return "\x1d"; }
    if (ch === "^") { return "\x1e"; }
    if (ch === "_") { return "\x1f"; }
    if (ch === "?") { return "\x7f"; }
    var upper = ch.toUpperCase();
    if (upper >= "A" && upper <= "Z") {
      return String.fromCharCode(upper.charCodeAt(0) - 64);
    }
    return ch;
  }

  function composeChar(ch, mods) {
    if (mods.ctrl) {
      ch = ctrlCode(ch);
    }
    if (mods.alt) {
      ch = "\x1b" + ch;
    }
    return ch;
  }

  var NAMED_FINAL = {
    up: "A", down: "B", right: "C", left: "D", home: "H", end: "F"
  };

  function composeNamed(name, mods) {
    if (NAMED_FINAL[name] && (mods.ctrl || mods.alt)) {
      var prefix;
      if (mods.ctrl && mods.alt) {
        prefix = "\x1b[1;7";
      } else if (mods.ctrl) {
        prefix = "\x1b[1;5";
      } else {
        prefix = "\x1b[1;3";
      }
      return prefix + NAMED_FINAL[name];
    }
    var data;
    if (name === "esc") { data = "\x1b"; }
    else if (name === "tab") { data = "\t"; }
    else if (name === "up") { data = "\x1b[A"; }
    else if (name === "down") { data = "\x1b[B"; }
    else if (name === "right") { data = "\x1b[C"; }
    else if (name === "left") { data = "\x1b[D"; }
    else if (name === "home") { data = "\x1b[H"; }
    else if (name === "end") { data = "\x1b[F"; }
    else { data = name; }
    if (mods.alt) {
      data = "\x1b" + data;
    }
    if (mods.ctrl && data.length === 1) {
      data = ctrlCode(data);
    }
    return data;
  }

  var keybar = document.querySelector("nav.keybar");
  keybar.addEventListener("click", function (event) {
    var button = event.target.closest("button");
    if (!button) { return; }
    var name = button.getAttribute("data-key");
    if (name === "ctrl") {
      latchedCtrl = !latchedCtrl;
      updateLatches();
      return;
    }
    if (name === "alt") {
      latchedAlt = !latchedAlt;
      updateLatches();
      return;
    }
    if (VIEW_ONLY.checked) {
      setStatus("view only · keys disabled");
      return;
    }
    var mods = takeModifiers({ ctrlKey: false, altKey: false });
    postKey(composeNamed(name, mods));
  });

  var NAMED = {
    Escape: "esc", Tab: "tab", ArrowUp: "up", ArrowDown: "down",
    ArrowLeft: "left", ArrowRight: "right"
  };

  document.addEventListener("keydown", function (event) {
    var typing = event.target === TYPING;
    if (event.target && /^(INPUT|TEXTAREA|SELECT)$/.test(event.target.tagName)) {
      if (!typing && (event.target !== VIEW_ONLY || event.key === " " || event.key === "Enter")) {
        return;
      }
    }
    if (event.metaKey) {
      return;
    }
    var name = NAMED[event.key];
    var data = null;
    if (name) {
      var mods = takeModifiers(event);
      data = composeNamed(name, mods);
    } else if (event.key === "Enter") {
      data = composeChar("\r", takeModifiers(event));
    } else if (event.key === "Backspace") {
      data = composeChar("\x7f", takeModifiers(event));
    } else if (event.key === "Home") {
      data = composeNamed("home", takeModifiers(event));
    } else if (event.key === "End") {
      data = composeNamed("end", takeModifiers(event));
    } else if (event.key && event.key.length === 1) {
      if (typing && !event.ctrlKey && !event.altKey) {
        return;
      }
      data = composeChar(event.key, takeModifiers(event));
    }
    if (data === null) {
      return;
    }
    event.preventDefault();
    if (!VIEW_ONLY.checked) {
      postKey(data);
    }
  });

  TYPING.addEventListener("input", function () {
    var text = TYPING.value;
    TYPING.value = "";
    if (!text) {
      return;
    }
    if (VIEW_ONLY.checked) {
      setStatus("view only · keys disabled");
      return;
    }
    var mods = takeModifiers({ ctrlKey: false, altKey: false });
    var data = "";
    for (var i = 0; i < text.length; i++) {
      data += composeChar(text[i], i === 0 ? mods : { ctrl: false, alt: false });
    }
    postKey(data);
  });

  SCREEN.addEventListener("click", function () {
    TYPING.focus();
  });

  updateLatches();
  renderStatus();
  loadSettings();
})();
</script>
</body>
</html>
"####;

/// The sign-in page served at `GET /login`; self-contained, relative fetch.
pub const LOGIN_HTML: &str = r####"<!doctype html>
<html lang="en">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<title>LCA session mirror sign in</title>
<style>
:root {
  --bg: #101216;
  --panel: #171a20;
  --ink: #e6e8ec;
  --muted: #8b93a1;
  --line: #2a303b;
  --accent: #63b3ed;
  --danger: #f28b82;
}
@media (prefers-color-scheme: light) {
  :root {
    --bg: #f5f6f8;
    --panel: #ffffff;
    --ink: #1d2127;
    --muted: #5f6875;
    --line: #d4d9e1;
    --accent: #1f6fb2;
    --danger: #b3261e;
  }
}
* { box-sizing: border-box; }
html, body { height: 100%; margin: 0; }
body {
  display: flex;
  align-items: center;
  justify-content: center;
  background: var(--bg);
  color: var(--ink);
  font: 13px/1.4 ui-sans-serif, system-ui, -apple-system, "Segoe UI", sans-serif;
}
main {
  width: min(340px, calc(100vw - 32px));
  padding: 18px;
  background: var(--panel);
  border: 1px solid var(--line);
  border-radius: 8px;
}
h1 { margin: 0 0 12px; font-size: 15px; font-weight: 600; }
label { display: block; margin: 10px 0 4px; color: var(--muted); font-size: 12px; }
input {
  width: 100%;
  padding: 8px 10px;
  border: 1px solid var(--line);
  border-radius: 6px;
  background: var(--bg);
  color: var(--ink);
  font: inherit;
}
button {
  margin-top: 14px;
  width: 100%;
  padding: 8px 10px;
  border: 1px solid var(--accent);
  border-radius: 6px;
  background: var(--panel);
  color: var(--ink);
  font: inherit;
  cursor: pointer;
}
button:hover { background: var(--line); }
p.status { min-height: 1.4em; margin: 10px 0 0; color: var(--danger); font-size: 12px; }
</style>
</head>
<body>
<main>
  <h1>Sign in to the LCA session mirror</h1>
  <form id="login-form" method="post" action="login">
    <label for="username">Username</label>
    <input id="username" name="username" autocomplete="username" required>
    <label for="password">Password</label>
    <input id="password" name="password" type="password" autocomplete="current-password" required>
    <button type="submit">Sign in</button>
  </form>
  <p id="login-status" class="status" aria-live="polite"></p>
</main>
<script>
(function () {
  "use strict";
  var FORM = document.getElementById("login-form");
  var STATUS = document.getElementById("login-status");
  FORM.addEventListener("submit", function (event) {
    event.preventDefault();
    var username = document.getElementById("username").value;
    var password = document.getElementById("password").value;
    fetch("login", {
      method: "POST",
      headers: { "content-type": "application/json" },
      body: JSON.stringify({ username: username, password: password })
    }).then(function (response) {
      return response.json().catch(function () { return {}; }).then(function (body) {
        if (!response.ok) {
          throw new Error(body.error || ("HTTP " + response.status));
        }
        return body;
      });
    }).then(function () {
      window.location = "./";
    }).catch(function (error) {
      STATUS.textContent = error.message;
    });
  });
})();
</script>
</body>
</html>
"####;
