//! The JavaScript prelude for dynamic `.js` extensions (gh #192 P3): defines
//! the `lca` factory API (`registerTool`, `registerCommand`, `on`, `fs`, `net`),
//! evaluates every discovered module once, and exposes the invoke/meta globals
//! the Rust loader calls. Kept in one file so it can be read as a contract.

/// Template with one `__MODULES_JSON__` placeholder replaced by the discovered
/// modules (`[{stem, scope, source}]`).
pub(crate) const PRELUDE: &str = r####"(async function () {
"use strict";
const bridge = globalThis.__lca_bridge;
delete globalThis.__lca_bridge;
const stringify = JSON.stringify;
const parse = JSON.parse;
const ErrorCtor = Error;
const TypeErrorCtor = TypeError;
const AsyncFunction = Object.getPrototypeOf(async function () {}).constructor;
const SUPPORTED_EVENTS = [
  "pre-tool-use",
  "post-tool-use",
  "pre-turn",
  "post-turn-end",
  "attention-required",
  "session-close"
];
const EVENT_ALIASES = {
  "tool_call": "pre-tool-use",
  "tool_result": "post-tool-use",
  "turn_start": "pre-turn",
  "turn_end": "post-turn-end",
  "session_shutdown": "session-close"
};
const tools = new Map();
const commands = new Map();
const hooks = new Map();
const disabled = new Map();
const reported = new Set();
const DISABLED_SENTENCE = "The script is disabled for this session after an error; /reload re-reads the .js files.";

function formatError(error) {
  try {
    if (error instanceof ErrorCtor) {
      const name = error.name === undefined ? "Error" : String(error.name);
      const message = error.message === undefined ? "" : String(error.message);
      return message ? name + ": " + message : name;
    }
    if (typeof error === "string") return error;
    const json = stringify(error);
    return json === undefined ? String(error) : json;
  } catch (_) {
    return "an error that cannot be described";
  }
}

function call(op, payload) {
  const raw = bridge(op, stringify(payload === undefined ? {} : payload));
  let result;
  try {
    result = parse(raw);
  } catch (_) {
    throw new ErrorCtor("js-host bridge returned a malformed answer");
  }
  if (!result || result.ok !== true) {
    throw new ErrorCtor(result && typeof result.error === "string" ? result.error : "js-host bridge refused the call");
  }
  return result.value;
}

function announce(stem, message, disable) {
  const full = "js-host: script `" + stem + "` failed: " + message;
  try { call("log", { level: "error", message: full }); } catch (_) {}
  if (!reported.has(stem)) {
    reported.add(stem);
    try { call("notice", { key: "js-script-" + stem, message: full }); } catch (_) {}
  }
  if (disable && !disabled.has(stem)) disabled.set(stem, message);
}

function collision(stem, kind, key) {
  const message = "js-host: script `" + stem + "` " + kind + " `" + key + "` collides with an existing " + kind + "; refused";
  try { call("log", { level: "error", message: message }); } catch (_) {}
  try { call("notice", { key: "js-collision-" + kind + "-" + key, message: message }); } catch (_) {}
}

function makeCtx(stem) {
  return {
    script: stem,
    ui: {
      confirm: function (title, message) {
        return call("ui_confirm", { title: String(title), message: String(message) });
      },
      select: function (title, options) {
        const listed = Array.prototype.slice.call(options === undefined ? [] : options).map(String);
        const answer = call("ui_select", { title: String(title), options: listed });
        return answer === null ? undefined : answer;
      },
      input: function (label, placeholder) {
        const answer = call("ui_input", {
          label: String(label),
          placeholder: placeholder === undefined ? null : String(placeholder)
        });
        return answer === null ? undefined : answer;
      },
      editor: function (title, prefill) {
        const answer = call("ui_editor", {
          title: String(title),
          prefill: prefill === undefined ? null : String(prefill)
        });
        return answer === null ? undefined : answer;
      },
      notify: function (message, level) {
        call("ui_notify", {
          message: String(message),
          level: typeof level === "string" ? level : "info"
        });
      }
    }
  };
}

function makeApi(stem) {
  return {
    registerTool: function (definition) {
      try {
        if (!definition || typeof definition !== "object") {
          throw new TypeErrorCtor("registerTool expects an object");
        }
        const name = typeof definition.name === "string" ? definition.name : "";
        if (name === "") throw new TypeErrorCtor("registerTool needs a non-empty string `name`");
        if (typeof definition.execute !== "function") {
          throw new TypeErrorCtor("tool `" + name + "` needs an `execute` function");
        }
        const key = stem + "." + name;
        if (tools.has(key)) {
          collision(stem, "tool", key);
          return;
        }
        let parameters;
        if (definition.parameters === undefined) {
          parameters = '{"type":"object","properties":{}}';
        } else if (typeof definition.parameters === "string") {
          parameters = definition.parameters;
        } else {
          parameters = stringify(definition.parameters);
        }
        if (typeof parameters !== "string") {
          throw new TypeErrorCtor("tool `" + name + "` parameters are not JSON-serializable");
        }
        tools.set(key, {
          key: key,
          stem: stem,
          name: name,
          description: typeof definition.description === "string" ? definition.description : "",
          parameters: parameters,
          exposure: typeof definition.exposure === "string" ? definition.exposure : "direct",
          execute: definition.execute
        });
      } catch (error) {
        announce(stem, formatError(error), false);
      }
    },
    registerCommand: function (name, options) {
      try {
        if (typeof name !== "string" || name === "") {
          throw new TypeErrorCtor("registerCommand needs a non-empty string name");
        }
        const opts = options && typeof options === "object" ? options : {};
        if (typeof opts.handler !== "function") {
          throw new TypeErrorCtor("command `" + name + "` needs a `handler` function");
        }
        const key = stem + "." + name;
        if (commands.has(key)) {
          collision(stem, "command", key);
          return;
        }
        commands.set(key, {
          key: key,
          stem: stem,
          name: name,
          description: typeof opts.description === "string" ? opts.description : "",
          handler: opts.handler
        });
      } catch (error) {
        announce(stem, formatError(error), false);
      }
    },
    on: function (event, handler) {
      if (typeof handler !== "function") {
        announce(stem, "on(" + stringify(event) + ") needs a handler function", false);
        return;
      }
      const canonical = typeof event === "string" && EVENT_ALIASES[event] ? EVENT_ALIASES[event] : event;
      if (!SUPPORTED_EVENTS.includes(canonical)) {
        announce(stem, "unsupported event `" + String(event) + "`", false);
        return;
      }
      const list = hooks.get(canonical) || [];
      list.push({ stem: stem, handler: handler });
      hooks.set(canonical, list);
    },
    fs: {
      read: function (scope, path) {
        return call("fs_read", { scope: String(scope), path: String(path) });
      },
      write: function (scope, path, text) {
        call("fs_write", { scope: String(scope), path: String(path), text: String(text) });
      },
      delete: function (scope, path) {
        call("fs_delete", { scope: String(scope), path: String(path) });
      },
      list: function (scope, path) {
        return call("fs_list", { scope: String(scope), path: String(path) });
      },
      stat: function (scope, path) {
        return call("fs_stat", { scope: String(scope), path: String(path) });
      }
    },
    net: {
      get: function (url, headers) {
        const pairs = [];
        if (headers && typeof headers === "object") {
          for (const key of Object.keys(headers)) pairs.push([String(key), String(headers[key])]);
        }
        const response = call("net_get", { url: String(url), headers: pairs });
        return { status: response.status, body: response.body };
      }
    },
    log: function (message) {
      call("log", { level: "info", message: String(message) });
    }
  };
}

function normalizeToolResult(result) {
  if (typeof result === "string") return result;
  if (result === undefined || result === null) return "";
  if (typeof result === "object") {
    if (Array.isArray(result.content)) {
      const parts = [];
      for (const block of result.content) {
        if (typeof block === "string") parts.push(block);
        else if (block && typeof block.text === "string") parts.push(block.text);
      }
      return parts.join("\n");
    }
    if (typeof result.content === "string") return result.content;
    if (typeof result.text === "string") return result.text;
  }
  const json = stringify(result);
  return json === undefined ? String(result) : json;
}

function normalizeCommandResult(result) {
  if (result === undefined || result === null) return "";
  if (typeof result === "string") return result;
  if (typeof result === "object") {
    if (typeof result.text === "string") return result.text;
    if (typeof result.widget === "string") return result.widget;
  }
  const json = stringify(result);
  return json === undefined ? String(result) : json;
}

function metaJson() {
  const toolList = [];
  for (const tool of tools.values()) {
    if (disabled.has(tool.stem)) continue;
    toolList.push({
      key: tool.key,
      stem: tool.stem,
      name: tool.name,
      description: tool.description,
      parameters: tool.parameters,
      exposure: tool.exposure
    });
  }
  const commandList = [];
  for (const command of commands.values()) {
    if (disabled.has(command.stem)) continue;
    commandList.push({
      key: command.key,
      stem: command.stem,
      name: command.name,
      description: command.description
    });
  }
  return stringify({ tools: toolList, commands: commandList });
}

globalThis.__lca_load_module = function (stem, source) {
  return (async function () {
    const loader = new AsyncFunction("lca", source);
    const api = makeApi(stem);
    const factory = await loader(api);
    if (typeof factory !== "function") {
      throw new TypeErrorCtor("the file must `export default function (lca) { ... }`");
    }
    await factory(api);
    return "ok";
  })();
};

globalThis.__lca_disable = function (stem, reason) {
  disabled.set(stem, String(reason));
  return "ok";
};

globalThis.__lca_meta = function () { return metaJson(); };

globalThis.__lca_invoke_tool = function (key, argsJson, callId) {
  return (async function () {
    const tool = tools.get(key);
    if (!tool) return stringify({ ok: false, error: "unknown JS tool `js." + key + "`" });
    if (disabled.has(tool.stem)) {
      return stringify({ ok: false, error: "script `" + tool.stem + "` is disabled: " + disabled.get(tool.stem) + ". " + DISABLED_SENTENCE });
    }
    let params;
    try {
      params = argsJson === "" ? {} : parse(argsJson);
    } catch (error) {
      return stringify({ ok: false, error: "tool arguments are not valid JSON: " + formatError(error) });
    }
    try {
      const ctx = makeCtx(tool.stem);
      const result = await tool.execute(callId, params, undefined, function () {}, ctx);
      return stringify({ ok: true, content: normalizeToolResult(result) });
    } catch (error) {
      const message = formatError(error);
      announce(tool.stem, message, true);
      return stringify({ ok: false, error: message });
    }
  })();
};

globalThis.__lca_invoke_command = function (key, argument) {
  return (async function () {
    const command = commands.get(key);
    if (!command) return stringify({ ok: false, error: "no JS command `" + key + "`; run /js to list them" });
    if (disabled.has(command.stem)) {
      return stringify({ ok: false, error: "script `" + command.stem + "` is disabled: " + disabled.get(command.stem) + ". " + DISABLED_SENTENCE });
    }
    try {
      const ctx = makeCtx(command.stem);
      const result = await command.handler(argument, ctx);
      return stringify({ ok: true, text: normalizeCommandResult(result) });
    } catch (error) {
      const message = formatError(error);
      announce(command.stem, message, true);
      return stringify({ ok: false, error: message });
    }
  })();
};

function mapVerdict(result, payload) {
  if (result === undefined || result === null || result === false || result === true) return null;
  if (typeof result !== "object") return null;
  if (result.block === true || result.deny === true || result.action === "deny") {
    const reason = typeof result.reason === "string" && result.reason !== "" ? result.reason : "blocked by a JS hook";
    return { action: "deny", reason: reason };
  }
  const replacement = result.replace ? result.replace : (result.action === "replace" ? (result.tool || result) : null);
  if (replacement && typeof replacement === "object") {
    const name = typeof replacement.name === "string" && replacement.name !== "" ? replacement.name : payload.toolName;
    let args;
    if (typeof replacement.arguments === "string") args = replacement.arguments;
    else if (replacement.arguments !== undefined) args = stringify(replacement.arguments);
    else if (replacement.input !== undefined) args = stringify(replacement.input);
    else args = payload.arguments || "{}";
    return { action: "replace", name: String(name), arguments: String(args) };
  }
  return null;
}

globalThis.__lca_hook_list = function (event) {
  const list = hooks.get(event) || [];
  return stringify(list.map(function (hook) { return hook.stem; }));
};

globalThis.__lca_invoke_hook = function (event, index, payloadJson) {
  return (async function () {
    const list = hooks.get(event) || [];
    const hook = list[index];
    if (!hook || disabled.has(hook.stem)) return stringify({ action: "skipped" });
    let payload;
    try {
      payload = parse(payloadJson);
    } catch (_) {
      payload = {};
    }
    const ctx = makeCtx(hook.stem);
    const result = await hook.handler(payload, ctx);
    if (event === "pre-tool-use") {
      const verdict = mapVerdict(result, payload);
      if (verdict !== null) return stringify(verdict);
    }
    return stringify({ action: "allow" });
  })();
};

return "ready";
})()"####;
